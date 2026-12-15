//! A local ProxyCommand provides both halves of the first SSH transport.
use std::io;
use std::process::Stdio;
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncWrite};
use tokio::process::{Child, Command};
use tokio::sync::{oneshot, watch};
use tokio::task::JoinHandle;

use crate::{SshError, SshHost};

fn expand(template: &str, host: &SshHost) -> Result<String, SshError> {
    let mut result = String::with_capacity(template.len());
    let mut chars = template.chars();
    while let Some(c) = chars.next() {
        if c != '%' {
            result.push(c);
            continue;
        }
        let token = chars
            .next()
            .ok_or_else(|| SshError::Proxy("ProxyCommand 末尾缺少 % 占位符".into()))?;
        let value = match token {
            '%' => {
                result.push('%');
                continue;
            }
            'p' => {
                result.push_str(&host.port.to_string());
                continue;
            }
            'h' => &host.host,
            'n' => &host.alias,
            'r' => &host.user,
            _ => return Err(SshError::Proxy(format!("ProxyCommand 无法识别占位符 %{token}"))),
        };
        // These values are data from a host record, including imported ones.
        // They can occur inside arbitrary shell quoting in the trusted template.
        if value.is_empty()
            || value.starts_with('-')
            || !value
                .chars()
                .all(|ch| ch.is_alphanumeric() || ".-_:[]@+".contains(ch) || (cfg!(unix) && ch == '%'))
        {
            return Err(SshError::Proxy(format!(
                "ProxyCommand 的 %{token} 含有不适合插入命令的字符"
            )));
        }
        result.push_str(value);
    }
    Ok(result)
}

/// Own the process *outside* the russh stream. russh may keep its handshake
/// task alive after the caller cancels; dropping this guard closes its pipes.
pub(crate) struct Process {
    child: Child,
    #[cfg(windows)]
    _job: shellmate_core::platform::windows::Job,
}

impl Process {
    pub fn start(
        template: &str,
        host: &SshHost,
        started: oneshot::Sender<()>,
    ) -> Result<(Self, impl AsyncRead + AsyncWrite + Unpin + Send + 'static), SshError> {
        let expanded = expand(template, host)?;
        let mut process = spawn(&expanded).map_err(|e| SshError::Proxy(format!("启动 ProxyCommand 失败：{e}")))?;
        let reader = process.child.stdout.take().expect("stdout was piped");
        let mut started = Some(started);
        let reader = tokio_util::io::InspectReader::new(reader, move |bytes: &[u8]| {
            if !bytes.is_empty()
                && let Some(signal) = started.take()
            {
                let _ = signal.send(());
            }
        });
        let writer = process.child.stdin.take().expect("stdin was piped");
        Ok((process, tokio::io::join(reader, writer)))
    }

    pub async fn handshake_error(&mut self, error: SshError) -> SshError {
        if !matches!(error, SshError::Handshake(_)) {
            return error;
        }
        // EOF and process exit may arrive in either order. Keep a genuine SSH
        // negotiation error if the helper is still running.
        if let Ok(Ok(status)) = tokio::time::timeout(Duration::from_millis(100), self.exit_status()).await
            && !status.success()
        {
            return SshError::Proxy(format!("ProxyCommand 已退出（{status}）"));
        }
        error
    }

    pub fn until_closed(self, mut closed: watch::Receiver<bool>) -> RunningCommand {
        RunningCommand(tokio::spawn(async move {
            let _ = closed.wait_for(|closed| *closed).await;
            drop(self);
        }))
    }

    async fn exit_status(&mut self) -> io::Result<std::process::ExitStatus> {
        #[cfg(unix)]
        if let Some(pid) = self.child.id() {
            // Keep the group leader's PID reserved until cleanup. A failed helper
            // may already have exited, leaving another member of its pipeline alive.
            while !has_exited(pid)? {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            kill_group(pid);
        }
        self.child.wait().await
    }
}

pub(crate) struct RunningCommand(JoinHandle<()>);

impl Drop for RunningCommand {
    fn drop(&mut self) {
        self.0.abort();
    }
}

fn pipe(command: &mut Command) -> io::Result<Child> {
    command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .kill_on_drop(true)
        .spawn()
}

#[cfg(unix)]
fn spawn(expanded: &str) -> io::Result<Process> {
    let shell = std::env::var_os("SHELL")
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "/bin/sh".into());
    let mut command = Command::new(shell);
    command.arg("-c").arg(format!("exec {expanded}")).process_group(0);
    Ok(Process {
        child: pipe(&mut command)?,
    })
}

#[cfg(unix)]
fn has_exited(pid: u32) -> io::Result<bool> {
    let mut info = std::mem::MaybeUninit::<libc::siginfo_t>::zeroed();
    let options = libc::WEXITED | libc::WNOHANG | libc::WNOWAIT;
    // SAFETY: waitid writes siginfo_t for our own unreaped child. The
    // zero-initialized si_pid is zero when there is no status to report.
    if unsafe { libc::waitid(libc::P_PID, pid, info.as_mut_ptr(), options) } == -1 {
        return Err(io::Error::last_os_error());
    }
    Ok(unsafe { info.assume_init().si_pid() } != 0)
}

#[cfg(unix)]
fn kill_group(pid: u32) {
    // SAFETY: spawn placed this child in its own process group, and the caller
    // still owns the unreaped group leader.
    unsafe {
        libc::kill(-(pid as i32), libc::SIGKILL);
    }
}

#[cfg(unix)]
impl Drop for Process {
    fn drop(&mut self) {
        if let Some(pid) = self.child.id() {
            kill_group(pid);
        }
    }
}

#[cfg(windows)]
fn spawn(expanded: &str) -> io::Result<Process> {
    use shellmate_core::platform::windows::{Job, resume};
    use windows_sys::Win32::System::Threading::{CREATE_NO_WINDOW, CREATE_SUSPENDED};

    let shell = std::env::var_os("SystemRoot")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| "C:\\Windows".into())
        .join("System32\\cmd.exe");
    let mut command = Command::new(shell);
    command
        .args(["/D", "/V:OFF", "/S", "/C"])
        .raw_arg(format!("\"{expanded}\""))
        .creation_flags(CREATE_NO_WINDOW | CREATE_SUSPENDED);
    let job = Job::new()?;
    let child = pipe(&mut command)?;
    let pid = child.id().ok_or_else(|| io::Error::other("ProxyCommand 没有进程 ID"))?;
    job.assign_pid(pid)?;
    resume(pid)?;
    Ok(Process { child, _job: job })
}

#[cfg(test)]
mod tests {
    use super::*;
    use shellmate_core::AuthMethod;

    #[test]
    fn placeholders_are_single_pass_and_host_data_cannot_become_shell_syntax() {
        let mut host = SshHost::new("::1", 2222, "alice", AuthMethod::Agent);
        host.alias = "home-cf".into();
        assert_eq!(
            expand("app '%n' [%h]:%p %r %%h", &host).unwrap(),
            "app 'home-cf' [::1]:2222 alice %h"
        );
        assert!(expand("app %x", &host).is_err());
        assert!(expand("app %", &host).is_err());
        host.alias = "Production (east)".into();
        assert!(expand("app %h", &host).is_ok(), "an unused display name has no effect");
        for value in ["$(whoami)", "bad\nname", "'quoted'", "two words", "-option", "a&b"] {
            host.host = value.into();
            assert!(expand("app '%h'", &host).is_err());
        }
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn windows_command_runs_with_piped_stdout() {
        use tokio::io::AsyncReadExt;
        let host = SshHost::new("example.test", 22, "me", AuthMethod::Agent);
        let (started, ready) = oneshot::channel();
        let (_process, mut stream) = Process::start("echo %h:%p", &host, started).unwrap();
        let mut text = String::new();
        stream.read_to_string(&mut text).await.unwrap();
        ready.await.unwrap();
        assert_eq!(text.trim(), "example.test:22");
    }
}
