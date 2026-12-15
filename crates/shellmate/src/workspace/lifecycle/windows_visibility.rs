//! Preserve native window placement when restoring from the notification area.
use gpui::Window;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use windows_sys::Win32::{
    Foundation::HWND,
    UI::WindowsAndMessaging::{IsIconic, SW_HIDE, SW_RESTORE, SW_SHOW, ShowWindowAsync},
};

pub(in crate::workspace) fn hwnd(window: &Window) -> Option<HWND> {
    match HasWindowHandle::window_handle(window).ok()?.as_raw() {
        RawWindowHandle::Win32(handle) => Some(handle.hwnd.get() as HWND),
        _ => None,
    }
}

pub(super) fn hide(window: &Window) -> bool {
    // Post the operation: synchronous ShowWindow can reenter GPUI while the workspace is borrowed.
    hwnd(window).is_some_and(|hwnd| unsafe { ShowWindowAsync(hwnd, SW_HIDE) != 0 })
}

pub(super) fn show(window: &Window) {
    if let Some(hwnd) = hwnd(window) {
        // SW_SHOW preserves a maximized placement; only a minimized window needs SW_RESTORE.
        // SAFETY: this is the current live GPUI HWND, and the call posts to its owner thread.
        unsafe {
            ShowWindowAsync(
                hwnd,
                if IsIconic(hwnd) != 0 {
                    SW_RESTORE
                } else {
                    SW_SHOW
                },
            );
        }
    }
}
