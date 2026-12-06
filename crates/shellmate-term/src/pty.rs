//! Local pseudo-terminal backend built on `portable-pty`.

use std::io::{Read, Write};
use std::path::PathBuf;
use std::thread;

use anyhow::{Context as _, Result};
use portable_pty::{ChildKiller, CommandBuilder, MasterPty, PtySize, native_pty_system};
use shellmate_core::io::{ProcessInfo, PtyDims, TerminalBackend};

#[cfg(target_os = "macos")]
mod startup;
#[cfg(target_os = "macos")]
mod activity;

/// How to launch the local shell.
#[derive(Clone, Debug)]
pub struct PtyOptions {
    /// Shell program; defaults to `$SHELL`, then `/bin/zsh`.
    pub shell: Option<String>,
    /// Start as a login shell (`-l`) so `~/.zprofile` and PATH match Terminal.app.
    pub login: bool,
    pub cwd: Option<PathBuf>,
}

impl Default for PtyOptions {
    fn default() -> Self {
        Self {
            shell: None,
            login: true,
            cwd: None,
        }
    }
}

impl PtyOptions {
    pub fn shell_path(&self) -> String {
        self.shell.clone().unwrap_or_else(shellmate_core::platform::default_shell)
    }

    /// Display form, e.g. `/bin/zsh -l`.
    pub fn command_line(&self) -> String {
        let shell = self.shell_path();
        if shellmate_core::platform::shell_login(&shell, self.login) {
            format!("{shell} -l")
        } else {
            shell
        }
    }
}

pub struct LocalPty {
    #[cfg(windows)]
    job: shellmate_core::platform::windows::Job,
    owned_program: bool,
    running: std::sync::Arc<std::sync::atomic::AtomicBool>,
    pid: Option<u32>,
    #[cfg(target_os = "macos")]
    initial_program: String,
    master: Box<dyn MasterPty + Send>,
    writer: Box<dyn Write + Send>,
    killer: Box<dyn ChildKiller + Send + Sync>,
    _integration: Option<shellmate_core::shell_integration::StartupFiles>,
}

impl LocalPty {
    /// Spawns the shell. `on_output` runs on a reader thread for every chunk of
    /// output; `on_exit` runs once with the exit code when the shell exits.
    pub fn spawn(
        options: &PtyOptions,
        dims: PtyDims,
        on_output: impl FnMut(&[u8]) + Send + 'static,
        on_exit: impl FnOnce(Option<u32>) + Send + 'static,
    ) -> Result<Self> {
        let mut cmd = CommandBuilder::new(options.shell_path());
        let integration = Self::integrate(&mut cmd, options.login).unwrap_or_else(|_| {
            log::warn!("shell integration startup unavailable; using ordinary shell"); None
        });
        if integration.is_none() && shellmate_core::platform::shell_login(&options.shell_path(), options.login) {
            cmd.arg("-l");
        }
        let home = std::env::home_dir();
        if let Some(cwd) = options.cwd.clone().or(home) {
            cmd.cwd(cwd);
        }
        cmd.env("TERM", "xterm-256color");
        cmd.env("COLORTERM", "truecolor");
        cmd.env("TERM_PROGRAM", "Shellmate");
        cmd.env("TERM_PROGRAM_VERSION", env!("CARGO_PKG_VERSION"));
        // Apps launched from Finder have no locale; without one zsh mangles CJK input.
        if std::env::var("LANG").map(|l| l.is_empty()).unwrap_or(true) {
            cmd.env("LANG", "en_US.UTF-8");
        }

        let mut pty = Self::spawn_builder(cmd, dims, on_output, on_exit)?;
        pty._integration = integration;
        Ok(pty)
    }

    fn integrate(cmd: &mut CommandBuilder, login: bool) -> std::io::Result<Option<shellmate_core::shell_integration::StartupFiles>> {
        let name = cmd.get_argv().first().and_then(|p|std::path::Path::new(p).file_name()).and_then(|n|n.to_str()).unwrap_or("");
        if shellmate_core::platform::shell_kind(name) == shellmate_core::platform::Shell::PowerShell {
            cmd.arg("-NoLogo");
            if cmd.get_env("SHELLMATE_SHELL_INTEGRATION")==Some(std::ffi::OsStr::new("0")) { return Ok(None); }
            let files=shellmate_core::shell_integration::StartupFiles::create()?;
            cmd.args(["-ExecutionPolicy", "Bypass", "-NoExit", "-Command"]);
            // Dot-source after normal profiles; do not redirect PSReadLine history.
            cmd.arg(format!(". '{}'", files.path().join("powershell.ps1").to_string_lossy().replace('\'', "''")));
            return Ok(Some(files));
        }
        if !matches!(name,"zsh"|"bash") || cmd.get_env("SHELLMATE_SHELL_INTEGRATION")==Some(std::ffi::OsStr::new("0")) { return Ok(None); }
        let zsh=name=="zsh";
        let files=shellmate_core::shell_integration::StartupFiles::create()?;
        cmd.env("SHELLMATE_INIT_DIR", files.path());
        if zsh {
            let original=cmd.get_env("ZDOTDIR").map(std::ffi::OsStr::to_owned);
            cmd.env("SHELLMATE_ORIGINAL_ZDOTDIR_SET",if original.is_some(){"x"}else{""});
            cmd.env("SHELLMATE_ORIGINAL_ZDOTDIR",original.unwrap_or_default());
            cmd.env("ZDOTDIR",files.path());
            if login { cmd.arg("-l"); }
        } else {
            cmd.env("SHELLMATE_LOGIN_SHELL",if login{"1"}else{"0"});
            cmd.arg("--rcfile");cmd.arg(files.path().join("bashrc"));
            cmd.arg("-i");
        }
        Ok(Some(files))
    }

    /// Launch an external transport client using the same PTY path as shells.
    /// Secret environment values are never included in error messages/argv.
    pub fn spawn_program(
        program: &shellmate_core::Program,
        dims: PtyDims,
        on_output: impl FnMut(&[u8]) + Send + 'static,
        on_exit: impl FnOnce(Option<u32>) + Send + 'static,
    ) -> Result<Self> {
        let mut cmd = CommandBuilder::new(&program.executable);
        cmd.args(&program.args);
        for (key, value) in &program.env {
            cmd.env(key, value.expose());
        }
        if let Some(cwd) = &program.cwd {
            cmd.cwd(cwd);
        }
        Self::spawn_builder(cmd, dims, on_output, on_exit)
    }
    /// An Agent-owned program is terminated with its PTY process group when closed.
    pub fn spawn_owned_program(program:&shellmate_core::Program,dims:PtyDims,on_output:impl FnMut(&[u8])+Send+'static,on_exit:impl FnOnce(Option<u32>)+Send+'static)->Result<Self>{
        let mut pty=Self::spawn_program(program,dims,on_output,on_exit)?;pty.owned_program=true;Ok(pty)
    }

    fn spawn_builder(
        cmd: CommandBuilder,
        dims: PtyDims,
        mut on_output: impl FnMut(&[u8]) + Send + 'static,
        on_exit: impl FnOnce(Option<u32>) + Send + 'static,
    ) -> Result<Self> {
        #[cfg(target_os = "macos")]
        let initial_program = cmd.get_argv().first()
            .and_then(|arg| std::path::Path::new(arg).file_name())
            .map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
        let dims = nonzero_dims(dims);
        let pair = native_pty_system()
            .openpty(pty_size(dims))
            .context("无法分配 PTY")?;
        // Some PTY implementations defer TIOCSWINSZ. Do it explicitly BEFORE
        // exec: mosh-client exits with Error: vector if either dimension is 0.
        pair.master
            .resize(pty_size(dims))
            .context("无法设置 PTY 大小")?;
        let mut reader = pair.master.try_clone_reader().context("clone pty reader")?;
        let writer = pair.master.take_writer().context("take pty writer")?;
        #[cfg(windows)]
        let job = shellmate_core::platform::windows::Job::new()?;
        let mut child = pair
            .slave
            .spawn_command(cmd)
            .map_err(|_| anyhow::anyhow!("无法启动终端进程，请检查程序路径和权限"))?;
        #[cfg(windows)]
        {
            let assigned = child.process_id().ok_or_else(|| std::io::Error::other("终端进程没有 PID"))
                .and_then(|pid| job.assign_pid(pid));
            if let Err(err) = assigned {
                let _ = child.kill(); let _ = child.wait(); return Err(err.into());
            }
        }
        drop(pair.slave);
        let pid = child.process_id();
        let running=std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
        let child_running=running.clone();
        let mut killer = child.clone_killer();
        let (read_done, drained) = std::sync::mpsc::channel();
        if let Err(e) = thread::Builder::new()
            .name("pty-reader".into())
            .spawn(move || {
                let mut buf = vec![0u8; 64 * 1024];
                loop {
                    match reader.read(&mut buf) {
                        Ok(0) => break,
                        Ok(n) => on_output(&buf[..n]),
                        Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                        Err(_) => break,
                    }
                }
                let _ = read_done.send(());
            })
        {
            let _ = killer.kill();
            let _ = child.wait();
            return Err(e.into());
        }
        if let Err(e) = thread::Builder::new()
            .name("pty-wait".into())
            .spawn(move || {
                let code = child.wait().ok().map(|s| s.exit_code());
                child_running.store(false,std::sync::atomic::Ordering::Release);
                // Drain the final command/error output before announcing exit. A
                // descendant holding a slave open must not hang the wait forever.
                let _ = drained.recv_timeout(std::time::Duration::from_millis(500));
                on_exit(code);
            })
        {
            let _ = killer.kill();
            return Err(e.into());
        }
        Ok(Self {
            #[cfg(windows)] job,
            _integration:None,
            owned_program:false,
            running,
            pid,
            #[cfg(target_os = "macos")]
            initial_program,
            master: pair.master,
            writer,
            killer,
        })
    }
}

/// Retain the current pane geometry; use standard terminal dimensions only
/// before the first layout (never pass a 0×0 winsize to an external client).
pub fn nonzero_dims(mut dims: PtyDims) -> PtyDims {
    if dims.cols == 0 {
        dims.cols = 80;
    }
    if dims.rows == 0 {
        dims.rows = 24;
    }
    dims
}

fn pty_size(dims: PtyDims) -> PtySize {
    PtySize {
        rows: dims.rows,
        cols: dims.cols,
        pixel_width: dims.pixel_width,
        pixel_height: dims.pixel_height,
    }
}

impl TerminalBackend for LocalPty {
    fn shell_in_foreground(&self)->bool{
        #[cfg(target_os="macos")]
        {self.running.load(std::sync::atomic::Ordering::Acquire)&&!self.owned_program&&matches!(self.initial_program.as_str(),"zsh"|"bash"|"sh")&&self.pid.is_some_and(|pid|self.master.process_group_leader()==Some(pid as i32)&&process_info(pid as i32).is_some_and(|p|p.name==self.initial_program))}
        #[cfg(not(target_os="macos"))]
        {false}
    }
    fn child_pid(&self) -> Option<u32> { self.pid }

    fn write(&mut self, bytes: &[u8]) -> std::io::Result<()> {
        self.writer.write_all(bytes)?;
        self.writer.flush()
    }

    fn resize(
        &mut self,
        cols: u16,
        rows: u16,
        pixel_width: u16,
        pixel_height: u16,
    ) -> std::io::Result<()> {
        self.master
            .resize(pty_size(PtyDims {
                cols,
                rows,
                pixel_width,
                pixel_height,
            }))
            .map_err(std::io::Error::other)
    }

    fn close(&mut self) {
        if !self.running.swap(false,std::sync::atomic::Ordering::AcqRel){return;}
        #[cfg(unix)]
        if self.owned_program && let Some(pid)=self.pid {
            // portable-pty creates a new session for this child. Never signal a
            // process group outside that owned session (including our own UI).
            let pid=pid as i32;
            unsafe {
                if libc::getsid(pid)==pid {
                    if let Some(foreground)=self.master.process_group_leader() && foreground!=pid && libc::getsid(foreground)==pid{libc::kill(-foreground,libc::SIGKILL);}
                    libc::kill(-pid,libc::SIGKILL);
                }
            }
        }
        #[cfg(windows)] self.job.terminate();
        let _ = self.killer.kill();
    }

    /// The process currently in the foreground of the terminal (the shell
    /// itself when idle, `vim`/`ssh`/... while they run).
    fn foreground_process(&self) -> Option<ProcessInfo> {
        #[cfg(unix)] { let pid = self.master.process_group_leader()?; process_info(pid) }
        #[cfg(windows)] { None }
    }

    fn close_activity(&self) -> shellmate_core::io::CloseActivity {
        #[cfg(target_os = "macos")]
        if let Some(pid) = self.pid {
            return activity::inspect(pid, &self.initial_program);
        }
        shellmate_core::io::CloseActivity::Unknown
    }
}

impl Drop for LocalPty {
    fn drop(&mut self) {
        self.close();
    }
}

#[cfg(target_os = "macos")]
fn process_info(pid: i32) -> Option<ProcessInfo> {

    // The forked PTY child can still report Shellmate's name before exec.
    // Withhold that snapshot so callers use the configured shell/cwd instead.
    let name = startup::process_name(pid)?;
    Some(ProcessInfo { pid, name, cwd: process_cwd(pid) })
}

#[cfg(target_os = "macos")]
pub fn process_cwd(pid: i32) -> Option<PathBuf> {
    use std::ffi::{CStr, OsStr};
    use std::os::unix::ffi::OsStrExt;
    use std::mem::{MaybeUninit, size_of};

    let mut info = MaybeUninit::<libc::proc_vnodepathinfo>::zeroed();
    let size = size_of::<libc::proc_vnodepathinfo>() as i32;
    // SAFETY: `info` is a zeroed proc_vnodepathinfo of exactly `size` bytes.
    let got = unsafe {
        libc::proc_pidinfo(
            pid,
            libc::PROC_PIDVNODEPATHINFO,
            0,
            info.as_mut_ptr().cast(),
            size,
        )
    };
    (got == size).then(|| {
        // SAFETY: proc_pidinfo filled the struct; vip_path is NUL-terminated.
        let info = unsafe { info.assume_init() };
        let path = unsafe { CStr::from_ptr(info.pvi_cdir.vip_path.as_ptr().cast()) };
        PathBuf::from(OsStr::from_bytes(path.to_bytes()))
    }).filter(|path| path.is_absolute())
}

#[cfg(not(target_os="macos"))]
pub fn process_cwd(_pid:i32)->Option<PathBuf>{None}

#[cfg(all(unix, not(target_os = "macos")))]
fn process_info(_pid: i32) -> Option<ProcessInfo> {
    None
}

#[cfg(all(test, unix))]
mod tests {
    #[test]
    fn integrated_local_startup_keeps_the_foreground_shell_and_reports_markers() {
        for shell in ["/bin/zsh","/bin/bash"] {
            let home=tempfile::tempdir().unwrap();
            for file in [".zshrc",".bash_profile"] { std::fs::write(home.path().join(file),"PS1='integration ready ❯ '\n").unwrap(); }
            let mut command=CommandBuilder::new(shell);
            command.env_clear();command.cwd(home.path());
            command.env("HOME",home.path());command.env("ZDOTDIR",home.path());
            command.env("PATH","/usr/bin:/bin");command.env("TERM","xterm-256color");
            let files=LocalPty::integrate(&mut command,true).unwrap().unwrap();
            let (tx,rx)=mpsc::channel();
            let mut pty=LocalPty::spawn_builder(command,PtyDims::default(),move|b|{let _=tx.send(b.to_vec());},|_|{}).unwrap();
            let mut bytes=Vec::new();
            while !bytes.windows(7).any(|s|s==b"\x1b]133;B") { bytes.extend(rx.recv_timeout(Duration::from_secs(3)).unwrap()); }
            #[cfg(target_os="macos")]
            assert!(pty.shell_in_foreground(),"integration preserves original shell identity");
            assert!(!files.path().exists());
            pty.close();
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn startup_never_exposes_parent_name_and_foreground_jobs_still_update() {
        use std::time::Instant;

        let dir = tempfile::tempdir().unwrap();
        for attempt in 0..16 {
            let mut command = CommandBuilder::new("/bin/zsh");
            command.args(["-d", "-f", "-i"]);
            command.cwd(dir.path());
            command.env("ZDOTDIR", dir.path());
            command.env("PS1", "ready> ");
            let mut pty = LocalPty::spawn_builder(command, PtyDims::default(), |_| {}, |_| {}).unwrap();
            let deadline = Instant::now() + Duration::from_secs(3);
            loop {
                let process = pty.foreground_process();
                if let Some(process) = process {
                    assert_eq!(process.name, "zsh", "startup attempt {attempt}: {process:?}");
                    assert_eq!(process.pid as u32, pty.child_pid().unwrap());
                    break;
                }
                assert!(Instant::now() < deadline, "shell never became ready");
                std::thread::sleep(Duration::from_millis(1));
            }
            if attempt == 0 {
                pty.write(b"sleep 1\r").unwrap();
                let deadline = Instant::now() + Duration::from_secs(3);
                while !pty.foreground_process().is_some_and(|p| p.name == "sleep") {
                    assert!(Instant::now() < deadline, "foreground job was hidden");
                    std::thread::sleep(Duration::from_millis(5));
                }
                while !pty.foreground_process().is_some_and(|p| p.name == "zsh") {
                    assert!(Instant::now() < deadline, "shell did not regain the foreground");
                    std::thread::sleep(Duration::from_millis(5));
                }
            }
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn proc_pidinfo_reports_pty_shell_cwd_after_cd() {
        use super::*;
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().canonicalize().unwrap();
        let mut command = CommandBuilder::new("/bin/sh");
        command.args(["-c", "cd -- \"$1\" && printf 'ready\\n' && sleep 2", "sh", target.to_str().unwrap()]);
        let (send, received) = std::sync::mpsc::channel();
        let child = LocalPty::spawn_builder(command, PtyDims::default(), move |_| { let _ = send.send(()); }, |_| {}).unwrap();
        received.recv_timeout(std::time::Duration::from_secs(3)).unwrap();
        assert_eq!(process_cwd(child.child_pid().unwrap() as i32), Some(target));
    }
    use super::*;
    use shellmate_core::{Program, Secret};
    use std::{
        os::unix::fs::PermissionsExt,
        sync::{Arc, Mutex, mpsc},
        time::Duration,
    };
    #[test]
    fn external_client_observes_size_at_exec_and_key_only_in_env() {
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("client");
        std::fs::write(&script,b"#!/bin/sh\nstty size\nprintf 'arg:%s\\n' \"$@\"\n[ -n \"$MOSH_KEY\" ] && printf 'env:MOSH_KEY\\n'\nprintf 'term:%s locale:%s\\n' \"$TERM\" \"$LC_ALL\"\n").unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).unwrap();
        for (cols, rows, expected) in [(100, 30, "30 100"), (132, 40, "40 132"), (0, 0, "24 80")] {
            let program = Program {
                executable: script.clone(),
                args: vec!["2001:db8::1".into(), "60001".into()],
                env: [
                    (
                        "MOSH_KEY".into(),
                        Secret::new("fixture-secret-never-output"),
                    ),
                    ("TERM".into(), Secret::new("xterm-256color")),
                    ("LC_ALL".into(), Secret::new("en_US.UTF-8")),
                ]
                .into(),
                cwd: Some(dir.path().into()),
            };
            let output = Arc::new(Mutex::new(Vec::new()));
            let copy = output.clone();
            let (tx, rx) = mpsc::channel();
            let _pty = LocalPty::spawn_program(
                &program,
                PtyDims {
                    cols,
                    rows,
                    ..Default::default()
                },
                move |b| copy.lock().unwrap().extend_from_slice(b),
                move |code| {
                    let _ = tx.send(code);
                },
            )
            .unwrap();
            assert_eq!(rx.recv_timeout(Duration::from_secs(5)).unwrap(), Some(0));
            let output = String::from_utf8(output.lock().unwrap().clone()).unwrap();
            assert_eq!(output.lines().next().unwrap().trim(), expected);
            assert!(output.contains("env:MOSH_KEY"));
            assert!(output.contains("arg:2001:db8::1"));
            assert!(output.contains("arg:60001"));
            assert!(!output.contains("fixture-secret-never-output"));
        }
    }
}

#[cfg(all(test, unix))]
mod owned_tests{
    use super::*;
    #[test]
    fn owned_program_close_terminates_a_process_group_ignoring_hangup(){
        let dir=tempfile::tempdir().unwrap();let (ready_tx,ready)=std::sync::mpsc::channel();let (exit_tx,exit)=std::sync::mpsc::channel();
        let program=shellmate_core::Program{executable:"/bin/sh".into(),args:vec!["-c".into(),"trap '' HUP; sleep 30 & printf ready; wait".into()],cwd:Some(dir.path().into()),env:Default::default()};
        let mut pty=LocalPty::spawn_owned_program(&program,PtyDims::default(),move|_|{let _=ready_tx.send(());},move|code|{let _=exit_tx.send(code);}).unwrap();
        ready.recv_timeout(std::time::Duration::from_secs(5)).unwrap();let group=pty.child_pid().unwrap() as i32;
        pty.close();exit.recv_timeout(std::time::Duration::from_secs(3)).unwrap();
        let deadline=std::time::Instant::now()+std::time::Duration::from_secs(3);
        while unsafe{libc::kill(-group,0)}==0{assert!(std::time::Instant::now()<deadline,"owned process group remained alive");std::thread::sleep(std::time::Duration::from_millis(10));}
    }
}

#[cfg(all(test,windows))]
mod windows_tests {
    use super::*;
    use std::{sync::{Arc,Mutex,mpsc},time::{Duration,Instant}};
    #[test]
    fn conpty_powershell_reports_directory_and_accepts_agent_commands(){
        let temp=tempfile::tempdir().unwrap();
        let output=Arc::new(Mutex::new(Vec::new()));let copy=output.clone();let (tx,rx)=mpsc::channel();
        let mut pty=LocalPty::spawn(&PtyOptions{cwd:Some(temp.path().into()),..Default::default()},PtyDims::default(),move |b|copy.lock().unwrap().extend_from_slice(b),move |code|{let _=tx.send(code);}).unwrap();
        let until=Instant::now()+Duration::from_secs(20);
        while !output.lock().unwrap().windows(7).any(|b|b==b"]133;B\x07") {
            assert!(Instant::now()<until,"PowerShell prompt integration did not start: {}",String::from_utf8_lossy(&output.lock().unwrap()));
            std::thread::sleep(Duration::from_millis(20));
        }
        let shell=shellmate_core::platform::default_shell();
        pty.write(&crate::agent::command_line_for_shell("Write-Output 'windows-pty-ok'","windowsNonce",Some(&shell))).unwrap();
        let until=Instant::now()+Duration::from_secs(10);
        loop {
            let bytes=output.lock().unwrap().clone();
            if bytes.windows(b"\x1b]6973;windowsNonce;0\x07".len()).any(|b|b==b"\x1b]6973;windowsNonce;0\x07"){break;}
            assert!(Instant::now()<until,"agent marker missing: {}",String::from_utf8_lossy(&bytes));
            std::thread::sleep(Duration::from_millis(20));
        }
        let bytes=output.lock().unwrap().clone();
        let cwd=crate::osc7::Osc7Scanner::new().feed(&bytes).pop().unwrap();
        assert_eq!(std::path::Path::new(&cwd).canonicalize().unwrap(),temp.path().canonicalize().unwrap());
        pty.resize(100,30,0,0).unwrap();pty.close();rx.recv_timeout(Duration::from_secs(5)).unwrap();
    }
}
