use super::*;
use shellmate_core::platform::{
    Shell, command_args, shell_kind,
    windows::{Job, resume},
};
use std::{
    io::{ErrorKind, Read},
    os::windows::{io::AsRawHandle, process::CommandExt},
    process::{Child, Command, Stdio},
};
use windows_sys::Win32::{
    Foundation::{ERROR_BROKEN_PIPE, ERROR_NO_DATA},
    System::{
        Pipes::PeekNamedPipe,
        Threading::{CREATE_NO_WINDOW, CREATE_SUSPENDED},
    },
};
struct ProcessGroup {
    child: Child,
    job: Job,
}
impl Drop for ProcessGroup {
    fn drop(&mut self) {
        self.job.terminate();
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
fn drain(
    pipe: &mut (impl Read + AsRawHandle),
    spool: &Spool,
    stderr: bool,
) -> std::io::Result<bool> {
    let mut available = 0;
    if unsafe {
        PeekNamedPipe(
            pipe.as_raw_handle(),
            std::ptr::null_mut(),
            0,
            std::ptr::null_mut(),
            &mut available,
            std::ptr::null_mut(),
        )
    } == 0
    {
        let e = std::io::Error::last_os_error();
        return if matches!(e.raw_os_error(),Some(n) if n==ERROR_BROKEN_PIPE as i32 || n==ERROR_NO_DATA as i32)
        {
            Ok(true)
        } else {
            Err(e)
        };
    }
    if available == 0 {
        return Ok(false);
    }
    let mut buf = [0; 8192];
    let count = (available as usize).min(buf.len());
    match pipe.read(&mut buf[..count]) {
        Ok(0) => Ok(true),
        Ok(n) => {
            if spool.write(&buf[..n], stderr)? {
                Ok(false)
            } else {
                Err(std::io::Error::other("输出超过 5 GB，命令已停止"))
            }
        }
        Err(e) if e.kind() == ErrorKind::Interrupted => Ok(false),
        Err(e) => Err(e),
    }
}
pub async fn local(
    call: &ToolCall,
    cwd: PathBuf,
    shell: &str,
    _home: Option<&std::path::Path>,
    spool: &Spool,
) -> ToolOutcome {
    let started = Instant::now();
    let result = async {
        let job = Job::new()?;
        let text = if shell_kind(shell) == Shell::Posix {
            wrapped(&call.command)
        } else {
            call.command.clone()
        };
        let child = Command::new(shell)
            .args(command_args(shell, &text))
            .current_dir(cwd)
            .env("PAGER", "cat")
            .env("GIT_PAGER", "cat")
            .env("TERM", "dumb")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .creation_flags(CREATE_NO_WINDOW | CREATE_SUSPENDED)
            .spawn()?;
        let mut process = ProcessGroup { child, job };
        process.job.assign(&process.child)?;
        resume(process.child.id())?;
        let mut stdout = process.child.stdout.take().unwrap();
        let mut stderr = process.child.stderr.take().unwrap();
        let mut status = None;
        let mut eof = (false, false);
        loop {
            if !eof.0 {
                eof.0 = drain(&mut stdout, spool, false)?;
            }
            if !eof.1 {
                eof.1 = drain(&mut stderr, spool, true)?;
            }
            if status.is_none() {
                status = process.child.try_wait()?;
            }
            if status.is_some() && eof.0 && eof.1 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        Ok::<_, std::io::Error>(ToolOutcome::Completed(shape(
            [],
            [],
            status.and_then(|s| s.code()),
            started.elapsed(),
            false,
            false,
        )))
    }
    .await;
    result.unwrap_or_else(|e| ToolOutcome::Failed(e.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn call(command: &str) -> ToolCall {
        ToolCall {
            service: None,
            session_id: None,
            cwd: None,
            destination: None,
            id: "windows-test".into(),
            command: command.into(),
            purpose: "test".into(),
            target: Target::Background,
            timeout: Duration::from_secs(30),
            run_in_background: false,
            exec_limits: Default::default(),
            class: shellmate_ai::policy::classify(command),
        }
    }
    #[tokio::test]
    async fn powershell_captures_output_directory_and_exit_status() {
        let root = tempfile::tempdir().unwrap();
        let cwd = root.path().join("space 中文");
        std::fs::create_dir(&cwd).unwrap();
        let spool = Spool::create(root.path(), "windows", "output").unwrap();
        let out=local(&call("[Console]::WriteLine($PWD.Path); [Console]::Error.WriteLine('stderr-text'); exit 7"),cwd.clone(),&shellmate_core::platform::default_shell(),None,&spool).await;
        let ToolOutcome::Completed(out) = out else {
            panic!("{out:?}");
        };
        assert_eq!(out.exit_code, Some(7));
        spool.finish().unwrap();
        let text = std::fs::read_to_string(spool.path()).unwrap();
        assert!(text.contains("stderr-text"));
        // Windows can return a different casing or expand a short path spelling.
        // Compare the actual directory, keeping Unicode and whitespace in the fixture.
        let expected = cwd.canonicalize().unwrap();
        assert!(text.lines().filter(|line| !line.starts_with("[stderr] "))
            .any(|line| std::path::Path::new(line).canonicalize().is_ok_and(|path| path == expected)),
            "working directory missing from output: {text:?}; expected {expected:?}");
    }
    #[tokio::test]
    async fn cancellation_closes_the_owned_process_tree() {
        let root = tempfile::tempdir().unwrap();
        let marker = root.path().join("escaped");
        let child_script = format!(
            "Start-Sleep -Seconds 2; Set-Content -LiteralPath '{}' -Value leaked",
            marker.display()
        );
        let command = format!(
            "$code=[Convert]::ToBase64String([Text.Encoding]::Unicode.GetBytes('{}')); Start-Process -FilePath (Get-Process -Id $PID).Path -ArgumentList @('-NoProfile','-EncodedCommand',$code) -NoNewWindow; [Console]::WriteLine('child-started'); Start-Sleep -Seconds 30",
            child_script.replace('\'', "''")
        );
        let spool = Spool::create(root.path(), "windows", "cancel").unwrap();
        let request = call(&command);
        let shell = shellmate_core::platform::default_shell();
        let path = root.path().to_path_buf();
        let output = spool.clone();
        let task = tokio::spawn(async move { local(&request, path, &shell, None, &output).await });
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            if std::fs::read_to_string(spool.path())
                .unwrap_or_default()
                .contains("child-started")
            {
                break;
            }
            assert!(
                Instant::now() < deadline && !task.is_finished(),
                "child never started"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        task.abort();
        let _ = task.await;
        tokio::time::sleep(Duration::from_secs(3)).await;
        assert!(!marker.exists());
    }
}
