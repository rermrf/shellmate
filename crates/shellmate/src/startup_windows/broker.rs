//! One owner per user/profile/logon session; a dedicated Win32 thread accepts startup requests
//! while GPUI is still initializing. Only bounded launch/quit packets cross WM_COPYDATA.
use super::request::{self, Request};
use async_channel::{Receiver, Sender};
use std::{
    cell::RefCell,
    collections::VecDeque,
    ffi::OsStr,
    io,
    os::windows::ffi::{OsStrExt, OsStringExt},
    path::Path,
    ptr::{null, null_mut},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant},
};
use windows_sys::{
    Win32::{
        Foundation::{
            CloseHandle, ERROR_CLASS_ALREADY_EXISTS, GetLastError, HANDLE, HWND, LPARAM, LRESULT,
            WAIT_ABANDONED, WAIT_OBJECT_0, WAIT_TIMEOUT, WPARAM,
        },
        System::{
            DataExchange::COPYDATASTRUCT,
            LibraryLoader::GetModuleHandleW,
            Threading::{
                CreateMutexW, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
                QueryFullProcessImageNameW, ReleaseMutex, WaitForSingleObject,
            },
        },
        UI::WindowsAndMessaging::*,
    },
    core::w,
};

const CLASS: *const u16 = w!("Shellmate.LaunchReceiver.v1");
const PACKET: usize = 0x534d0001;
const STOP: u32 = WM_APP + 7;
const READY_TIMEOUT: Duration = Duration::from_secs(5);

pub(super) enum Connection {
    Primary(Instance),
    Forwarded,
}
pub(super) struct Instance {
    pub(super) receiver: Receiver<Request>,
    accepting: Arc<AtomicBool>,
    hwnd: usize,
    worker: Option<thread::JoinHandle<()>>,
    // The constructing thread owns and releases the mutex, including after an abandoned owner.
    _lock: Lock,
}
struct Lock(HANDLE);
impl Drop for Lock {
    fn drop(&mut self) {
        // SAFETY: called on the thread that acquired this live handle.
        unsafe {
            ReleaseMutex(self.0);
            CloseHandle(self.0);
        }
    }
}

fn wide(text: impl AsRef<OsStr>) -> Vec<u16> {
    text.as_ref().encode_wide().chain(Some(0)).collect()
}

pub(super) fn connect(scope: &str, initial: Request) -> Result<Connection, String> {
    let packet = request::encode(&initial, shellmate_core::HostId::generate().to_string())?;
    let name = wide(format!("Local\\Shellmate.{scope}"));
    let title = wide(format!("Shellmate.{scope}"));
    // SAFETY: a per-user/profile, per-logon named kernel object; no borrowed pointers retained.
    let mutex = unsafe { CreateMutexW(null(), 0, name.as_ptr()) };
    if mutex.is_null() {
        return Err(format!(
            "无法检查已有 Shellmate：{}",
            io::Error::last_os_error()
        ));
    }
    let deadline = Instant::now() + READY_TIMEOUT;
    loop {
        match unsafe { WaitForSingleObject(mutex, 0) } {
            WAIT_OBJECT_0 | WAIT_ABANDONED => {
                return start(Lock(mutex), &title, initial).map(Connection::Primary);
            }
            WAIT_TIMEOUT => {}
            _ => {
                let error = io::Error::last_os_error();
                unsafe {
                    CloseHandle(mutex);
                }
                return Err(format!("无法检查已有 Shellmate：{error}"));
            }
        }
        let hwnd = unsafe { FindWindowExW(HWND_MESSAGE, null_mut(), CLASS, title.as_ptr()) };
        if !hwnd.is_null() {
            let result = forward(hwnd, &packet);
            unsafe {
                CloseHandle(mutex);
            }
            return result.map(|()| Connection::Forwarded);
        }
        if Instant::now() >= deadline {
            unsafe {
                CloseHandle(mutex);
            }
            return Err("已有 Shellmate 正在启动或退出，请稍后重试。".into());
        }
        thread::sleep(Duration::from_millis(25));
    }
}

fn forward(hwnd: HWND, bytes: &[u8]) -> Result<(), String> {
    let data = COPYDATASTRUCT {
        dwData: PACKET,
        cbData: bytes.len() as u32,
        lpData: bytes.as_ptr().cast_mut().cast(),
    };
    let mut result = 0;
    // Grant focus to the existing process as part of the user's explicit launch action.
    // SAFETY: SendMessageTimeout copies WM_COPYDATA across processes for the duration of the call.
    unsafe {
        let mut pid = 0;
        GetWindowThreadProcessId(hwnd, &mut pid);
        if pid != 0 {
            AllowSetForegroundWindow(pid);
        }
        if SendMessageTimeoutW(
            hwnd,
            WM_COPYDATA,
            0,
            (&data as *const COPYDATASTRUCT) as isize,
            SMTO_ABORTIFHUNG | SMTO_BLOCK | SMTO_ERRORONEXIT,
            3000,
            &mut result,
        ) == 0
        {
            return Err(format!(
                "无法唤醒已有 Shellmate：{}。请检查它是否正在退出、无响应或以管理员身份运行。",
                io::Error::last_os_error()
            ));
        }
    }
    if result == 1 {
        Ok(())
    } else {
        Err("已有 Shellmate 暂时无法接收请求，请稍后重试。".into())
    }
}

/// Ask every profile running this exact executable to use its normal quit confirmation.
/// A portable installation at another path is never a target, even with the same database.
pub(super) fn request_quit(executable: &Path) -> Result<(), String> {
    let executable = executable.canonicalize().map_err(|e| e.to_string())?;
    let packet = request::encode(
        &Request::Quit,
        shellmate_core::HostId::generate().to_string(),
    )?;
    let mut previous = null_mut();
    let mut targets = Vec::new();
    loop {
        let hwnd = unsafe { FindWindowExW(HWND_MESSAGE, previous, CLASS, null()) };
        if hwnd.is_null() {
            break;
        }
        previous = hwnd;
        let mut pid = 0;
        unsafe {
            GetWindowThreadProcessId(hwnd, &mut pid);
        }
        let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
        if process.is_null() {
            continue;
        }
        let mut buffer = vec![0u16; 32768];
        let mut size = buffer.len() as u32;
        let queried =
            unsafe { QueryFullProcessImageNameW(process, 0, buffer.as_mut_ptr(), &mut size) };
        unsafe {
            CloseHandle(process);
        }
        if queried == 0 {
            continue;
        }
        let path =
            std::path::PathBuf::from(std::ffi::OsString::from_wide(&buffer[..size as usize]));
        if path.canonicalize().is_ok_and(|path| path == executable) {
            targets.push(hwnd);
        }
    }
    // Gather before sending: a target may quit immediately and invalidate FindWindowEx's cursor.
    for hwnd in targets {
        if let Err(error) = forward(hwnd, &packet)
            && unsafe { IsWindow(hwnd) } != 0
        {
            return Err(error);
        }
    }
    Ok(())
}

struct State {
    sender: Sender<Request>,
    accepting: Arc<AtomicBool>,
    seen: RefCell<VecDeque<String>>,
}
impl State {
    fn accept(&self, bytes: &[u8]) -> bool {
        if !self.accepting.load(Ordering::Acquire) {
            return false;
        }
        let Some((id, request)) = request::decode(bytes) else {
            return false;
        };
        if self.seen.borrow().contains(&id) {
            return true;
        }
        if self.sender.try_send(request).is_err() {
            return false;
        }
        let mut seen = self.seen.borrow_mut();
        if seen.len() == 128 {
            seen.pop_front();
        }
        seen.push_back(id);
        true
    }
}

fn start(lock: Lock, title: &[u16], initial: Request) -> Result<Instance, String> {
    let (sender, receiver) = async_channel::bounded(64);
    sender.try_send(initial).map_err(|e| e.to_string())?;
    let accepting = Arc::new(AtomicBool::new(true));
    let state = State {
        sender,
        accepting: accepting.clone(),
        seen: RefCell::default(),
    };
    let title = title.to_vec();
    let (ready, wait) = std::sync::mpsc::sync_channel(1);
    let worker = thread::Builder::new()
        .name("shellmate-launch".into())
        .spawn(move || {
            // SAFETY: this worker creates, pumps and destroys its own HWND. State lives until destruction.
            unsafe {
                let class = WNDCLASSW {
                    lpfnWndProc: Some(window_proc),
                    hInstance: GetModuleHandleW(null()),
                    lpszClassName: CLASS,
                    ..Default::default()
                };
                if RegisterClassW(&class) == 0 && GetLastError() != ERROR_CLASS_ALREADY_EXISTS {
                    let _ = ready.send(Err(io::Error::last_os_error().to_string()));
                    return;
                }
                let hwnd = CreateWindowExW(
                    0,
                    CLASS,
                    title.as_ptr(),
                    0,
                    0,
                    0,
                    0,
                    0,
                    HWND_MESSAGE,
                    null_mut(),
                    class.hInstance,
                    (&state as *const State).cast(),
                );
                if hwnd.is_null() {
                    let _ = ready.send(Err(io::Error::last_os_error().to_string()));
                    return;
                }
                if ready.send(Ok(hwnd as usize)).is_ok() {
                    let mut message = MSG::default();
                    while GetMessageW(&mut message, null_mut(), 0, 0) > 0 {
                        TranslateMessage(&message);
                        DispatchMessageW(&message);
                    }
                }
                DestroyWindow(hwnd);
            }
        })
        .map_err(|e| e.to_string())?;
    // Window creation never waits for GPUI, Explorer or filesystem I/O.
    let hwnd = match wait.recv() {
        Ok(Ok(hwnd)) => hwnd,
        value => {
            let _ = worker.join();
            return Err(format!("无法建立启动入口：{value:?}"));
        }
    };
    Ok(Instance {
        receiver,
        accepting,
        hwnd,
        worker: Some(worker),
        _lock: lock,
    })
}

impl Instance {
    pub(super) fn stop_accepting(&self) -> Arc<AtomicBool> {
        self.accepting.clone()
    }
}
impl Drop for Instance {
    fn drop(&mut self) {
        self.accepting.store(false, Ordering::Release);
        // SAFETY: post only to the owned worker window; it does no blocking work in its procedure.
        unsafe {
            PostMessageW(self.hwnd as HWND, STOP, 0, 0);
        }
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

unsafe extern "system" fn window_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        if msg == WM_NCCREATE {
            let create = &*(lp as *const CREATESTRUCTW);
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, create.lpCreateParams as isize);
        }
        let state = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const State;
        if !state.is_null() && msg == WM_COPYDATA {
            if lp == 0 {
                return 0;
            }
            let data = &*(lp as *const COPYDATASTRUCT);
            if data.dwData != PACKET
                || data.cbData == 0
                || data.cbData as usize > request::MAX_PAYLOAD
                || data.lpData.is_null()
            {
                return 0;
            }
            // WM_COPYDATA's buffer is valid until return; decode owns every retained value.
            let bytes = std::slice::from_raw_parts(data.lpData.cast::<u8>(), data.cbData as usize);
            return isize::from((*state).accept(bytes));
        }
        if msg == STOP {
            PostQuitMessage(0);
            return 0;
        }
        if msg == WM_NCDESTROY {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
        }
        DefWindowProcW(hwnd, msg, wp, lp)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn receiver_bounds_queue_deduplicates_and_stops_during_shutdown() {
        let (sender, receiver) = async_channel::bounded(1);
        let state = State {
            sender,
            accepting: Arc::new(AtomicBool::new(true)),
            seen: RefCell::default(),
        };
        let first = request::encode(&Request::Reopen, "first".into()).unwrap();
        assert!(state.accept(&first));
        assert!(state.accept(&first));
        assert_eq!(receiver.len(), 1);
        let second = request::encode(&Request::Reopen, "second".into()).unwrap();
        assert!(!state.accept(&second));
        assert!(receiver.try_recv().is_ok());
        assert!(state.accept(&second));
        assert!(!state.accept(b"malformed"));
        state.accepting.store(false, Ordering::Release);
        assert!(!state.accept(&first));
    }

    #[test]
    fn native_receiver_forwards_while_ui_is_not_running_and_rejects_shutdown() {
        let scope = format!("test.{}", shellmate_core::HostId::generate());
        let Connection::Primary(instance) = connect(&scope, Request::Reopen).unwrap() else {
            panic!("primary")
        };
        assert_eq!(instance.receiver.try_recv().unwrap(), Request::Reopen);
        let client_scope = scope.clone();
        thread::spawn(move || {
            assert!(matches!(
                connect(&client_scope, Request::Directory(r"C:\中文 空格".into())).unwrap(),
                Connection::Forwarded
            ))
        })
        .join()
        .unwrap();
        assert_eq!(
            instance.receiver.try_recv().unwrap(),
            Request::Directory(r"C:\中文 空格".into())
        );
        instance.accepting.store(false, Ordering::Release);
        let client_scope = scope.clone();
        thread::spawn(move || assert!(connect(&client_scope, Request::Reopen).is_err()))
            .join()
            .unwrap();
        let hwnd = instance.hwnd;
        drop(instance);
        assert_eq!(unsafe { IsWindow(hwnd as HWND) }, 0);
        assert!(matches!(
            connect(&scope, Request::Reopen).unwrap(),
            Connection::Primary(_)
        ));
    }
}
