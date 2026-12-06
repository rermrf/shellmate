//! Installer hand-off. The session-local gate is held only during file maintenance.
//! A normal launch holds it until its broker is published, so setup cannot miss a starting app.
use std::{io, ptr::null};
use windows_sys::{
    Win32::{
        Foundation::{CloseHandle, HANDLE, WAIT_ABANDONED, WAIT_OBJECT_0},
        System::Threading::{CreateMutexW, ReleaseMutex, WaitForSingleObject},
    },
    core::w,
};

// Shared with windows/installer.iss. Serializes installation and new launches in this logon
// session, across profiles. It neither closes nor modifies other portable installations.
const GATE: *const u16 = w!("Local\\Shellmate.Maintenance.v1");
pub(super) struct LaunchGuard(HANDLE);
impl LaunchGuard {
    pub(super) fn acquire() -> Result<Self, String> {
        // SAFETY: the gate is acquired and released on the constructing thread.
        let handle = unsafe { CreateMutexW(null(), 0, GATE) };
        if handle.is_null() {
            return Err(format!("无法检查安装状态：{}", io::Error::last_os_error()));
        }
        match unsafe { WaitForSingleObject(handle, 5000) } {
            WAIT_OBJECT_0 | WAIT_ABANDONED => Ok(Self(handle)),
            _ => {
                unsafe {
                    CloseHandle(handle);
                }
                Err("Shellmate 正在安装或卸载，请完成或取消后再启动。".into())
            }
        }
    }
}
impl Drop for LaunchGuard {
    fn drop(&mut self) {
        unsafe {
            ReleaseMutex(self.0);
            CloseHandle(self.0);
        }
    }
}

/// Private installer operation: no database, terminal, GPUI, or new broker is created.
/// Returning only acknowledges delivery. Setup still checks that all executable handles close.
pub(crate) fn handle_cli() -> Option<Result<(), String>> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    if args
        .first()
        .is_none_or(|arg| arg != "--quit-for-maintenance")
    {
        return None;
    }
    Some(if args.len() != 1 {
        Err("无效的安装维护参数".into())
    } else {
        std::env::current_exe()
            .map_err(|e| e.to_string())
            .and_then(|exe| super::broker::request_quit(&exe))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn maintenance_gate_blocks_other_threads_and_releases_after_cancellation() {
        let guard = LaunchGuard::acquire().unwrap();
        std::thread::spawn(|| assert!(LaunchGuard::acquire().is_err()))
            .join()
            .unwrap();
        drop(guard);
        std::thread::spawn(|| assert!(LaunchGuard::acquire().is_ok()))
            .join()
            .unwrap();
    }
}
