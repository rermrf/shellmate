use super::*;
use std::{
    io::{ErrorKind, Read},
    os::{fd::AsRawFd, unix::process::CommandExt},
    process::{Child, Command, Stdio},
};
/// The parent is reaped and the entire process group is killed on every exit path.
struct ProcessGroup(Child);
impl Drop for ProcessGroup {
    fn drop(&mut self) {
        // SAFETY: spawn created this process group; the child remains owned by this guard.
        unsafe {
            libc::kill(-(self.0.id() as i32), libc::SIGKILL);
        }
        let _ = self.0.wait();
    }
}
fn nonblocking(fd: &impl AsRawFd) -> std::io::Result<()> {
    // SAFETY: the descriptor is borrowed from a live pipe and is not closed here.
    unsafe {
        let flags = libc::fcntl(fd.as_raw_fd(), libc::F_GETFL);
        if flags < 0 || libc::fcntl(fd.as_raw_fd(), libc::F_SETFL, flags | libc::O_NONBLOCK) < 0 {
            return Err(std::io::Error::last_os_error());
        }
    }
    Ok(())
}
fn drain(pipe: &mut impl Read, spool: &Spool, stderr: bool) -> std::io::Result<bool> {
    let mut buf = [0; 8192];
    // One chunk per pipe per poll, preserving observed interleaving and cancellation.
    loop {
        match pipe.read(&mut buf) {
            Ok(0) => return Ok(true),
            Ok(n) => {
                if !spool.write(&buf[..n], stderr)? {
                    return Err(std::io::Error::other("输出超过 5 GB，命令已停止"));
                }
                return Ok(false);
            }
            Err(e) if e.kind() == ErrorKind::WouldBlock => return Ok(false),
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }
}
pub async fn local(
    call: &ToolCall,
    cwd: PathBuf,
    shell: &str,
    home: Option<&std::path::Path>,
    spool: &Spool,
) -> ToolOutcome {
    let started = Instant::now();
    let result = async {
        let mut command = Command::new(shell);
        command
            .arg("-c")
            .arg(wrapped(&call.command))
            .current_dir(cwd)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .process_group(0);
        if let Some(home) = home {
            command.env("HOME", home).env("ZDOTDIR", home);
        }
        let mut child = ProcessGroup(command.spawn()?);
        let mut stdout = child.0.stdout.take().unwrap();
        let mut stderr = child.0.stderr.take().unwrap();
        nonblocking(&stdout)?;
        nonblocking(&stderr)?;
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
                status = child.0.try_wait()?;
            }
            if status.is_some() && eof.0 && eof.1 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        use std::os::unix::process::ExitStatusExt;
        let code = status.and_then(|s| s.code().or_else(|| s.signal().map(|n| 128 + n)));
        drop(child);
        Ok::<_, std::io::Error>(ToolOutcome::Completed(shape(
            [],
            [],
            code,
            started.elapsed(),
            false,
            false,
        )))
    }
    .await;
    result.unwrap_or_else(|e| ToolOutcome::Failed(e.to_string()))
}
