//! Local `ProxyCommand` transport for SSH connections.

use std::pin::Pin;
use std::process::Stdio;
use std::task::{Context, Poll};

use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};

use crate::error::SshError;

/// Expands OpenSSH `ProxyCommand` tokens (`%h`, `%p`, `%r`, `%n`, `%%`).
pub(crate) fn expand_proxy_command(template: &str, host: &str, port: u16, user: &str) -> String {
    let mut out = String::with_capacity(template.len() + host.len());
    let mut chars = template.chars();
    while let Some(ch) = chars.next() {
        if ch == '%' {
            match chars.next() {
                Some('%') => out.push('%'),
                Some('h' | 'n') => out.push_str(host),
                Some('p') => out.push_str(&port.to_string()),
                Some('r') => out.push_str(user),
                Some(other) => {
                    out.push('%');
                    out.push(other);
                }
                None => out.push('%'),
            }
        } else {
            out.push(ch);
        }
    }
    out
}

/// An `AsyncRead + AsyncWrite` stream backed by a child process's stdin/stdout.
///
/// The child is spawned with `kill_on_drop(true)` so closing the SSH transport
/// terminates the proxy process cleanly.
pub(crate) struct ProxyCommandStream {
    _child: Child,
    stdin: ChildStdin,
    stdout: ChildStdout,
}

impl ProxyCommandStream {
    pub(crate) fn spawn(command: &str, host: &str, port: u16) -> Result<Self, SshError> {
        let mut cmd = shell_command(command);
        cmd.stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);

        let mut child = cmd.spawn().map_err(|err| SshError::Connect {
            host: host.to_string(),
            port,
            reason: format!("无法启动 ProxyCommand（{command}）：{err}"),
        })?;

        let stdin = child.stdin.take().ok_or_else(|| SshError::Connect {
            host: host.to_string(),
            port,
            reason: "ProxyCommand 未提供标准输入管道".into(),
        })?;
        let stdout = child.stdout.take().ok_or_else(|| SshError::Connect {
            host: host.to_string(),
            port,
            reason: "ProxyCommand 未提供标准输出管道".into(),
        })?;

        Ok(Self { _child: child, stdin, stdout })
    }
}

#[cfg(unix)]
fn shell_command(command: &str) -> Command {
    let mut cmd = Command::new("/bin/sh");
    cmd.args(["-c", command]);
    // GUI apps on macOS often inherit a minimal PATH without Homebrew / local bins.
    let current_path = std::env::var_os("PATH").unwrap_or_default();
    let mut paths: Vec<std::path::PathBuf> = std::env::split_paths(&current_path).collect();
    for extra in ["/opt/homebrew/bin", "/usr/local/bin"] {
        let p = std::path::Path::new(extra);
        if !paths.iter().any(|existing| existing == p) {
            paths.push(p.to_path_buf());
        }
    }
    if let Ok(joined) = std::env::join_paths(paths) {
        cmd.env("PATH", joined);
    }
    cmd
}

#[cfg(windows)]
fn shell_command(command: &str) -> Command {
    let mut cmd = Command::new("cmd");
    cmd.args(["/C", command]);
    cmd
}

impl AsyncRead for ProxyCommandStream {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.stdout).poll_read(cx, buf)
    }
}

impl AsyncWrite for ProxyCommandStream {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        Pin::new(&mut self.stdin).poll_write(cx, buf)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.stdin).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.stdin).poll_shutdown(cx)
    }
}

#[cfg(test)]
mod tests {
    use super::expand_proxy_command;

    #[test]
    fn expands_openssh_tokens() {
        assert_eq!(
            expand_proxy_command("/opt/homebrew/bin/cloudflared access ssh --hostname %h", "ssh.example.com", 22, "sagiri"),
            "/opt/homebrew/bin/cloudflared access ssh --hostname ssh.example.com"
        );
        assert_eq!(
            expand_proxy_command("ssh -W %h:%p %r@bastion %%", "10.0.0.5", 2222, "ops"),
            "ssh -W 10.0.0.5:2222 ops@bastion %"
        );
    }
}
