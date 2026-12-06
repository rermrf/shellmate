//! A UI-thread notification icon. The hidden top-level window survives workspace changes and
//! receives Explorer's TaskbarCreated broadcast; a message-only window would miss that broadcast.
use super::{
    MenuRequest, Message,
    model::{Action, Icon, Row},
};
use async_channel::Sender;
use std::{
    cell::Cell,
    mem::size_of,
    ptr::{null, null_mut},
};
use windows_sys::{
    Win32::{
        Foundation::{
            ERROR_CLASS_ALREADY_EXISTS, GetLastError, HWND, LPARAM, LRESULT, POINT, WPARAM,
        },
        System::LibraryLoader::GetModuleHandleW,
        UI::{Shell::*, WindowsAndMessaging::*},
    },
    core::w,
};

const CALLBACK: u32 = WM_APP + 1;
const ICON_ID: u32 = 1;
const RETRY: usize = 1;
// NIN_KEYSELECT is NIN_SELECT | NINF_KEY (not exported by windows-sys).
const KEY_SELECT: u32 = NIN_SELECT | 1;
type Notify = unsafe extern "system" fn(u32, *const NOTIFYICONDATAW) -> i32;

struct State {
    sender: Sender<Message>,
    hwnd: Cell<HWND>,
    icon: HICON, // LR_SHARED: owned by Windows, not DestroyIcon.
    status: Cell<Icon>,
    registered: Cell<bool>,
    reported_failure: Cell<bool>,
    taskbar_created: u32,
    position: Cell<POINT>,
    notify: Notify,
}

impl State {
    fn data(&self) -> NOTIFYICONDATAW {
        let mut data = NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: self.hwnd.get(),
            uID: ICON_ID,
            uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP | NIF_SHOWTIP,
            uCallbackMessage: CALLBACK,
            hIcon: self.icon,
            ..Default::default()
        };
        for (slot, unit) in data
            .szTip
            .iter_mut()
            .take(127)
            .zip(self.status.get().tooltip().encode_utf16())
        {
            *slot = unit;
        }
        data
    }

    fn sync(&self) {
        let mut data = self.data();
        // SAFETY: data and HWND belong to this UI thread; Shell copies the payload synchronously.
        unsafe {
            if self.registered.get() {
                if (self.notify)(NIM_MODIFY, &data) != 0 {
                    return;
                }
                (self.notify)(NIM_DELETE, &data);
            }
            self.registered.set(false);
            if (self.notify)(NIM_ADD, &data) != 0 {
                data.Anonymous.uVersion = NOTIFYICON_VERSION_4;
                if (self.notify)(NIM_SETVERSION, &data) != 0 {
                    self.registered.set(true);
                    self.reported_failure.set(false);
                    // Explorer can disappear without a TaskbarCreated broadcast until it restarts.
                    SetTimer(self.hwnd.get(), RETRY, 15000, None);
                    return;
                }
                (self.notify)(NIM_DELETE, &data);
            }
            SetTimer(self.hwnd.get(), RETRY, 2000, None);
        }
        if !self.reported_failure.replace(true) {
            log::warn!("Windows notification icon unavailable; keeping workspace accessible");
            let _ = self.sender.try_send(Message::Unavailable);
        }
    }
}

pub(super) struct NativeItem {
    // Stable address for GWLP_USERDATA. DestroyWindow completes all callbacks before Box is freed.
    state: Box<State>,
}

impl NativeItem {
    pub(super) fn new(sender: &Sender<Message>) -> Option<Self> {
        Self::create(sender, Shell_NotifyIconW)
            .map_err(|error| {
                log::error!("could not create Windows notification icon: {error}");
            })
            .ok()
    }

    fn create(sender: &Sender<Message>, notify: Notify) -> std::io::Result<Self> {
        // SAFETY: register our process-private window procedure and pass a stable owned State.
        unsafe {
            let instance = GetModuleHandleW(null());
            if instance.is_null() {
                return Err(std::io::Error::last_os_error());
            }
            let class = WNDCLASSW {
                lpfnWndProc: Some(window_proc),
                hInstance: instance,
                lpszClassName: w!("Shellmate.NotificationArea"),
                ..Default::default()
            };
            if RegisterClassW(&class) == 0 && GetLastError() != ERROR_CLASS_ALREADY_EXISTS {
                return Err(std::io::Error::last_os_error());
            }
            let icon = LoadImageW(
                instance,
                1usize as _,
                IMAGE_ICON,
                0,
                0,
                LR_DEFAULTSIZE | LR_SHARED,
            );
            let icon = if icon.is_null() {
                LoadIconW(null_mut(), IDI_APPLICATION)
            } else {
                icon
            };
            if icon.is_null() {
                return Err(std::io::Error::last_os_error());
            }
            let taskbar_created = RegisterWindowMessageW(w!("TaskbarCreated"));
            if taskbar_created == 0 {
                return Err(std::io::Error::last_os_error());
            }
            let state = Box::new(State {
                sender: sender.clone(),
                hwnd: Cell::new(null_mut()),
                icon,
                status: Cell::new(Icon::Idle),
                registered: Cell::new(false),
                reported_failure: Cell::new(false),
                taskbar_created,
                position: Cell::new(POINT { x: -1, y: -1 }),
                notify,
            });
            let hwnd = CreateWindowExW(
                WS_EX_TOOLWINDOW,
                class.lpszClassName,
                w!("Shellmate"),
                WS_POPUP,
                0,
                0,
                0,
                0,
                null_mut(),
                null_mut(),
                instance,
                (&*state as *const State).cast(),
            );
            if hwnd.is_null() {
                return Err(std::io::Error::last_os_error());
            }
            Ok(Self { state })
        }
    }

    pub(super) fn available(&self) -> bool {
        self.state.registered.get()
    }

    pub(super) fn refresh(&self) {
        self.state.sync();
    }

    pub(super) fn update(&self, _old: Option<Icon>, icon: Icon) {
        self.state.status.set(icon);
        self.state.sync();
        log::debug!("Windows status icon: {} ({})", icon.name(), icon.tooltip());
    }

    #[cfg(debug_assertions)]
    pub(super) fn debug_click(&self) {
        let _ = self.state.sender.try_send(Message::Run(Action::Show));
    }

    pub(super) fn menu(&self, rows: Vec<Row>, request: MenuRequest) {
        #[cfg(debug_assertions)]
        if matches!(request, MenuRequest::Dump) {
            for row in &rows {
                log::debug!("Windows status menu: {row:?}");
            }
            return;
        }
        let _ = request;
        let Ok(menu) = Popup::new(rows) else {
            return;
        };
        let hwnd = self.state.hwnd.get();
        let mut position = self.state.position.get();
        // SAFETY: menu and receiver belong to this UI thread. No GPUI or RefCell borrow crosses
        // TrackPopupMenu's nested loop. Rc<NativeItem> remains alive until the menu returns.
        unsafe {
            if position.x == -1 && position.y == -1 {
                GetCursorPos(&mut position);
            }
            SetForegroundWindow(hwnd);
            let command = TrackPopupMenu(
                menu.handle,
                TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON,
                position.x,
                position.y,
                0,
                hwnd,
                null(),
            );
            // Required so a second popup also dismisses when the user clicks outside it.
            PostMessageW(hwnd, WM_NULL, 0, 0);
            if let Some(action) = menu.action(command as usize) {
                let _ = self.state.sender.try_send(Message::Run(action));
            }
            (self.state.notify)(NIM_SETFOCUS, &self.state.data());
        }
    }
}

impl Drop for NativeItem {
    fn drop(&mut self) {
        // SAFETY: HWND and its state are still live on the creating thread.
        unsafe {
            KillTimer(self.state.hwnd.get(), RETRY);
            (self.state.notify)(NIM_DELETE, &self.state.data());
            DestroyWindow(self.state.hwnd.get());
        }
    }
}

unsafe extern "system" fn window_proc(hwnd: HWND, message: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    // SAFETY: WM_NCCREATE carries the State pointer provided by create(). It outlives the HWND.
    unsafe {
        if message == WM_NCCREATE {
            let create = &*(lp as *const CREATESTRUCTW);
            let state = create.lpCreateParams as *const State;
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, state as isize);
            (*state).hwnd.set(hwnd);
        }
        let state = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const State;
        if !state.is_null() {
            let state = &*state;
            if message == state.taskbar_created {
                state.registered.set(false);
                state.sync();
                return 0;
            }
            if message == WM_TIMER && wp == RETRY {
                state.sync();
                return 0;
            }
            if message == CALLBACK && ((lp as u32 >> 16) & 0xffff) == ICON_ID {
                match lp as u32 & 0xffff {
                    NIN_SELECT | KEY_SELECT => {
                        let _ = state.sender.try_send(Message::Run(Action::Show));
                    }
                    WM_CONTEXTMENU => {
                        state.position.set(POINT {
                            x: wp as u16 as i16 as i32,
                            y: (wp >> 16) as u16 as i16 as i32,
                        });
                        let _ = state.sender.try_send(Message::Menu(MenuRequest::Pop));
                    }
                    _ => {}
                }
                return 0;
            }
            if message == WM_NCDESTROY {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            }
        }
        DefWindowProcW(hwnd, message, wp, lp)
    }
}

struct Popup {
    handle: HMENU,
    choices: Vec<Action>,
}

impl Popup {
    fn new(rows: Vec<Row>) -> std::io::Result<Self> {
        // SAFETY: Win32 copies each UTF-16 label; RAII releases a partially built menu on failure.
        unsafe {
            let handle = CreatePopupMenu();
            if handle.is_null() {
                return Err(std::io::Error::last_os_error());
            }
            let mut menu = Self {
                handle,
                choices: Vec::new(),
            };
            for row in rows {
                let added = match row {
                    Row::Separator => AppendMenuW(handle, MF_SEPARATOR, 0, null()),
                    Row::Item(title, action) => {
                        let label = menu_label(&title);
                        let (id, flags) = if let Some(action) = action {
                            menu.choices.push(action);
                            (menu.choices.len(), MF_STRING)
                        } else {
                            (0, MF_STRING | MF_GRAYED)
                        };
                        AppendMenuW(handle, flags, id, label.as_ptr())
                    }
                };
                if added == 0 {
                    return Err(std::io::Error::last_os_error());
                }
            }
            Ok(menu)
        }
    }

    fn action(&self, command: usize) -> Option<Action> {
        command
            .checked_sub(1)
            .and_then(|i| self.choices.get(i))
            .copied()
    }
}

impl Drop for Popup {
    fn drop(&mut self) {
        // SAFETY: this owns the menu and it is no longer being tracked.
        unsafe {
            DestroyMenu(self.handle);
        }
    }
}

fn menu_label(title: &str) -> Vec<u16> {
    // Session titles can contain shell output. Keep them literal, single-line and reasonably short.
    let mut label: String = title
        .chars()
        .take(100)
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    if title.chars().count() > 100 {
        label.push('…');
    }
    label
        .replace('&', "&&")
        .encode_utf16()
        .chain(Some(0))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    #[derive(Default)]
    struct Shell {
        calls: Vec<(u32, NOTIFYICONDATAW)>,
        fail_add: bool,
        fail_version: bool,
        fail_modify: bool,
    }
    thread_local! { static SHELL: RefCell<Shell> = RefCell::new(Shell::default()); }

    // Keep the real Win32 receiver/menu/ownership, but make Explorer failure and restart deterministic.
    unsafe extern "system" fn notify(message: u32, data: *const NOTIFYICONDATAW) -> i32 {
        SHELL.with_borrow_mut(|shell| {
            // SAFETY: State supplies a live NOTIFYICONDATAW for this synchronous call.
            shell.calls.push((message, unsafe { *data }));
            i32::from(
                !matches!(message,
                NIM_ADD if shell.fail_add)
                    && !(message == NIM_SETVERSION && shell.fail_version)
                    && !(message == NIM_MODIFY && shell.fail_modify),
            )
        })
    }

    fn item() -> (NativeItem, async_channel::Receiver<Message>) {
        SHELL.with_borrow_mut(|shell| *shell = Shell::default());
        let (sender, receiver) = async_channel::unbounded();
        (
            NativeItem::create(&sender, notify).expect("native receiver window"),
            receiver,
        )
    }

    fn messages() -> Vec<u32> {
        SHELL.with_borrow(|s| s.calls.iter().map(|c| c.0).collect())
    }

    #[test]
    fn explorer_restart_readds_current_status_and_drop_removes_icon_and_receiver() {
        let (item, receiver) = item();
        item.update(None, Icon::Connected(3));
        let hwnd = item.state.hwnd.get();
        assert!(item.available());
        SHELL.with_borrow(|s| {
            assert_eq!(
                s.calls[0].1.uFlags,
                NIF_MESSAGE | NIF_ICON | NIF_TIP | NIF_SHOWTIP
            );
            assert!(!s.calls[0].1.hIcon.is_null());
            // SAFETY: sync populated uVersion for the NIM_SETVERSION call.
            assert_eq!(
                unsafe { s.calls[1].1.Anonymous.uVersion },
                NOTIFYICON_VERSION_4
            );
        });
        // SAFETY: the receiver HWND is live on this test thread.
        unsafe {
            SendMessageW(hwnd, item.state.taskbar_created, 0, 0);
        }
        assert_eq!(
            messages(),
            [NIM_ADD, NIM_SETVERSION, NIM_ADD, NIM_SETVERSION]
        );
        assert!(item.available());
        SHELL.with_borrow(|s| {
            let tip = s.calls[2].1.szTip;
            let end = tip.iter().position(|c| *c == 0).unwrap();
            assert_eq!(
                String::from_utf16(&tip[..end]).unwrap(),
                Icon::Connected(3).tooltip()
            );
        });
        assert!(receiver.try_recv().is_err());
        drop(item);
        assert_eq!(messages().last(), Some(&NIM_DELETE));
        // SAFETY: IsWindow accepts an expired handle for validity testing.
        assert_eq!(unsafe { IsWindow(hwnd) }, 0);
    }

    #[test]
    fn failed_registration_requests_restore_once_then_retry_recovers() {
        let (item, receiver) = item();
        SHELL.with_borrow_mut(|s| s.fail_add = true);
        item.update(None, Icon::Attention(2));
        assert!(!item.available());
        assert!(matches!(receiver.try_recv(), Ok(Message::Unavailable)));
        // SAFETY: synchronously exercise the retry callback without waiting for a timer.
        unsafe {
            SendMessageW(item.state.hwnd.get(), WM_TIMER, RETRY, 0);
        }
        assert!(receiver.try_recv().is_err());
        SHELL.with_borrow_mut(|s| s.fail_add = false);
        unsafe {
            SendMessageW(item.state.hwnd.get(), WM_TIMER, RETRY, 0);
        }
        assert!(item.available());
        SHELL.with_borrow_mut(|s| s.fail_add = true);
        unsafe {
            SendMessageW(item.state.hwnd.get(), item.state.taskbar_created, 0, 0);
        }
        assert!(!item.available());
        assert!(matches!(receiver.try_recv(), Ok(Message::Unavailable)));
    }

    #[test]
    fn missing_explorer_is_detected_before_hide_and_by_background_timer() {
        let (item, receiver) = item();
        item.update(None, Icon::Idle);
        SHELL.with_borrow_mut(|s| {
            s.fail_modify = true;
            s.fail_add = true;
        });
        item.refresh();
        assert!(!item.available());
        assert!(matches!(receiver.try_recv(), Ok(Message::Unavailable)));
        SHELL.with_borrow_mut(|s| {
            s.fail_modify = false;
            s.fail_add = false;
        });
        item.refresh();
        assert!(item.available());
        SHELL.with_borrow_mut(|s| {
            s.fail_modify = true;
            s.fail_add = true;
        });
        // SAFETY: model Explorer disappearing while a workspace is already hidden.
        unsafe {
            SendMessageW(item.state.hwnd.get(), WM_TIMER, RETRY, 0);
        }
        assert!(!item.available());
        assert!(matches!(receiver.try_recv(), Ok(Message::Unavailable)));
    }

    #[test]
    fn version_failure_removes_unusable_icon_and_modify_failure_replaces_it() {
        let (item, receiver) = item();
        SHELL.with_borrow_mut(|s| s.fail_version = true);
        item.update(None, Icon::Idle);
        assert!(!item.available());
        assert_eq!(messages(), [NIM_ADD, NIM_SETVERSION, NIM_DELETE]);
        assert!(matches!(receiver.try_recv(), Ok(Message::Unavailable)));
        SHELL.with_borrow_mut(|s| {
            s.fail_version = false;
            s.calls.clear();
        });
        item.update(None, Icon::Connected(1));
        SHELL.with_borrow_mut(|s| {
            s.fail_modify = true;
            s.calls.clear();
        });
        item.update(Some(Icon::Connected(1)), Icon::Attention(1));
        assert!(item.available());
        assert_eq!(
            messages(),
            [NIM_MODIFY, NIM_DELETE, NIM_ADD, NIM_SETVERSION]
        );
    }

    #[test]
    fn native_callbacks_route_pointer_and_keyboard_events_and_preserve_negative_coordinates() {
        let (item, receiver) = item();
        let hwnd = item.state.hwnd.get();
        for event in [NIN_SELECT, KEY_SELECT] {
            // SAFETY: send the documented VERSION_4 callback layout to our live window.
            unsafe {
                SendMessageW(hwnd, CALLBACK, 0, ((ICON_ID << 16) | event) as isize);
            }
            assert!(matches!(
                receiver.try_recv(),
                Ok(Message::Run(Action::Show))
            ));
        }
        let position = ((-120i16 as u16 as usize) << 16) | (-640i16 as u16 as usize);
        unsafe {
            SendMessageW(
                hwnd,
                CALLBACK,
                position,
                ((ICON_ID << 16) | WM_CONTEXTMENU) as isize,
            );
        }
        assert!(matches!(
            receiver.try_recv(),
            Ok(Message::Menu(MenuRequest::Pop))
        ));
        assert_eq!(item.state.position.get().x, -640);
        assert_eq!(item.state.position.get().y, -120);
        unsafe {
            SendMessageW(hwnd, CALLBACK, 0, ((2 << 16) | NIN_SELECT) as isize);
        }
        assert!(receiver.try_recv().is_err());
    }

    #[test]
    fn native_menu_keeps_titles_literal_and_only_enabled_commands_dispatch() {
        let menu = Popup::new(vec![
            Row::Item("打开 Shellmate".into(), Some(Action::Show)),
            Row::Separator,
            Row::Item("a&b\tfake shortcut\n\0目录".into(), Some(Action::Tab(42))),
            Row::Item("没有会话".into(), None),
            Row::Item("退出 Shellmate".into(), Some(Action::Quit)),
        ])
        .unwrap();
        let mut label = [0u16; 256];
        // SAFETY: inspect our live native menu, without entering its interactive tracking loop.
        unsafe {
            assert_eq!(GetMenuItemCount(menu.handle), 5);
            assert_ne!(
                GetMenuState(menu.handle, 1, MF_BYPOSITION) & MF_SEPARATOR,
                0
            );
            assert_ne!(GetMenuState(menu.handle, 3, MF_BYPOSITION) & MF_GRAYED, 0);
            let length = GetMenuStringW(
                menu.handle,
                2,
                label.as_mut_ptr(),
                label.len() as i32,
                MF_BYPOSITION,
            );
            assert_eq!(
                String::from_utf16(&label[..length as usize]).unwrap(),
                "a&&b fake shortcut  目录"
            );
        }
        assert_eq!(menu.action(0), None); // Dismissal must not run a command.
        assert_eq!(menu.action(1), Some(Action::Show));
        assert_eq!(menu.action(2), Some(Action::Tab(42)));
        assert_eq!(menu.action(3), Some(Action::Quit));
        assert_eq!(menu.action(4), None);
        let handle = menu.handle;
        drop(menu);
        assert_eq!(unsafe { IsMenu(handle) }, 0);
    }
}
