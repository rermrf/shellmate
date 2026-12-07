//! Windows startup routing is established before the application touches its persistent data.
mod broker;
pub(crate) mod explorer;
mod identity;
pub(crate) mod maintenance;
mod request;

use broker::{Connection, Instance};
use gpui::{App, Global};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

pub(crate) struct Startup {
    instance: Instance,
    directory: bool,
}
struct InitialDirectory(bool);
impl Global for InitialDirectory {}

pub(crate) fn has_initial_directory(cx: &App) -> bool {
    cx.try_global::<InitialDirectory>()
        .is_some_and(|value| value.0)
}

pub(crate) fn start() -> Result<Option<Startup>, String> {
    let initial = request::parse(std::env::args_os().skip(1))?;
    // Serialize broker publication with installer shutdown discovery.
    let _launch_guard = maintenance::LaunchGuard::acquire()?;
    let directory = initial.directory();
    let database = std::env::var_os("SHELLMATE_DB")
        .map(std::path::PathBuf::from)
        .or_else(shellmate_store::HostStore::default_path)
        .ok_or("找不到用户配置目录")?;
    let scope = identity::scope(&database)?;
    #[cfg(debug_assertions)]
    let scope = if crate::prototype_fixture() || std::env::var_os("SHELLMATE_DEMO").is_some() {
        format!("{scope}.fixture.{}", std::process::id())
    } else {
        scope
    };
    match broker::connect(&scope, initial)? {
        Connection::Forwarded => Ok(None),
        Connection::Primary(instance) => Ok(Some(Startup {
            instance,
            directory,
        })),
    }
}

impl Startup {
    pub(crate) fn receiver(&self) -> async_channel::Receiver<request::Request> {
        self.instance.receiver.clone()
    }
    pub(crate) fn accepting(&self) -> Arc<AtomicBool> {
        self.instance.stop_accepting()
    }
    pub(crate) fn directory(&self) -> bool {
        self.directory
    }
}

pub(crate) fn listen(
    receiver: async_channel::Receiver<request::Request>,
    accepting: Arc<AtomicBool>,
    directory: bool,
    cx: &mut App,
) {
    cx.set_global(InitialDirectory(directory));
    let quit_receiver = receiver.clone();
    let requests_accepting = accepting.clone();
    let directories_accepting = accepting.clone();
    cx.on_app_quit(move |_| {
        accepting.store(false, Ordering::Release);
        quit_receiver.close();
        async {}
    })
    .detach();
    let (directory_sender, directories) = async_channel::bounded::<request::Request>(64);
    cx.spawn(async move |cx| {
        while let Ok(request) = receiver.recv().await {
            if !requests_accepting.load(Ordering::Acquire) {
                break;
            }
            if matches!(request, request::Request::Quit) {
                cx.update(|cx| crate::workspace::Hub::update(cx, crate::workspace::Workspace::request_quit));
                continue;
            }
            // A slow network share must not block a subsequent request to restore the window.
            cx.update(|cx| {
                crate::workspace::Hub::reopen(cx);
                // A user can reopen this profile while the helper is awaiting other profiles.
                // Relaunch may then route here instead of constructing a new application.
                crate::updater::report_install_failure(cx);
            });
            if request.directory() && directory_sender.try_send(request).is_err() {
                cx.update(|cx| {
                    crate::workspace::open_urls::open_directory(
                        Err("待打开的目录过多，请稍后重试。".into()),
                        cx,
                    )
                });
            }
        }
    })
    .detach();
    cx.spawn(async move |cx| {
        while let Ok(request) = directories.recv().await {
            if !directories_accepting.load(Ordering::Acquire) {
                break;
            }
            let result = cx
                .background_executor()
                .spawn(async move { request.resolve() })
                .await;
            if !directories_accepting.load(Ordering::Acquire) {
                break;
            }
            cx.update(|cx| crate::workspace::open_urls::open_directory(result, cx));
        }
    })
    .detach();
}

pub(crate) fn show_error(error: &str) {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::{
        Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MB_OK, MessageBoxW},
        core::w,
    };
    let text: Vec<u16> = std::ffi::OsStr::new(error)
        .encode_wide()
        .chain(Some(0))
        .collect();
    log::error!("Windows startup: {error}");
    // The release binary has no console. Show failures before GPUI is constructed.
    unsafe {
        MessageBoxW(
            std::ptr::null_mut(),
            text.as_ptr(),
            w!("无法打开 Shellmate"),
            MB_OK | MB_ICONERROR,
        );
    }
}

pub(crate) fn request_maintenance_quit(executable: &std::path::Path) -> Result<(), String> {
    broker::request_quit(executable)
}
