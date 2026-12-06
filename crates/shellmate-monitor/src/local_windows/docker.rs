//! Docker CLI transport for the Windows local monitor: literal argv, hidden window and owned job.
use crate::{
    ContainerAccess, ContainerRuntime, RuntimeKind, commands::Command as Words, probe::LocalDocker,
};
use shellmate_core::platform::windows::{Job, resume};
use shellmate_ssh::{ExecOutput, ExecStatus};
use std::{
    ffi::OsStr,
    io,
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, BufReader},
    process::{Child, ChildStderr, ChildStdout, Command},
};
use windows_sys::Win32::System::Threading::{CREATE_NO_WINDOW, CREATE_SUSPENDED};

fn resolve(
    path: &OsStr,
    program_files: Option<&Path>,
    local_app_data: Option<&Path>,
) -> Option<PathBuf> {
    std::env::split_paths(path)
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join("docker.exe"))
        .chain(program_files.map(|dir| dir.join("Docker/Docker/resources/bin/docker.exe")))
        .chain(
            local_app_data.map(|dir| dir.join("Programs/DockerDesktop/resources/bin/docker.exe")),
        )
        .find(|path| path.is_file() && path.to_str().is_some())
}

pub(crate) fn path() -> Option<PathBuf> {
    resolve(
        &std::env::var_os("PATH").unwrap_or_default(),
        std::env::var_os("ProgramFiles").as_deref().map(Path::new),
        std::env::var_os("LOCALAPPDATA").as_deref().map(Path::new),
    )
}

struct Process {
    child: Child,
    job: Job,
}
impl Drop for Process {
    fn drop(&mut self) {
        self.job.terminate();
    }
}
impl Process {
    fn spawn(cmd: &mut Command) -> io::Result<Self> {
        let job = Job::new()?;
        let child = cmd
            .creation_flags(CREATE_NO_WINDOW | CREATE_SUSPENDED)
            .kill_on_drop(true)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        let process = Self { child, job };
        let pid = process
            .child
            .id()
            .ok_or_else(|| io::Error::other("Docker 命令已退出"))?;
        process.job.assign_pid(pid)?;
        resume(pid)?;
        Ok(process)
    }
}

async fn bounded(mut pipe: impl AsyncRead + Unpin, limit: usize) -> io::Result<(Vec<u8>, bool)> {
    let mut data = Vec::new();
    (&mut pipe)
        .take(limit as u64 + 1)
        .read_to_end(&mut data)
        .await?;
    let truncated = data.len() > limit;
    if truncated {
        data.truncate(limit);
        tokio::io::copy(&mut pipe, &mut tokio::io::sink()).await?;
    }
    Ok((data, truncated))
}

async fn output(cmd: &mut Command, timeout: Duration, limit: usize) -> io::Result<ExecOutput> {
    let mut process = Process::spawn(cmd)?;
    let stdout = process.child.stdout.take().unwrap();
    let stderr = process.child.stderr.take().unwrap();
    let ((stdout, large_out), (stderr, large_err), status) = tokio::time::timeout(timeout, async {
        tokio::try_join!(
            bounded(stdout, limit),
            bounded(stderr, limit),
            process.child.wait()
        )
    })
    .await??;
    Ok(ExecOutput {
        stdout,
        stderr,
        status: status
            .code()
            .map_or(ExecStatus::Unknown, |n| ExecStatus::Code(n as u32)),
        truncated: large_out || large_err,
    })
}

fn native(runtime: &ContainerRuntime, words: &Words) -> io::Result<Command> {
    let words = crate::docker::windows::command(runtime, words).map_err(io::Error::other)?;
    let mut cmd = Command::new(&words.argv()[0]);
    cmd.args(&words.argv()[1..]);
    for var in [
        "DOCKER_CONTEXT",
        "DOCKER_HOST",
        "DOCKER_TLS",
        "DOCKER_TLS_VERIFY",
        "DOCKER_CERT_PATH",
    ] {
        cmd.env_remove(var);
    }
    Ok(cmd)
}

pub(crate) async fn exec(
    runtime: &ContainerRuntime,
    words: &Words,
    timeout: Duration,
    limit: usize,
) -> io::Result<ExecOutput> {
    output(&mut native(runtime, words)?, timeout, limit).await
}

fn checked(result: io::Result<ExecOutput>) -> Result<String, String> {
    let out = result.map_err(|e| e.to_string())?;
    if out.truncated {
        return Err("Docker 返回的数据过长".into());
    }
    if out.status.success() {
        return Ok(out.stdout_text());
    }
    let stderr = out.stderr_text();
    let message = if stderr.trim().is_empty() {
        out.stdout_text()
    } else {
        stderr
    };
    if message.trim().is_empty() {
        Err(format!("Docker 命令失败（{:?}）", out.status))
    } else {
        Err(message.trim().chars().take(600).collect())
    }
}

pub(crate) async fn probe(path: &Path) -> ContainerRuntime {
    let mut runtime = ContainerRuntime {
        local: Some(LocalDocker {
            host: String::new(),
            os: String::new(),
            error: None,
        }),
        kind: RuntimeKind::Docker,
        path: path.to_string_lossy().into_owned(),
        access: ContainerAccess::User,
        version: None,
    };
    let result = async {
        let text = checked(
            output(
                Command::new(path).args([
                    "context",
                    "inspect",
                    "--format",
                    "{{json .Endpoints.docker.Host}}",
                ]),
                Duration::from_secs(4),
                8192,
            )
            .await,
        )?;
        let host: String = serde_json::from_str(text.trim())
            .map_err(|_| "无法读取当前 Docker context 的连接地址".to_string())?;
        runtime.local.as_mut().unwrap().host = host.clone();
        if !crate::docker::windows::local_pipe(&host) {
            return Err(
                "当前 Docker context 未指向本机命名管道，请在 Docker 中切换到本机引擎后重试".into(),
            );
        }
        let words = Words::new([
            runtime.path.as_str(),
            "version",
            "--format",
            "{{json .Server}}",
        ])
        .unwrap();
        let text = checked(exec(&runtime, &words, Duration::from_secs(4), 8192).await)?;
        let json: serde_json::Value = serde_json::from_str(text.trim())
            .map_err(|_| "无法读取 Docker Engine 版本".to_string())?;
        let version = json["Version"]
            .as_str()
            .filter(|v| !v.is_empty())
            .ok_or("Docker Engine 未返回版本")?;
        runtime.version = Some(version.into());
        runtime.local.as_mut().unwrap().os = json["Os"].as_str().unwrap_or_default().into();
        Ok::<_, String>(())
    }
    .await;
    if let Err(error) = result {
        runtime.access =
            if !crate::docker::windows::local_pipe(&runtime.local.as_ref().unwrap().host) {
                ContainerAccess::Error
            } else if ["access is denied", "permission denied"]
                .iter()
                .any(|word| error.to_ascii_lowercase().contains(word))
            {
                ContainerAccess::Denied
            } else {
                ContainerAccess::NoDaemon
            };
        runtime.local.as_mut().unwrap().error = Some(error);
    }
    runtime
}

// Keep partial input between polls so select cancellation cannot lose a half-read line.
struct Reader<R> {
    pipe: BufReader<R>,
    buffer: Vec<u8>,
    truncated: bool,
    ended: bool,
}
impl<R: AsyncRead + Unpin> Reader<R> {
    fn new(pipe: R) -> Self {
        Self {
            pipe: BufReader::new(pipe),
            buffer: Vec::new(),
            truncated: false,
            ended: false,
        }
    }
    async fn line(&mut self) -> io::Result<Option<String>> {
        if self.ended {
            return Ok(None);
        }
        loop {
            let bytes = self.pipe.fill_buf().await?;
            let eof = bytes.is_empty();
            let newline = bytes.iter().position(|b| *b == b'\n');
            let n = newline.map_or(bytes.len(), |i| i + 1);
            let keep = n.min((64usize << 10).saturating_sub(self.buffer.len()));
            self.buffer.extend_from_slice(&bytes[..keep]);
            self.truncated |= n > keep;
            self.pipe.consume(n);
            if eof || newline.is_some() {
                self.ended = eof;
                if eof && self.buffer.is_empty() && !self.truncated {
                    return Ok(None);
                }
                let mut text = String::from_utf8_lossy(&self.buffer)
                    .trim_end_matches(['\r', '\n'])
                    .to_owned();
                if self.truncated {
                    text.push_str(" …（本行过长，已截断）");
                }
                self.buffer.clear();
                self.truncated = false;
                return Ok(Some(text));
            }
        }
    }
}

pub(crate) struct Stream {
    process: Process,
    stdout: Reader<ChildStdout>,
    stderr: Reader<ChildStderr>,
    merge: bool,
    error: String,
}
impl Stream {
    pub(crate) fn open(runtime: &ContainerRuntime, words: &Words, merge: bool) -> io::Result<Self> {
        let mut process = Process::spawn(&mut native(runtime, words)?)?;
        let stdout = Reader::new(process.child.stdout.take().unwrap());
        let stderr = Reader::new(process.child.stderr.take().unwrap());
        Ok(Self {
            process,
            stdout,
            stderr,
            merge,
            error: String::new(),
        })
    }
    pub(crate) async fn next_line(&mut self) -> Option<String> {
        while !self.stdout.ended || !self.stderr.ended {
            let (line, stderr) = tokio::select! {
                line = self.stdout.line(), if !self.stdout.ended => (line, false),
                line = self.stderr.line(), if !self.stderr.ended => (line, true),
            };
            match line {
                Ok(Some(line)) => {
                    if stderr {
                        self.error = line.chars().take(600).collect();
                    }
                    if !stderr || self.merge {
                        return Some(line);
                    }
                }
                Ok(None) => {}
                Err(err) => {
                    self.error = err.to_string();
                    self.stdout.ended = true;
                    self.stderr.ended = true;
                    self.process.job.terminate();
                }
            }
        }
        None
    }
    pub(crate) async fn finish(&mut self) -> String {
        match self.process.child.wait().await {
            Ok(status) if status.success() => String::new(),
            Ok(_) if !self.error.is_empty() => self.error.clone(),
            Ok(status) => status.to_string(),
            Err(err) => err.to_string(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_absolute_cli_paths_and_docker_desktop_fallback() {
        let root = tempfile::tempdir().unwrap();
        let bin = root.path().join("工具 ' bin");
        std::fs::create_dir(&bin).unwrap();
        std::fs::write(bin.join("docker.exe"), b"fixture").unwrap();
        let path = std::env::join_paths([Path::new("relative"), &bin]).unwrap();
        assert_eq!(resolve(&path, None, None), Some(bin.join("docker.exe")));
        let desktop = root.path().join("Docker/Docker/resources/bin");
        std::fs::create_dir_all(&desktop).unwrap();
        std::fs::write(desktop.join("docker.exe"), b"fixture").unwrap();
        assert_eq!(
            resolve(OsStr::new(""), Some(root.path()), None),
            Some(desktop.join("docker.exe"))
        );
    }

    #[tokio::test]
    async fn output_drains_both_pipes_and_enforces_its_deadline() {
        let powershell = PathBuf::from(std::env::var_os("SystemRoot").unwrap())
            .join("System32/WindowsPowerShell/v1.0/powershell.exe");
        let out = output(
            Command::new(&powershell).args([
                "-NoProfile",
                "-Command",
                "[Console]::Out.Write(('a' * 100000)); [Console]::Error.Write(('b' * 100000))",
            ]),
            Duration::from_secs(15),
            1024,
        )
        .await
        .unwrap();
        assert!(out.status.success() && out.truncated);
        assert_eq!(out.stdout, vec![b'a'; 1024]);
        assert_eq!(out.stderr, vec![b'b'; 1024]);
        let started = std::time::Instant::now();
        let err = output(
            Command::new(&powershell).args(["-NoProfile", "-Command", "Start-Sleep -Seconds 30"]),
            Duration::from_millis(250),
            1024,
        )
        .await
        .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::TimedOut);
        assert!(started.elapsed() < Duration::from_secs(10));
    }

    #[tokio::test]
    async fn long_lines_and_crlf_stay_bounded_and_recover() {
        let mut bytes = vec![b'x'; 100_000];
        bytes.extend_from_slice(b"\r\nnext\r\n");
        let mut reader = Reader::new(bytes.as_slice());
        let line = reader.line().await.unwrap().unwrap();
        assert!(line.len() < 66_000 && line.ends_with("（本行过长，已截断）"));
        assert_eq!(reader.line().await.unwrap().as_deref(), Some("next"));
        assert_eq!(reader.line().await.unwrap(), None);
    }
}
