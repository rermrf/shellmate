//! Real subprocesses exercise launch races, early requests, crash recovery and literal argv.
#![allow(dead_code, unused_imports)] // Shared module unit tests run in the app harness, not this custom subprocess harness.
#[cfg(not(windows))]
fn main() {}
#[cfg(windows)]
#[path = "../src/startup_windows/broker.rs"]
mod broker;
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
        request::{self, Request},
    };
    use std::{
        fs,
        path::{Path, PathBuf},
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
    fn wait(mut condition: impl FnMut() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(15);
        while !condition() {
            assert!(Instant::now() < deadline, "fixture timed out");
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    fn spawn(mode: &str, scope: &str, dir: &Path) -> Process {
        Process(
            Command::new(std::env::current_exe().unwrap())
                .args([mode, scope])
                .arg(dir)
                .spawn()
                .unwrap(),
        )
    }
    fn completed(process: &mut Process) {
        wait(|| {
            process.0.try_wait().unwrap().is_some_and(|status| {
                assert!(status.success());
                true
            })
        });
    }

    pub fn run() {
        let args: Vec<_> = std::env::args_os().skip(1).collect();
        if let Some(mode) = args.first() {
            // Cargo may pass a unit-test filter when invoked for all targets.
            if !["argv", "server", "client"]
                .iter()
                .any(|known| mode == known)
            {
                return;
            }
            if mode == "argv" {
                let output: PathBuf = args[1].clone().into();
                let parsed = request::parse(args.into_iter().skip(2)).unwrap();
                let Request::Directory(directory) = parsed else {
                    panic!("directory")
                };
                fs::write(output, directory.to_string_lossy().as_bytes()).unwrap();
                return;
            }
            let scope = args[1].to_str().unwrap();
            let dir = PathBuf::from(&args[2]);
            if mode == "client" {
                assert!(matches!(
                    broker::connect(scope, Request::Directory(dir.join("中文 空格 & ' % #")))
                        .unwrap(),
                    Connection::Forwarded
                ));
                return;
            }
            let connection = broker::connect(scope, Request::Reopen).unwrap();
            if let Connection::Primary(instance) = connection {
                fs::write(dir.join(format!("primary-{}", std::process::id())), []).unwrap();
                // Deliberately don't consume requests until instructed: same as a slow UI startup.
                wait(|| dir.join("drain").exists());
                let mut count = 0;
                wait(|| {
                    while let Ok(request) = instance.receiver.try_recv() {
                        count += 1;
                        if let Request::Directory(path) = request {
                            assert_eq!(path, dir.join("中文 空格 & ' % #"));
                        }
                    }
                    fs::write(dir.join("received"), count.to_string()).unwrap();
                    dir.join("stop").exists()
                });
            }
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let scope = format!("fixture.{}", shellmate_core::HostId::generate());
        let mut server = spawn("server", &scope, root);
        wait(|| {
            fs::read_dir(root).unwrap().any(|entry| {
                entry
                    .unwrap()
                    .file_name()
                    .to_string_lossy()
                    .starts_with("primary-")
            })
        });
        let mut clients = (0..4)
            .map(|_| spawn("client", &scope, root))
            .collect::<Vec<_>>();
        for client in &mut clients {
            completed(client);
        }
        fs::write(root.join("drain"), []).unwrap();
        wait(|| fs::read_to_string(root.join("received")).is_ok_and(|s| s == "5"));
        fs::write(root.join("stop"), []).unwrap();
        completed(&mut server);

        let race = root.join("race");
        fs::create_dir(&race).unwrap();
        let mut racers = (0..5)
            .map(|_| spawn("server", &scope, &race))
            .collect::<Vec<_>>();
        wait(|| {
            fs::read_dir(&race).unwrap().any(|entry| {
                entry
                    .unwrap()
                    .file_name()
                    .to_string_lossy()
                    .starts_with("primary-")
            })
        });
        fs::write(race.join("drain"), []).unwrap();
        wait(|| fs::read_to_string(race.join("received")).is_ok_and(|s| s == "5"));
        assert_eq!(
            fs::read_dir(&race)
                .unwrap()
                .filter(|entry| entry
                    .as_ref()
                    .unwrap()
                    .file_name()
                    .to_string_lossy()
                    .starts_with("primary-"))
                .count(),
            1
        );
        fs::write(race.join("stop"), []).unwrap();
        for racer in &mut racers {
            completed(racer);
        }

        let crash = root.join("crash");
        fs::create_dir(&crash).unwrap();
        let mut victim = spawn("server", &scope, &crash);
        wait(|| fs::read_dir(&crash).unwrap().next().is_some());
        victim.0.kill().unwrap();
        victim.0.wait().unwrap();
        let Connection::Primary(recovered) = broker::connect(&scope, Request::Reopen).unwrap()
        else {
            panic!("recover after crash")
        };
        assert_eq!(recovered.receiver.try_recv().unwrap(), Request::Reopen);
        drop(recovered);

        // Exercise Rust's actual Windows argv parser using the Explorer command's quoting shape.
        use std::os::windows::process::CommandExt;
        for path in [r"C:\", r"C:\中文 空格 & ' %", r"\\server\share\folder"] {
            let output = root.join("argv-result");
            let status = Command::new(std::env::current_exe().unwrap())
                .arg("argv")
                .arg(&output)
                .raw_arg(format!("--cwd \"{path}\\.\""))
                .status()
                .unwrap();
            assert!(status.success());
            assert_eq!(
                PathBuf::from(fs::read_to_string(&output).unwrap()),
                std::path::absolute(path).unwrap()
            );
        }
        println!(
            "Windows launch lifecycle passed: early directory requests, concurrent launches, crash recovery and literal Unicode/root/UNC argv"
        );
    }
}
