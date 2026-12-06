//! Native SCM inventory and service operations. No shell commands or dependent-service cascades.
use crate::{
    Snapshot,
    commands::ServiceAction,
    services::{
        ActiveState, Autostart, Service, ServiceList,
        windows::{Identity, NativeService, Startup, State},
    },
};
use std::{
    io,
    mem::size_of,
    ptr,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::{
        ERROR_ACCESS_DENIED, ERROR_DEPENDENT_SERVICES_RUNNING, ERROR_MORE_DATA,
        ERROR_SERVICE_SPECIFIC_ERROR,
    },
    System::Services::*,
};

struct Handle(SC_HANDLE);
impl Handle {
    fn checked(raw: SC_HANDLE) -> io::Result<Self> {
        if raw.is_null() {
            Err(io::Error::last_os_error())
        } else {
            Ok(Self(raw))
        }
    }
    fn manager(access: u32) -> io::Result<Self> {
        // SAFETY: null names select the local machine and the active database.
        Self::checked(unsafe { OpenSCManagerW(ptr::null(), ptr::null(), access) })
    }
    fn service(&self, name: &str, access: u32) -> io::Result<Self> {
        let name = wide(name)?;
        // SAFETY: the manager is live and the name is NUL-terminated for this call.
        Self::checked(unsafe { OpenServiceW(self.0, name.as_ptr(), access) })
    }
}
impl Drop for Handle {
    fn drop(&mut self) {
        unsafe {
            CloseServiceHandle(self.0);
        }
    }
}
fn wide(name: &str) -> io::Result<Vec<u16>> {
    if name.is_empty() || name.contains('\0') {
        return Err(io::Error::other("服务名称无效"));
    }
    Ok(name.encode_utf16().chain(Some(0)).collect())
}

// Both the C records and their pointed-to UTF-16 strings live in this aligned allocation.
struct Buffer(Vec<u64>);
impl Buffer {
    fn new(bytes: usize) -> Self {
        Self(vec![0; bytes.div_ceil(8)])
    }
    fn len(&self) -> usize {
        self.0.len() * 8
    }
    fn ptr(&mut self) -> *mut u8 {
        self.0.as_mut_ptr().cast()
    }
    fn text(&self, text: *const u16) -> io::Result<String> {
        if text.is_null() {
            return Ok(String::new());
        }
        let base = self.0.as_ptr() as usize;
        let offset = (text as usize)
            .checked_sub(base)
            .filter(|offset| offset % 2 == 0 && *offset < self.len())
            .ok_or_else(|| io::Error::other("Windows 服务文本地址无效"))?;
        // SAFETY: alignment and all available UTF-16 code units were bounded by this allocation.
        let units = unsafe { std::slice::from_raw_parts(text, (self.len() - offset) / 2) };
        let end = units
            .iter()
            .position(|c| *c == 0)
            .ok_or_else(|| io::Error::other("Windows 服务文本不完整"))?;
        String::from_utf16(&units[..end]).map_err(|_| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "Windows 服务文本包含无效的 UTF-16，无法确认服务名称或配置",
            )
        })
    }
}

fn status(handle: &Handle) -> io::Result<SERVICE_STATUS_PROCESS> {
    let mut status = SERVICE_STATUS_PROCESS::default();
    let mut needed = 0;
    // SAFETY: handle is live and the output is the exact documented structure and size.
    if unsafe {
        QueryServiceStatusEx(
            handle.0,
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
fn state(raw: u32) -> State {
    match raw {
        SERVICE_STOPPED => State::Stopped,
        SERVICE_START_PENDING => State::Starting,
        SERVICE_STOP_PENDING => State::Stopping,
        SERVICE_RUNNING => State::Running,
        SERVICE_CONTINUE_PENDING => State::Continuing,
        SERVICE_PAUSE_PENDING => State::Pausing,
        SERVICE_PAUSED => State::Paused,
        _ => State::Unknown,
    }
}
fn config(handle: &Handle) -> io::Result<(Identity, Startup)> {
    // QueryServiceConfigW's documented maximum is 8 KiB, including all strings.
    let mut buffer = Buffer::new(8192);
    let mut needed = 0;
    // SAFETY: the aligned allocation stays live until every pointed-to string has been copied.
    if unsafe {
        QueryServiceConfigW(
            handle.0,
            buffer.ptr().cast(),
            buffer.len() as u32,
            &mut needed,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    let row = unsafe { &*buffer.0.as_ptr().cast::<QUERY_SERVICE_CONFIGW>() };
    let identity = Identity {
        binary: buffer.text(row.lpBinaryPathName)?,
        account: buffer.text(row.lpServiceStartName)?,
        service_type: row.dwServiceType,
    };
    let startup = match row.dwStartType {
        SERVICE_AUTO_START => {
            let mut delayed = SERVICE_DELAYED_AUTO_START_INFO::default();
            let ok = unsafe {
                QueryServiceConfig2W(
                    handle.0,
                    SERVICE_CONFIG_DELAYED_AUTO_START_INFO,
                    (&mut delayed as *mut SERVICE_DELAYED_AUTO_START_INFO).cast(),
                    size_of::<SERVICE_DELAYED_AUTO_START_INFO>() as u32,
                    &mut needed,
                )
            };
            if ok != 0 && delayed.fDelayedAutostart != 0 {
                Startup::Delayed
            } else {
                Startup::Automatic
            }
        }
        SERVICE_DEMAND_START => Startup::Manual,
        SERVICE_DISABLED => Startup::Disabled,
        SERVICE_BOOT_START | SERVICE_SYSTEM_START => Startup::System,
        _ => Startup::Unknown,
    };
    Ok((identity, startup))
}
fn description(handle: &Handle) -> Option<String> {
    let mut buffer = Buffer::new(8192);
    let mut needed = 0;
    // SAFETY: the output allocation is aligned and sized for the structure and its string.
    if unsafe {
        QueryServiceConfig2W(
            handle.0,
            SERVICE_CONFIG_DESCRIPTION,
            buffer.ptr(),
            buffer.len() as u32,
            &mut needed,
        )
    } == 0
    {
        return None;
    }
    let row = unsafe { &*buffer.0.as_ptr().cast::<SERVICE_DESCRIPTIONW>() };
    buffer.text(row.lpDescription).ok()
}
fn failure(status: &SERVICE_STATUS_PROCESS) -> Option<String> {
    if status.dwCurrentState != SERVICE_STOPPED || status.dwWin32ExitCode == 0 {
        return None;
    }
    Some(if status.dwWin32ExitCode == ERROR_SERVICE_SPECIFIC_ERROR {
        format!("服务报告错误 {}", status.dwServiceSpecificExitCode)
    } else {
        format!(
            "Windows 错误 {}：{}",
            status.dwWin32ExitCode,
            io::Error::from_raw_os_error(status.dwWin32ExitCode as i32)
        )
    })
}
fn row(
    manager: &Handle,
    name: String,
    display_name: String,
    status: SERVICE_STATUS_PROCESS,
    snapshot: Option<&Snapshot>,
) -> Service {
    let handle = manager.service(&name, SERVICE_QUERY_CONFIG).ok();
    let config = handle.as_ref().and_then(|h| config(h).ok());
    let startup = config
        .as_ref()
        .map_or(Startup::Unknown, |(_, startup)| *startup);
    let native = NativeService {
        display_name,
        state: state(status.dwCurrentState),
        startup,
        identity: config.map(|(identity, _)| identity),
        can_start: manager
            .service(&name, SERVICE_START | SERVICE_QUERY_STATUS)
            .is_ok(),
        can_stop: status.dwControlsAccepted & SERVICE_ACCEPT_STOP != 0
            && manager
                .service(&name, SERVICE_STOP | SERVICE_QUERY_STATUS)
                .is_ok(),
    };
    let last_error = failure(&status);
    let active = match native.state {
        State::Running => ActiveState::Active,
        State::Starting | State::Continuing => ActiveState::Activating,
        State::Stopping => ActiveState::Deactivating,
        State::Stopped if last_error.is_some() => ActiveState::Failed,
        State::Stopped => ActiveState::Inactive,
        State::Paused => ActiveState::Other("paused".into()),
        State::Pausing => ActiveState::Other("pausing".into()),
        State::Unknown => ActiveState::Other("unknown".into()),
    };
    // SCM documents PID as invalid during start/stop transitions. Shared svchost memory is not service memory.
    let main_pid = (matches!(
        native.state,
        State::Running | State::Paused | State::Pausing | State::Continuing
    ) && status.dwProcessId != 0)
        .then_some(status.dwProcessId);
    let memory = (status.dwServiceType & SERVICE_WIN32_OWN_PROCESS != 0)
        .then(|| snapshot?.process(main_pid?)?.rss_bytes)
        .flatten();
    Service {
        description: handle.as_ref().and_then(description).unwrap_or_default(),
        sub: if last_error.is_some() {
            "已失败"
        } else {
            native.state.label()
        }
        .into(),
        windows: Some(native),
        launchd: None,
        name,
        active,
        load: String::new(),
        autostart: match startup {
            Startup::Automatic | Startup::Delayed => Autostart::Enabled,
            Startup::Manual => Autostart::Manual,
            Startup::Disabled => Autostart::Masked,
            Startup::System => Autostart::Fixed,
            Startup::Unknown => Autostart::Unknown,
        },
        main_pid,
        memory,
        cpu_nsec: None,
        since_monotonic_us: None,
        since_text: None,
        result: None,
        exit_status: None,
        last_error,
    }
}
pub(crate) fn sample(snapshot: Option<&Snapshot>) -> io::Result<ServiceList> {
    let manager = Handle::manager(SC_MANAGER_CONNECT | SC_MANAGER_ENUMERATE_SERVICE)?;
    let mut services = Vec::new();
    let mut resume = 0;
    // EnumServicesStatusExW supports a maximum 256 KiB page. Consume partial pages before resuming.
    for _ in 0..128 {
        let mut buffer = Buffer::new(256 << 10);
        let (mut needed, mut returned) = (0, 0);
        let previous = resume;
        let ok = unsafe {
            EnumServicesStatusExW(
                manager.0,
                SC_ENUM_PROCESS_INFO,
                SERVICE_WIN32,
                SERVICE_STATE_ALL,
                buffer.ptr(),
                buffer.len() as u32,
                &mut needed,
                &mut returned,
                &mut resume,
                ptr::null(),
            )
        };
        let error = (ok == 0).then(io::Error::last_os_error);
        if let Some(err) = error.as_ref()
            && err.raw_os_error() != Some(ERROR_MORE_DATA as i32)
        {
            return Err(error.unwrap());
        }
        if returned as usize > buffer.len() / size_of::<ENUM_SERVICE_STATUS_PROCESSW>() {
            return Err(io::Error::other("Windows 服务列表不完整"));
        }
        // SAFETY: the native row count is bounded by aligned storage; strings are copied before it is dropped.
        let rows = unsafe {
            std::slice::from_raw_parts(
                buffer.0.as_ptr().cast::<ENUM_SERVICE_STATUS_PROCESSW>(),
                returned as usize,
            )
        };
        for item in rows {
            services.push(row(
                &manager,
                buffer.text(item.lpServiceName)?,
                buffer.text(item.lpDisplayName)?,
                item.ServiceStatusProcess,
                snapshot,
            ));
        }
        if ok != 0 {
            services.sort_by(|a, b| (!a.is_failed(), &a.name).cmp(&(!b.is_failed(), &b.name)));
            services.dedup_by(|a, b| a.name.eq_ignore_ascii_case(&b.name));
            return Ok(ServiceList {
                error: None,
                services,
            });
        }
        if returned == 0 || resume == previous {
            return Err(io::Error::other("Windows 服务列表分页未前进"));
        }
    }
    Err(io::Error::other("Windows 服务列表过大，请重试"))
}

// Serialize controls for one local service, including a cancelled RPC still finishing on its worker.
struct Running(String);
fn running() -> &'static std::sync::Mutex<std::collections::HashSet<String>> {
    static ACTIVE: std::sync::OnceLock<std::sync::Mutex<std::collections::HashSet<String>>> =
        std::sync::OnceLock::new();
    ACTIVE.get_or_init(Default::default)
}
impl Running {
    fn claim(name: &str) -> io::Result<Self> {
        let key = name.to_lowercase();
        if !running()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(key.clone())
        {
            return Err(io::Error::other("此服务已有操作正在进行，请稍后重试"));
        }
        Ok(Self(key))
    }
}
impl Drop for Running {
    fn drop(&mut self) {
        running()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&self.0);
    }
}

struct CancelOnDrop(Arc<AtomicBool>);
impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
    }
}
struct Operation {
    cancelled: Arc<AtomicBool>,
    deadline: Instant,
}
impl Operation {
    fn check(&self) -> io::Result<()> {
        if self.cancelled.load(Ordering::Acquire) {
            return Err(io::Error::other("服务操作已取消"));
        }
        if Instant::now() >= self.deadline {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "等待服务切换状态超时，服务可能仍在处理请求，请刷新后检查",
            ));
        }
        Ok(())
    }
}
trait Control {
    fn status(&self) -> io::Result<SERVICE_STATUS_PROCESS>;
    fn start(&self) -> io::Result<()>;
    fn stop(&self) -> io::Result<()>;
}
impl Control for Handle {
    fn status(&self) -> io::Result<SERVICE_STATUS_PROCESS> {
        status(self)
    }
    fn start(&self) -> io::Result<()> {
        if unsafe { StartServiceW(self.0, 0, ptr::null()) } == 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(())
        }
    }
    fn stop(&self) -> io::Result<()> {
        let mut status = SERVICE_STATUS::default();
        if unsafe { ControlService(self.0, SERVICE_CONTROL_STOP, &mut status) } == 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(())
        }
    }
}
fn wait(control: &impl Control, target: u32, op: &Operation) -> io::Result<()> {
    let mut progress = (0, 0, Instant::now());
    loop {
        op.check()?;
        let status = control.status()?;
        if status.dwCurrentState == target {
            return Ok(());
        }
        if target == SERVICE_RUNNING && status.dwCurrentState == SERVICE_STOPPED {
            return Err(io::Error::other(
                failure(&status).unwrap_or_else(|| "服务在启动完成前退出".into()),
            ));
        }
        if (status.dwCurrentState, status.dwCheckPoint) != (progress.0, progress.1) {
            progress = (status.dwCurrentState, status.dwCheckPoint, Instant::now());
        } else if status.dwWaitHint > 0
            && progress.2.elapsed() > Duration::from_millis(u64::from(status.dwWaitHint.max(1000)))
        {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "服务切换状态没有进展，请刷新后检查",
            ));
        }
        std::thread::sleep(Duration::from_millis(u64::from(
            (status.dwWaitHint / 10).clamp(100, 1000),
        )));
    }
}
fn perform(
    control: &impl Control,
    action: ServiceAction,
    initial: u32,
    op: &Operation,
) -> io::Result<()> {
    op.check()?;
    if matches!(action, ServiceAction::Stop | ServiceAction::Restart) && initial != SERVICE_STOPPED
    {
        control.stop()?;
        wait(control, SERVICE_STOPPED, op)?;
    }
    if matches!(action, ServiceAction::Start | ServiceAction::Restart) {
        op.check()?; // A cancelled restart must never start the service after stopping it.
        control.start()?;
        wait(control, SERVICE_RUNNING, op)?;
    }
    Ok(())
}
fn execute(
    name: &str,
    expected: &Identity,
    action: ServiceAction,
    op: &Operation,
) -> io::Result<()> {
    op.check()?;
    let rights = match action {
        ServiceAction::Start => SERVICE_START,
        ServiceAction::Stop => SERVICE_STOP,
        ServiceAction::Restart => SERVICE_START,
        _ => return Err(io::Error::other("Windows 服务不支持此操作")),
    };
    let manager = Handle::manager(SC_MANAGER_CONNECT)?;
    let service = manager.service(name, SERVICE_QUERY_CONFIG | SERVICE_QUERY_STATUS | rights)?;
    let (identity, startup) = config(&service)?;
    if &identity != expected {
        return Err(io::Error::other("服务配置已改变，请刷新后重试"));
    }
    let current = service.status()?;
    let native = NativeService {
        display_name: name.into(),
        state: state(current.dwCurrentState),
        startup,
        identity: Some(identity),
        can_start: true,
        can_stop: current.dwControlsAccepted & SERVICE_ACCEPT_STOP != 0,
    };
    if let Some(reason) = native.unavailable(action) {
        return Err(io::Error::other(reason));
    }
    let control = if action == ServiceAction::Restart && current.dwCurrentState != SERVICE_STOPPED {
        manager.service(name, SERVICE_QUERY_STATUS | SERVICE_START | SERVICE_STOP)?
    } else {
        service
    };
    perform(&control, action, current.dwCurrentState, op)
}
pub(crate) async fn dispatch(
    name: String,
    expected: Identity,
    action: ServiceAction,
    timeout: Duration,
) -> io::Result<()> {
    let claim = Running::claim(&name)?;
    let cancelled = Arc::new(AtomicBool::new(false));
    let _guard = CancelOnDrop(cancelled.clone());
    let op = Operation {
        cancelled,
        deadline: Instant::now() + timeout,
    };
    tokio::task::spawn_blocking(move || {
        let _claim = claim;
        execute(&name, &expected, action, &op)
    })
    .await
    .map_err(io::Error::other)?
    .map_err(|error| {
        if error.raw_os_error() == Some(ERROR_ACCESS_DENIED as i32) {
            io::Error::new(
                io::ErrorKind::PermissionDenied,
                "没有操作此服务的权限，请使用有权限的账户运行 Shellmate",
            )
        } else if error.raw_os_error() == Some(ERROR_DEPENDENT_SERVICES_RUNNING as i32) {
            io::Error::other("有其他正在运行的服务依赖此服务，请先处理依赖关系后重试")
        } else {
            error
        }
    })
}

#[cfg(test)]
mod tests;
