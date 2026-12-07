//! Real Windows processes exercise the production updater with a disposable installer fixture.
#![allow(dead_code, unused_imports)]
#[cfg(windows)]
#[path = "../src/startup_windows/broker.rs"]
mod broker;
#[cfg(windows)]
#[path = "../src/startup_windows/request.rs"]
mod request;
#[cfg(windows)]
#[path = "../src/update/mod.rs"]
mod update;
#[cfg(windows)]
mod startup_windows {
    pub(crate) fn request_maintenance_quit(exe: &std::path::Path) -> Result<(), String> {
        super::broker::request_quit(exe)
    }
}
#[cfg(not(windows))]
fn main() {}
#[cfg(windows)]
fn main() {
    native::run();
}

#[cfg(windows)]
mod native {
    use super::update;
    use sha2::{Digest, Sha256};
    use std::{
        fs,
        os::windows::ffi::OsStrExt,
        path::{Path, PathBuf},
        process::{Child, Command},
        ptr,
        time::{Duration, Instant},
    };
    use windows_sys::{
        Win32::{Foundation::ERROR_SUCCESS, System::Registry::*},
        core::w,
    };
    const KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\{5D858A18-E720-40F0-AD8F-75EB14640ED9}_is1";
    struct Process(Child);
    impl Drop for Process {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
    struct Registration;
    impl Drop for Registration {
        fn drop(&mut self) {
            unsafe {
                RegDeleteTreeW(HKEY_CURRENT_USER, wide(KEY).as_ptr());
            }
        }
    }
    fn wide(text: impl AsRef<std::ffi::OsStr>) -> Vec<u16> {
        text.as_ref().encode_wide().chain(Some(0)).collect()
    }
    fn register(dir: &Path) -> Registration {
        let mut key = ptr::null_mut();
        let mut disposition = 0;
        unsafe {
            assert_eq!(
                RegCreateKeyExW(
                    HKEY_CURRENT_USER,
                    wide(KEY).as_ptr(),
                    0,
                    ptr::null(),
                    0,
                    KEY_WRITE | KEY_WOW64_64KEY,
                    ptr::null(),
                    &mut key,
                    &mut disposition
                ),
                ERROR_SUCCESS
            );
            assert_eq!(
                disposition, REG_CREATED_NEW_KEY,
                "test requires a disposable user profile"
            );
            let value = wide(dir);
            assert_eq!(
                RegSetValueExW(
                    key,
                    w!("InstallLocation"),
                    0,
                    REG_SZ,
                    value.as_ptr().cast(),
                    (value.len() * 2) as u32
                ),
                ERROR_SUCCESS
            );
            RegCloseKey(key);
        }
        Registration
    }
    fn wait(mut condition: impl FnMut() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(40);
        while !condition() {
            assert!(Instant::now() < deadline, "update fixture timed out");
            std::thread::sleep(Duration::from_millis(25));
        }
    }
    fn package(root: &Path) -> PathBuf {
        root.join("package/Shellmate-99.0.0-windows-x64-setup.exe")
    }
    fn parent(root: &Path, mode: &str) {
        let file = package(root);
        let data = fs::read(&file).unwrap();
        let (exe, mode_name) = update::install::target().unwrap();
        assert_eq!(mode_name, "installed");
        let staged = update::install::stage_download(
            &file,
            exe,
            semver::Version::new(99, 0, 0),
            mode_name,
            Sha256::digest(&data).into(),
            data.len() as u64,
        )
        .unwrap();
        if mode == "tampered" {
            fs::write(&file, b"tampered installer").unwrap();
            assert!(staged.handoff().is_err(), "tampered installer accepted");
            fs::write(root.join("cancelled"), []).unwrap();
            return;
        }
        if mode == "duplicate" {
            assert!(
                staged.handoff().is_err(),
                "duplicate from another profile accepted"
            );
            return;
        }
        let handoff = staged.handoff().unwrap();
        let status = Command::new(std::env::current_exe().unwrap())
            .arg("duplicate")
            .arg(root)
            .env("SHELLMATE_CACHE_DIR", root.join("second-profile-cache"))
            .status()
            .unwrap();
        assert!(status.success(), "cross-profile updater lock failed");
        assert!(staged.handoff().is_err(), "duplicate updater accepted");
        if mode == "unconfirmed" {
            fs::write(root.join("cancelled"), []).unwrap();
            // Simulate the original process exiting without running Handoff::drop or committing.
            std::process::exit(0);
        }
        if mode == "cancel" {
            drop(handoff);
            fs::write(root.join("cancelled"), []).unwrap();
            return;
        }
        handoff.commit().unwrap();
        fs::write(root.join("parent-ready"), []).unwrap();
        wait(|| root.join("exit-parent").exists());
    }
    fn installer(args: &[std::ffi::OsString]) {
        let arg = |prefix: &str| {
            args.iter()
                .find_map(|v| v.to_str()?.strip_prefix(prefix).map(PathBuf::from))
                .unwrap()
        };
        let target = arg("/DIR=");
        let log = arg("/LOG=");
        let root = target.parent().unwrap();
        assert!(!root.join("parent-ready").exists() || root.join("exit-parent").exists());
        let binary = target.join("Shellmate.exe");
        // The fixture really replaces the old image: an open parent would make this fail.
        let bytes = fs::read(&binary).unwrap();
        fs::remove_file(&binary).unwrap();
        fs::write(&binary, bytes).unwrap();
        fs::write(&log, "fixture installation log").unwrap();
        fs::write(
            root.join("installer-argv.json"),
            serde_json::to_vec(&args.iter().map(|s| s.to_str().unwrap()).collect::<Vec<_>>())
                .unwrap(),
        )
        .unwrap();
        if root.join("fail").exists() {
            std::process::exit(4);
        }
    }
    pub fn run() {
        if let Some(result) = update::install::handle_cli() {
            if let Err(error) = result {
                eprintln!("{error:#}");
                std::process::exit(1);
            }
            return;
        }
        let args: Vec<_> = std::env::args_os().skip(1).collect();
        if args.first().is_some_and(|s| s == "/VERYSILENT") {
            installer(&args);
            return;
        }
        if args.first().is_some_and(|s| {
            matches!(
                s.to_str(),
                Some("parent" | "cancel" | "tampered" | "duplicate" | "unconfirmed")
            )
        }) {
            parent(Path::new(&args[1]), args[0].to_str().unwrap());
            return;
        }
        let exe = std::env::current_exe().unwrap();
        if exe.file_name().is_some_and(|s| s == "Shellmate.exe") {
            let root = exe.parent().unwrap().parent().unwrap();
            fs::write(
                root.join("reopened.partial"),
                update::install::take_failure().unwrap_or_default(),
            )
            .unwrap();
            fs::rename(root.join("reopened.partial"), root.join("reopened")).unwrap();
            return;
        }
        if !args.is_empty() {
            return;
        }
        assert_eq!(
            std::env::var("GITHUB_ACTIONS").as_deref(),
            Ok("true"),
            "use a disposable Windows CI runner"
        );
        let temp = tempfile::tempdir().unwrap();
        for mode in ["tampered", "cancel", "unconfirmed", "success", "failure"] {
            let root = temp.path().join(format!("中文 空格 {mode}"));
            let app = root.join("app");
            fs::create_dir_all(&app).unwrap();
            fs::create_dir_all(root.join("package")).unwrap();
            let installed = app.join("Shellmate.exe");
            fs::copy(&exe, &installed).unwrap();
            fs::copy(&exe, package(&root)).unwrap();
            fs::write(app.join("unins000.exe"), []).unwrap();
            let _registration = register(&app);
            let mut hash = Sha256::new();
            for unit in installed.canonicalize().unwrap().as_os_str().encode_wide() {
                hash.update(unit.to_le_bytes());
            }
            let cache = update::download::directory()
                .unwrap()
                .join("windows-update")
                .join(hex::encode(hash.finalize()));
            if mode == "failure" {
                fs::write(root.join("fail"), []).unwrap();
            }
            let mut child = Process(
                Command::new(&installed)
                    .arg(if matches!(mode, "cancel" | "tampered" | "unconfirmed") {
                        mode
                    } else {
                        "parent"
                    })
                    .arg(&root)
                    .spawn()
                    .unwrap(),
            );
            if matches!(mode, "cancel" | "tampered" | "unconfirmed") {
                wait(|| child.0.try_wait().unwrap().is_some());
                assert!(root.join("cancelled").exists());
                if mode == "unconfirmed" {
                    wait(|| {
                        fs::read_dir(&cache).unwrap().flatten().any(|entry| {
                            fs::read_to_string(entry.path().join("error.txt"))
                                .is_ok_and(|error| error.contains("更新未确认"))
                        })
                    });
                }
                assert!(!root.join("installer-argv.json").exists());
                assert!(!root.join("reopened").exists());
            } else {
                wait(|| root.join("parent-ready").exists());
                assert!(
                    !root.join("installer-argv.json").exists(),
                    "installed before parent exit"
                );
                fs::write(root.join("exit-parent"), []).unwrap();
                wait(|| child.0.try_wait().unwrap().is_some());
                wait(|| root.join("reopened").exists());
                let error = fs::read_to_string(root.join("reopened")).unwrap();
                if mode == "success" {
                    assert!(error.is_empty(), "{error}");
                } else {
                    assert!(error.contains("退出码 4"), "{error}");
                }
                let args: Vec<String> =
                    serde_json::from_slice(&fs::read(root.join("installer-argv.json")).unwrap())
                        .unwrap();
                assert!(args.contains(&format!("/DIR={}", app.display())));
                assert!(args.contains(&"/NORESTART".into()));
                assert!(installed.is_file());
            }
            // Helpers may be finishing their final instructions when the reopened marker appears.
            wait(|| fs::remove_dir_all(&cache).is_ok() || !cache.exists());
        }
        println!(
            "Windows update lifecycle passed: acknowledgement, cancellation, uncommitted parent exit, tampering rejection, cross-profile duplicate exclusion, parent exit, Unicode argv, installer failure and relaunch"
        );
    }
}
