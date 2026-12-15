//! Keep the grabbed point under the pointer when dragging a single terminal or
//! positioning a newly detached tab. GPUI coordinates are for the client area.
use super::*;
use windows_sys::Win32::{
    Foundation::{POINT, RECT},
    Graphics::Gdi::ClientToScreen,
    UI::WindowsAndMessaging::{
        GetCursorPos, GetWindowRect, IsIconic, IsZoomed, SWP_NOACTIVATE, SWP_NOSIZE, SWP_NOZORDER,
        SetWindowPos,
    },
};

pub(super) fn pointer(window: &Window) -> Option<Point<Pixels>> {
    let mut position = POINT::default();
    // SAFETY: the OS writes a single initialized screen coordinate.
    if unsafe { GetCursorPos(&mut position) } == 0 {
        return None;
    }
    let scale = window.scale_factor();
    Some(point(
        px(position.x as f32 / scale),
        px(position.y as f32 / scale),
    ))
}

pub(super) fn move_client(window: &Window, origin: Point<Pixels>, cx: &App) {
    if window.is_maximized() || window.is_fullscreen() {
        return;
    }
    let Some(hwnd) = lifecycle::hwnd(window) else {
        return;
    };
    let Some(entry) = Hub::entry(window.window_handle(), cx) else {
        return;
    };
    let scale = window.scale_factor();
    let x = (f32::from(origin.x) * scale).round() as i32;
    let y = (f32::from(origin.y) * scale).round() as i32;
    // WM_MOVE can run synchronously. Release GPUI's current window borrow
    // first and skip queued work if the source was closed by a merge.
    cx.foreground_executor()
        .spawn(async move {
            if entry.workspace.upgrade().is_none() {
                return;
            }
            let mut rect = RECT::default();
            let mut client = POINT::default();
            // SAFETY: the handle came from this workspace on the UI thread. These
            // calls use stack output buffers and leave size, activation and Z order intact.
            unsafe {
                if IsIconic(hwnd) != 0
                    || IsZoomed(hwnd) != 0
                    || GetWindowRect(hwnd, &mut rect) == 0
                    || ClientToScreen(hwnd, &mut client) == 0
                    || (x == client.x && y == client.y)
                {
                    return;
                }
                SetWindowPos(
                    hwnd,
                    std::ptr::null_mut(),
                    x + rect.left - client.x,
                    y + rect.top - client.y,
                    0,
                    0,
                    SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                );
            }
        })
        .detach();
}
