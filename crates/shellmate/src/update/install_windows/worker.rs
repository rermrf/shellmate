//! Two-phase hand-off: child validates and acknowledges, then waits for commit AND parent exit.
use super::{Staged, registration};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File},
    os::windows::{
        ffi::{OsStrExt, OsStringExt},
        process::CommandExt,
    },
    path::{Path, PathBuf},
    process::{Child, Command},
    ptr,
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::{CloseHandle, HANDLE, WAIT_ABANDONED, WAIT_OBJECT_0, WAIT_TIMEOUT},
    System::Threading::{
        CREATE_NO_WINDOW, CreateMutexW, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
        PROCESS_SYNCHRONIZE, QueryFullProcessImageNameW, ReleaseMutex, WaitForSingleObject,
    },
    UI::WindowsAndMessaging::{IDCANCEL, MB_ICONWARNING, MB_RETRYCANCEL, MessageBoxW},
};

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Plan {
    staged: Staged,
    parent: u32,
}

pub(crate) struct Handoff {
    child: Option<Child>,
    dir: PathBuf,
}
impl Handoff {
    pub(crate) fn commit(mut self) -> Result<()> {
        fs::write(self.dir.join("commit"), b"confirmed").context("无法交接更新，请重试")?;
        self.child.take();
        Ok(())
    }
}
impl Drop for Handoff {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
            let _ = fs::remove_dir_all(&self.dir);
        }
    }
}

fn identity(exe: &Path) -> Result<String> {
    let mut hash = Sha256::new();
    for unit in exe.canonicalize()?.as_os_str().encode_wide() {
        hash.update(unit.to_le_bytes());
    }
    Ok(hex::encode(hash.finalize()))
}

fn root(exe: &Path) -> Result<PathBuf> {
    Ok(std::path::absolute(super::super::download::directory()?)?
        .join("windows-update")
        .join(identity(exe)?))
}

// Shared by all profiles, even when they override their cache/data directories.
// Held and released on the helper's main thread; an abnormal exit releases it too.
struct UpdateGuard(HANDLE);
impl UpdateGuard {
    fn acquire(exe: &Path) -> Result<Self> {
        let name: Vec<u16> = format!("Local\\Shellmate.Update.{}", identity(exe)?)
            .encode_utf16()
            .chain(Some(0))
            .collect();
        let handle = unsafe { CreateMutexW(ptr::null(), 0, name.as_ptr()) };
        ensure!(!handle.is_null(), "无法创建更新互斥量");
        match unsafe { WaitForSingleObject(handle, 0) } {
            WAIT_OBJECT_0 | WAIT_ABANDONED => Ok(Self(handle)),
            _ => {
                unsafe {
                    CloseHandle(handle);
                }
                bail!("另一个更新正在进行");
            }
        }
    }
}
impl Drop for UpdateGuard {
    fn drop(&mut self) {
        unsafe {
            ReleaseMutex(self.0);
            CloseHandle(self.0);
        }
    }
}

pub(super) fn start(staged: &Staged) -> Result<Handoff> {
    let _package = staged.verify()?;
    let root = root(&staged.bundle)?;
    fs::create_dir_all(&root)?;
    let dir = tempfile::Builder::new()
        .prefix("attempt-")
        .tempdir_in(&root)?
        .keep();
    let prepared = (|| {
        fs::copy(std::env::current_exe()?, dir.join("ShellmateUpdate.exe"))
            .context("无法创建独立更新进程")?;
        let plan = Plan {
            staged: staged.clone(),
            parent: std::process::id(),
        };
        fs::write(dir.join("plan.json"), serde_json::to_vec(&plan)?)?;
        Command::new(dir.join("ShellmateUpdate.exe"))
            .arg("--apply-update")
            .arg(&dir)
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .context("无法启动更新进程")
    })();
    let child = match prepared {
        Ok(child) => child,
        Err(e) => {
            let _ = fs::remove_dir_all(&dir);
            return Err(e);
        }
    };
    let mut handoff = Handoff {
        child: Some(child),
        dir,
    };
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        if handoff.dir.join("ready").is_file() {
            return Ok(handoff);
        }
        if let Some(status) = handoff.child.as_mut().unwrap().try_wait()? {
            let detail = fs::read_to_string(handoff.dir.join("error.txt"))
                .unwrap_or_else(|_| format!("退出码 {status}"));
            bail!("无法准备更新：{detail}");
        }
        ensure!(Instant::now() < deadline, "更新进程未就绪，请重试");
        std::thread::sleep(Duration::from_millis(50));
    }
}

struct Process(HANDLE);
impl Drop for Process {
    fn drop(&mut self) {
        unsafe {
            CloseHandle(self.0);
        }
    }
}
impl Process {
    fn parent(pid: u32, expected: &Path) -> Result<Self> {
        let handle = unsafe {
            OpenProcess(
                PROCESS_SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION,
                0,
                pid,
            )
        };
        ensure!(!handle.is_null(), "原进程已退出，更新请求失效");
        let process = Self(handle);
        let mut path = vec![0u16; 32768];
        let mut size = path.len() as u32;
        ensure!(
            unsafe { QueryFullProcessImageNameW(handle, 0, path.as_mut_ptr(), &mut size) } != 0,
            "无法核对原进程"
        );
        let actual = PathBuf::from(std::ffi::OsString::from_wide(&path[..size as usize]));
        ensure!(
            same_file::is_same_file(actual, expected)?,
            "更新请求与原进程不符"
        );
        Ok(process)
    }
    fn exited(&self) -> Result<bool> {
        match unsafe { WaitForSingleObject(self.0, 0) } {
            WAIT_OBJECT_0 => Ok(true),
            WAIT_TIMEOUT => Ok(false),
            _ => bail!("无法等待原进程退出"),
        }
    }
}

fn wait_for_commit(parent: &Process, dir: &Path) -> Result<()> {
    let deadline = Instant::now() + Duration::from_secs(90);
    loop {
        if parent.exited()? {
            ensure!(dir.join("commit").is_file(), "更新未确认，已取消");
            return Ok(());
        }
        ensure!(Instant::now() < deadline, "Shellmate 尚未退出，更新已取消");
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn free(exe: &Path) -> bool {
    use std::os::windows::fs::OpenOptionsExt;
    File::options()
        .read(true)
        .write(true)
        .share_mode(0)
        .open(exe)
        .is_ok()
}

fn stop_other_profiles(exe: &Path) -> Result<()> {
    let _ = crate::startup_windows::request_maintenance_quit(exe);
    let deadline = Instant::now() + Duration::from_secs(2);
    while !free(exe) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(50));
    }
    while !free(exe) {
        let text =
            "其他 Shellmate 窗口仍在运行。请在应用中确认退出后点击“重试”，或点击“取消”稍后更新。";
        let text: Vec<u16> = text.encode_utf16().chain(Some(0)).collect();
        let title: Vec<u16> = "Shellmate 更新".encode_utf16().chain(Some(0)).collect();
        if unsafe {
            MessageBoxW(
                ptr::null_mut(),
                text.as_ptr(),
                title.as_ptr(),
                MB_ICONWARNING | MB_RETRYCANCEL,
            )
        } == IDCANCEL
        {
            bail!("已取消更新，其他会话仍在运行。稍后可重新检查更新。");
        }
    }
    Ok(())
}

fn install(plan: &Plan, dir: &Path) -> Result<()> {
    ensure!(
        registration::matches(&plan.staged.bundle)?,
        "安装位置已变化，更新已取消"
    );
    stop_other_profiles(&plan.staged.bundle)?;
    // Revalidate after all confirmations; keep the file read-locked until setup exits.
    let _package = plan.staged.verify()?;
    let status = Command::new(&plan.staged.package)
        .args([
            "/VERYSILENT",
            "/SUPPRESSMSGBOXES",
            "/NORESTART",
            "/SP-",
            "/RESTARTEXITCODE=3010",
        ])
        .arg(format!(
            "/DIR={}",
            plan.staged
                .bundle
                .parent()
                .context("安装目录无效")?
                .display()
        ))
        .arg(format!("/LOG={}", dir.join("installer.log").display()))
        .creation_flags(CREATE_NO_WINDOW)
        .status()
        .context("无法运行安装包")?;
    ensure!(
        status.success(),
        "安装未完成（退出码 {}）。原安装位置和下载文件已保留。",
        status.code().unwrap_or(-1)
    );
    ensure!(plan.staged.bundle.is_file(), "安装结束后未找到 Shellmate");
    Ok(())
}

fn run(dir: &Path) -> Result<()> {
    let metadata = fs::metadata(dir.join("plan.json"))?;
    ensure!(metadata.len() <= 128 * 1024, "更新请求过大");
    let plan: Plan = serde_json::from_slice(&fs::read(dir.join("plan.json"))?)?;
    ensure!(!plan.staged.portable, "便携版不能执行安装升级");
    let root = root(&plan.staged.bundle)?;
    ensure!(
        same_file::is_same_file(dir.parent().context("更新目录无效")?, &root)?
            && same_file::is_same_file(
                std::env::current_exe()?
                    .parent()
                    .context("更新程序目录无效")?,
                dir
            )?,
        "更新进程位置无效"
    );
    let _guard = UpdateGuard::acquire(&plan.staged.bundle)?;
    let parent = Process::parent(plan.parent, &plan.staged.bundle)?;
    let _package = plan.staged.verify()?;
    fs::write(dir.join("ready"), b"ready")?;
    wait_for_commit(&parent, dir)?;
    // At this point confirmation has committed and the exact parent handle is signaled.
    let result = install(&plan, dir);
    if let Err(error) = &result {
        let message = format!(
            "更新未完成：{error:#}\n安装日志：{}",
            dir.join("installer.log").display()
        );
        fs::write(root.join("failure.txt"), &message)?;
    } else {
        let _ = fs::remove_file(root.join("failure.txt"));
    }
    drop(_package);
    // The next startup removes completed helper copies, retaining package and install logs.
    fs::write(dir.join("finished"), b"finished")?;
    // Failed/cancelled upgrades reopen the installed copy so the user can continue or retry.
    Command::new(&plan.staged.bundle)
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .context("无法重新打开 Shellmate，请从开始菜单启动")?;
    // Failure is displayed in the shared update dialog on the next launch.
    Ok(())
}

pub(crate) fn take_failure() -> Option<String> {
    let root = root(&std::env::current_exe().ok()?).ok()?;
    let file = root.join("failure.txt");
    let failure = fs::metadata(&file)
        .ok()
        .filter(|m| m.len() <= 128 * 1024)
        .and_then(|_| fs::read_to_string(&file).ok());
    if failure.is_some() {
        let _ = fs::remove_file(file);
    }
    // Best effort: an updater which has not exited yet retains its own file lock.
    if let Ok(entries) = fs::read_dir(&root) {
        for entry in entries.flatten() {
            let dir = entry.path();
            if entry.file_name().to_string_lossy().starts_with("attempt-")
                && dir.join("finished").is_file()
            {
                let _ = fs::remove_file(dir.join("ShellmateUpdate.exe"));
                let _ = fs::remove_file(dir.join("plan.json"));
            }
        }
    }
    failure
}

pub(crate) fn handle_cli() -> Option<Result<()>> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    if args.first().is_none_or(|arg| arg != "--apply-update") {
        return None;
    }
    Some((|| {
        ensure!(args.len() == 2, "更新参数无效");
        let dir = PathBuf::from(&args[1]);
        let result = run(&dir);
        if let Err(e) = &result {
            let _ = fs::write(dir.join("error.txt"), format!("{e:#}"));
            let _ = fs::write(dir.join("finished"), b"finished");
            if dir.join("commit").is_file() {
                let message: Vec<u16> = format!("更新未完成：{e:#}\n请重新打开 Shellmate 后重试。")
                    .encode_utf16()
                    .chain(Some(0))
                    .collect();
                let title: Vec<u16> = "Shellmate 更新".encode_utf16().chain(Some(0)).collect();
                unsafe {
                    MessageBoxW(
                        ptr::null_mut(),
                        message.as_ptr(),
                        title.as_ptr(),
                        MB_ICONWARNING,
                    );
                }
            }
        }
        result
    })())
}
