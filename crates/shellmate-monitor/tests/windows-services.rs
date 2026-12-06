//! A disposable native SCM service; the same executable supplies its service entry point.
#[cfg(not(windows))]
fn main() {}
#[cfg(windows)]
fn main() {
    native::run();
}
#[cfg(windows)]
mod native {
    use shellmate_monitor::{
        ActionId, ActionOutcome, Focus, Monitor, MonitorEvent, commands::ServiceAction,
    };
    use std::{
        io,
        mem::size_of,
        ptr,
        sync::atomic::{AtomicBool, Ordering},
        time::{Duration, Instant},
    };
    use windows_sys::Win32::{Foundation::ERROR_ACCESS_DENIED, System::Services::*};

    struct Handle(SC_HANDLE);
    impl Handle {
        fn checked(handle: SC_HANDLE) -> io::Result<Self> {
            if handle.is_null() {
                Err(io::Error::last_os_error())
            } else {
                Ok(Self(handle))
            }
        }
        fn status(&self) -> io::Result<SERVICE_STATUS_PROCESS> {
            let mut status = SERVICE_STATUS_PROCESS::default();
            let mut needed = 0;
            if unsafe {
                QueryServiceStatusEx(
                    self.0,
                    SC_STATUS_PROCESS_INFO,
                    (&mut status as *mut SERVICE_STATUS_PROCESS).cast(),
                    size_of::<SERVICE_STATUS_PROCESS>() as u32,
                    &mut needed,
                )
            } == 0
            {
                return Err(io::Error::last_os_error());
            }
            Ok(status)
        }
    }
    impl Drop for Handle {
        fn drop(&mut self) {
            unsafe {
                CloseServiceHandle(self.0);
            }
        }
    }
    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(Some(0)).collect()
    }
    struct Fixture(Handle);
    impl Drop for Fixture {
        fn drop(&mut self) {
            let mut status = SERVICE_STATUS::default();
            unsafe {
                ControlService(self.0.0, SERVICE_CONTROL_STOP, &mut status);
            }
            let until = Instant::now() + Duration::from_secs(5);
            while self
                .0
                .status()
                .is_ok_and(|status| status.dwCurrentState != SERVICE_STOPPED)
                && Instant::now() < until
            {
                std::thread::sleep(Duration::from_millis(25));
            }
            unsafe {
                DeleteService(self.0.0);
            }
        }
    }
    async fn outcome(rx: &async_channel::Receiver<MonitorEvent>, id: ActionId) -> ActionOutcome {
        tokio::time::timeout(Duration::from_secs(40), async {
            loop {
                if let MonitorEvent::Action(report) = rx.recv().await.unwrap()
                    && report.id == id
                {
                    return report.outcome;
                }
            }
        })
        .await
        .expect("native service action completed")
    }
    async fn lifecycle() {
        let manager = match Handle::checked(unsafe {
            OpenSCManagerW(
                ptr::null(),
                ptr::null(),
                SC_MANAGER_CONNECT | SC_MANAGER_CREATE_SERVICE,
            )
        }) {
            Ok(manager) => manager,
            Err(error)
                if error.raw_os_error() == Some(ERROR_ACCESS_DENIED as i32)
                    && std::env::var_os("CI").is_none() =>
            {
                eprintln!("SCM fixture requires service-creation permission; skipped outside CI");
                return;
            }
            Err(error) => panic!("SCM test fixture creation requires permission: {error}"),
        };
        let name = format!("ShellmateTest_{}", uuid::Uuid::new_v4());
        let name_wide = wide(&name);
        let display_name = wide("Shellmate 临时测试服务");
        let binary = wide(&format!(
            "\"{}\" --service",
            std::env::current_exe().unwrap().display()
        ));
        // This unique fixture is the only service mutated. Drop stops and deletes it, even on failure.
        let fixture = Fixture(
            Handle::checked(unsafe {
                CreateServiceW(
                    manager.0,
                    name_wide.as_ptr(),
                    display_name.as_ptr(),
                    SERVICE_ALL_ACCESS,
                    SERVICE_WIN32_OWN_PROCESS,
                    SERVICE_DEMAND_START,
                    SERVICE_ERROR_NORMAL,
                    binary.as_ptr(),
                    ptr::null(),
                    ptr::null_mut(),
                    ptr::null(),
                    ptr::null(),
                    ptr::null(),
                )
            })
            .unwrap(),
        );
        let (tx, rx) = async_channel::unbounded();
        let monitor = Monitor::local(tokio::runtime::Handle::current(), tx);
        monitor.set_focus(Focus::Services);
        monitor.set_active(true);
        let expected = tokio::time::timeout(Duration::from_secs(20), async {
            loop {
                if let MonitorEvent::Services(list) = rx.recv().await.unwrap() {
                    assert!(list.error.is_none(), "{:?}", list.error);
                    let service = list.get(&name).expect("fixture in native inventory");
                    let native = service.windows.as_ref().unwrap();
                    assert_eq!(native.display_name, "Shellmate 临时测试服务");
                    assert_eq!(
                        native.startup,
                        shellmate_monitor::services::windows::Startup::Manual
                    );
                    return native.identity.clone().unwrap();
                }
            }
        })
        .await
        .unwrap();
        let id = monitor.run_windows_service(name.clone(), ServiceAction::Start, expected.clone());
        let result = outcome(&rx, id).await;
        assert!(
            matches!(result, ActionOutcome::Success { .. }),
            "{result:?}"
        );
        assert_eq!(fixture.0.status().unwrap().dwCurrentState, SERVICE_RUNNING);
        let first_pid = fixture.0.status().unwrap().dwProcessId;
        assert!(first_pid > 0);
        use std::os::windows::io::{FromRawHandle, OwnedHandle};
        use windows_sys::Win32::System::Threading::{
            OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
        };
        // Retain the old process object so that the PID cannot be recycled during this assertion.
        let old_process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, first_pid) };
        assert!(!old_process.is_null());
        let _old_process = unsafe { OwnedHandle::from_raw_handle(old_process) };
        let mut wrong = expected.clone();
        wrong.binary.push_str(" changed");
        let id = monitor.run_windows_service(name.clone(), ServiceAction::Stop, wrong);
        assert!(matches!(outcome(&rx, id).await, ActionOutcome::Error(_)));
        assert_eq!(fixture.0.status().unwrap().dwCurrentState, SERVICE_RUNNING);
        let id =
            monitor.run_windows_service(name.clone(), ServiceAction::Restart, expected.clone());
        let result = outcome(&rx, id).await;
        assert!(
            matches!(result, ActionOutcome::Success { .. }),
            "{result:?}"
        );
        assert_eq!(fixture.0.status().unwrap().dwCurrentState, SERVICE_RUNNING);
        assert_ne!(fixture.0.status().unwrap().dwProcessId, first_pid);
        let id = monitor.run_windows_service(name, ServiceAction::Stop, expected);
        let result = outcome(&rx, id).await;
        assert!(
            matches!(result, ActionOutcome::Success { .. }),
            "{result:?}"
        );
        assert_eq!(fixture.0.status().unwrap().dwCurrentState, SERVICE_STOPPED);
        monitor.shutdown();
        drop(fixture);
        assert!(
            unsafe { OpenServiceW(manager.0, name_wide.as_ptr(), SERVICE_QUERY_STATUS) }.is_null(),
            "fixture removed from SCM"
        );
        println!(
            "Windows SCM service lifecycle passed: inventory, start, configuration revalidation, restart, stop and cleanup"
        );
    }
    pub fn run() {
        if std::env::args().any(|arg| arg == "--service") {
            service_process();
        } else {
            tokio::runtime::Runtime::new()
                .unwrap()
                .block_on(lifecycle());
        }
    }
    // SCM runs an isolated copy of this test executable as our disposable service.
    static FIXTURE_STOP: AtomicBool = AtomicBool::new(false);
    static FIXTURE_STATUS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    unsafe extern "system" fn fixture_control(
        control: u32,
        _: u32,
        _: *mut std::ffi::c_void,
        _: *mut std::ffi::c_void,
    ) -> u32 {
        if control == SERVICE_CONTROL_STOP {
            let state = SERVICE_STATUS {
                dwServiceType: SERVICE_WIN32_OWN_PROCESS,
                dwCurrentState: SERVICE_STOP_PENDING,
                dwWaitHint: 2000,
                ..Default::default()
            };
            unsafe {
                SetServiceStatus(
                    FIXTURE_STATUS.load(Ordering::Acquire) as SERVICE_STATUS_HANDLE,
                    &state,
                );
            }
            FIXTURE_STOP.store(true, Ordering::Release);
        }
        0
    }
    unsafe extern "system" fn fixture_main(_: u32, argv: *mut *mut u16) {
        let handle =
            unsafe { RegisterServiceCtrlHandlerExW(*argv, Some(fixture_control), ptr::null()) };
        if handle.is_null() {
            return;
        }
        FIXTURE_STATUS.store(handle as usize, Ordering::Release);
        let mut state = SERVICE_STATUS {
            dwServiceType: SERVICE_WIN32_OWN_PROCESS,
            dwCurrentState: SERVICE_RUNNING,
            dwControlsAccepted: SERVICE_ACCEPT_STOP,
            ..Default::default()
        };
        unsafe {
            SetServiceStatus(handle, &state);
        }
        let until = Instant::now() + Duration::from_secs(60);
        while !FIXTURE_STOP.load(Ordering::Acquire) && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(25));
        }
        state.dwCurrentState = SERVICE_STOPPED;
        state.dwControlsAccepted = 0;
        unsafe {
            SetServiceStatus(handle, &state);
        }
    }
    fn service_process() {
        let mut name = wide("ShellmateTestFixture");
        let table = [
            SERVICE_TABLE_ENTRYW {
                lpServiceName: name.as_mut_ptr(),
                lpServiceProc: Some(fixture_main),
            },
            SERVICE_TABLE_ENTRYW::default(),
        ];
        assert_ne!(
            unsafe { StartServiceCtrlDispatcherW(table.as_ptr()) },
            0,
            "{}",
            io::Error::last_os_error()
        );
    }
}
