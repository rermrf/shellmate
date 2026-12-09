//! Use real zsh startup files and ZLE keys, with an isolated HOME. In particular,
//! macOS /etc/zshrc derives HISTFILE from the ZDOTDIR used during startup.
use super::*;
use std::{
    path::Path,
    sync::{Arc, Mutex, mpsc},
    time::{Duration, Instant},
};

const SEED: &str = "SM_HISTORY_BEFORE_RESTART";
const SAVED: &str = "SM_HISTORY_SAVED_ON_CLOSE";
const PROMPT: &[u8] = b"\x1b]133;B\x07";

#[derive(Clone, Copy)]
enum Launch {
    Local { login: bool },
    RemoteBootstrap,
}

struct Session {
    pty: LocalPty,
    output: Arc<Mutex<Vec<u8>>>,
    exited: mpsc::Receiver<Option<u32>>,
}

impl Session {
    fn start(home: &Path, zdotdir: Option<&Path>, launch: Launch) -> Self {
        let mut command = CommandBuilder::new(match launch {
            Launch::Local { .. } => "/bin/zsh",
            Launch::RemoteBootstrap => "/bin/sh",
        });
        command.env_clear();
        command.env("HOME", home);
        command.env("SHELL", "/bin/zsh");
        command.env("PATH", "/usr/bin:/bin");
        command.env("TERM", "xterm-256color");
        command.env("TERM_PROGRAM", "Shellmate");
        command.env("LANG", "en_US.UTF-8");
        command.env("TMPDIR", home);
        command.cwd(home);
        if let Some(dir) = zdotdir {
            command.env("ZDOTDIR", dir);
        }
        let integration = match launch {
            Launch::Local { login } => LocalPty::integrate(&mut command, login).unwrap(),
            Launch::RemoteBootstrap => {
                command.args(["-c", &shellmate_core::shell_integration::remote_command()]);
                None
            }
        };
        let output = Arc::new(Mutex::new(Vec::new()));
        let copy = output.clone();
        let (tx, exited) = mpsc::channel();
        let mut pty = LocalPty::spawn_builder(
            command,
            PtyDims::default(),
            move |bytes| copy.lock().unwrap().extend_from_slice(bytes),
            move |code| {
                let _ = tx.send(code);
            },
        )
        .unwrap();
        pty._integration = integration;
        let session = Self {
            pty,
            output,
            exited,
        };
        session.wait_for(PROMPT);
        session
    }

    fn wait_for(&self, expected: &[u8]) {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let output = self.output.lock().unwrap().clone();
            if output.windows(expected.len()).any(|b| b == expected) {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "missing {:?} in {:?}",
                String::from_utf8_lossy(expected),
                String::from_utf8_lossy(&output)
            );
            thread::sleep(Duration::from_millis(10));
        }
    }

    fn execute(&mut self, keys: &[u8], expected: &str) {
        self.output.lock().unwrap().clear();
        self.pty.write(keys).unwrap();
        // The command-start marker distinguishes output from echoes and ZLE searches.
        self.wait_for(format!("\x1b]133;C\x07{expected}\r\n").as_bytes());
        self.wait_for(PROMPT);
    }

    fn close(mut self) {
        // This is the same SIGHUP path as closing an application terminal tab.
        self.pty.close();
        self.exited.recv_timeout(Duration::from_secs(5)).unwrap();
    }
}

fn configure(dir: &Path, extra: &str) {
    std::fs::create_dir_all(dir).unwrap();
    std::fs::write(dir.join(".zshrc"), format!(
        "printf '%s\\n' \"$HISTFILE\" > \"$HOME/history-before-user-rc\"\nPS1='history-test> '\nbindkey -e\n{extra}\n"
    )).unwrap();
}

fn check_restart(home: &Path, zdotdir: Option<&Path>, history: &Path, launch: Launch) {
    std::fs::write(history, format!("printf '{SEED}\\n'\n")).unwrap();
    let mut first = Session::start(home, zdotdir, launch);
    first.execute(b"\x1b[A\r", SEED);
    first.execute(format!("printf '{SAVED}\\n'\r").as_bytes(), SAVED);
    first.close();
    assert!(
        std::fs::read_to_string(history).unwrap().contains(SAVED),
        "history not saved at {}",
        history.display()
    );
    let mut second = Session::start(home, zdotdir, launch);
    second.execute(b"\x1b[A\r", SAVED);
    second.execute(format!("\x12{SEED}\r").as_bytes(), SEED);
    second.close();
}

#[test]
fn zsh_default_history_survives_local_terminal_restart() {
    for login in [false, true] {
        let home = tempfile::tempdir().unwrap();
        configure(home.path(), "");
        let history = home.path().join(".zsh_history");
        check_restart(home.path(), None, &history, Launch::Local { login });
        assert_eq!(
            std::fs::read_to_string(home.path().join("history-before-user-rc"))
                .unwrap()
                .trim(),
            history.to_str().unwrap()
        );
    }
}

#[test]
fn zsh_history_follows_custom_and_startup_changed_zdotdir() {
    for inherited in [false, true] {
        let home = tempfile::tempdir().unwrap();
        let config = home.path().join("配置 with spaces");
        configure(&config, "");
        if !inherited {
            std::fs::write(
                home.path().join(".zshenv"),
                "export ZDOTDIR=\"$HOME/配置 with spaces\"\n",
            )
            .unwrap();
        }
        let history = config.join(".zsh_history");
        check_restart(
            home.path(),
            inherited.then_some(config.as_path()),
            &history,
            Launch::Local { login: true },
        );
        assert_eq!(
            std::fs::read_to_string(home.path().join("history-before-user-rc"))
                .unwrap()
                .trim(),
            history.to_str().unwrap()
        );
    }
}

#[test]
fn zsh_history_survives_remote_bootstrap_reconnect() {
    let home = tempfile::tempdir().unwrap();
    configure(home.path(), "");
    check_restart(
        home.path(),
        None,
        &home.path().join(".zsh_history"),
        Launch::RemoteBootstrap,
    );
}

#[test]
fn zsh_explicit_history_file_is_preserved() {
    for phase in [".zshrc", ".zlogin"] {
        let home = tempfile::tempdir().unwrap();
        configure(home.path(), "");
        let mut rc = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(home.path().join(phase))
            .unwrap();
        writeln!(rc, "HISTFILE=\"$HOME/custom history\"").unwrap();
        check_restart(
            home.path(),
            None,
            &home.path().join("custom history"),
            Launch::Local { login: true },
        );
        assert!(!home.path().join(".zsh_history").exists());
    }
}

#[test]
fn zsh_disabled_history_is_not_enabled_by_integration() {
    for setting in ["unset HISTFILE", "HISTFILE=''", "SAVEHIST=0"] {
        let home = tempfile::tempdir().unwrap();
        configure(home.path(), setting);
        let history = home.path().join(".zsh_history");
        let original = format!("printf '{SEED}\\n'\n");
        std::fs::write(&history, &original).unwrap();
        let mut session = Session::start(home.path(), None, Launch::Local { login: true });
        session.execute(format!("printf '{SAVED}\\n'\r").as_bytes(), SAVED);
        session.close();
        assert_eq!(
            std::fs::read_to_string(history).unwrap(),
            original,
            "{setting}"
        );
    }
}
