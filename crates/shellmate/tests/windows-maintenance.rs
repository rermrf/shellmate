//! Real executable paths and subprocesses exercise installer hand-off without a GPU/UI.
#![allow(dead_code, unused_imports)]
#[cfg(not(windows))]
fn main() {}
#[cfg(windows)]
#[path = "../src/startup_windows/broker.rs"]
mod broker;
#[cfg(windows)]
#[path = "../src/startup_windows/maintenance.rs"]
mod maintenance;
#[cfg(windows)]
#[path = "../src/startup_windows/request.rs"]
mod request;
#[cfg(windows)]
fn main() {
    native::run();
}

#[cfg(windows)]
mod native {
    use super::{
        broker::{self, Connection},
        maintenance,
        request::Request,
    };
    use std::{
        fs,
        path::Path,
        process::{Child, Command},
        time::{Duration, Instant},
    };
    struct Process(Child);
    impl Drop for Process {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
    fn wait(mut predicate: impl FnMut() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(15);
        while !predicate() {
            assert!(Instant::now() < deadline, "maintenance fixture timed out");
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    fn spawn(exe: &Path, mode: &str, dir: &Path) -> Process {
        fs::create_dir_all(dir).unwrap();
        Process(Command::new(exe).arg(mode).arg(dir).spawn().unwrap())
    }
    fn quit(exe: &Path) {
        assert!(
            Command::new(exe)
                .arg("--quit-for-maintenance")
                .status()
                .unwrap()
                .success()
        );
    }
    pub fn run() {
        if let Some(result) = maintenance::handle_cli() {
            assert!(result.is_ok(), "{result:?}");
            return;
        }
        let args: Vec<_> = std::env::args_os().skip(1).collect();
        if let Some(mode) = args.first() {
            if !["serve", "gate", "probe"].iter().any(|known| mode == known) {
                return;
            }
            let guard = match maintenance::LaunchGuard::acquire() {
                Ok(guard) => guard,
                Err(_) => std::process::exit(9),
            };
            if mode == "probe" {
                return;
            }
            let dir = Path::new(&args[1]);
            if mode == "gate" {
                fs::write(dir.join("ready"), []).unwrap();
                wait(|| dir.join("stop").exists());
                return;
            }
            let scope = format!("maintenance-test.{}", shellmate_core::HostId::generate());
            let Connection::Primary(instance) = broker::connect(&scope, Request::Reopen).unwrap()
            else {
                panic!("primary")
            };
            drop(guard);
            fs::write(dir.join("ready"), []).unwrap();
            wait(|| {
                while let Ok(request) = instance.receiver.try_recv() {
                    if request == Request::Quit {
                        fs::write(dir.join("requested"), []).unwrap();
                        if dir.join("allow-quit").exists() {
                            return true;
                        }
                    }
                }
                dir.join("stop").exists()
            });
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let installed = root.join("installed 中文/Shellmate.exe");
        let portable = root.join("portable/Shellmate.exe");
        for exe in [&installed, &portable] {
            fs::create_dir_all(exe.parent().unwrap()).unwrap();
            fs::copy(std::env::current_exe().unwrap(), exe).unwrap();
        }
        let first_dir = root.join("first-profile");
        let second_dir = root.join("second-profile");
        let foreign_dir = root.join("portable-profile");
        let mut first = spawn(&installed, "serve", &first_dir);
        let mut second = spawn(&installed, "serve", &second_dir);
        let mut foreign = spawn(&portable, "serve", &foreign_dir);
        wait(|| {
            [&first_dir, &second_dir, &foreign_dir]
                .iter()
                .all(|p| p.join("ready").exists())
        });
        quit(&installed);
        wait(|| first_dir.join("requested").exists() && second_dir.join("requested").exists());
        assert!(!foreign_dir.join("requested").exists());
        // Declining quit leaves both profiles running. A subsequent explicit request still works.
        assert!(first.0.try_wait().unwrap().is_none());
        assert!(second.0.try_wait().unwrap().is_none());
        for dir in [&first_dir, &second_dir] {
            fs::write(dir.join("allow-quit"), []).unwrap();
        }
        quit(&installed);
        wait(|| first.0.try_wait().unwrap().is_some() && second.0.try_wait().unwrap().is_some());
        assert!(foreign.0.try_wait().unwrap().is_none());
        // Gate does not kill an existing portable copy, but prevents a launch during file replacement.
        let gate_dir = root.join("gate");
        let mut gate = spawn(&installed, "gate", &gate_dir);
        wait(|| gate_dir.join("ready").exists());
        assert_eq!(
            Command::new(&installed)
                .arg("probe")
                .status()
                .unwrap()
                .code(),
            Some(9)
        );
        assert!(foreign.0.try_wait().unwrap().is_none());
        gate.0.kill().unwrap();
        gate.0.wait().unwrap();
        // A crashed/cancelled installer cannot leave a persistent startup block.
        assert!(
            Command::new(&installed)
                .arg("probe")
                .status()
                .unwrap()
                .success()
        );
        fs::write(foreign_dir.join("stop"), []).unwrap();
        wait(|| foreign.0.try_wait().unwrap().is_some());
        println!(
            "maintenance lifecycle: profile quit, cancellation, portable isolation, startup gate and crash recovery passed"
        );
    }
}
