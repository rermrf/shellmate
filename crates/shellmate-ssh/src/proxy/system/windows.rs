use super::{
    ResolvedProxy, RouteResult, SocketRoute, SshError, bypass, pac_routes, pac_target, proxy_route,
    windows_server,
};
use shellmate_core::ProxyKind;
use std::{
    collections::HashMap,
    ffi::c_void,
    ptr, slice,
    sync::{
        LazyLock, Mutex, PoisonError,
        atomic::{AtomicUsize, Ordering},
        mpsc,
    },
    time::Duration,
};
use windows_sys::Win32::{
    Foundation::{
        ERROR_FILE_NOT_FOUND, ERROR_INVALID_DATA, ERROR_IO_PENDING, ERROR_SUCCESS, GetLastError,
        GlobalFree,
    },
    Networking::WinHttp::*,
};

pub(super) fn platform(host: &str, port: u16, cancelled: &dyn Fn() -> bool) -> RouteResult {
    let mut config = WINHTTP_CURRENT_USER_IE_PROXY_CONFIG::default();
    if unsafe { WinHttpGetIEProxyConfigForCurrentUser(&mut config) } == 0 {
        let code = unsafe { GetLastError() };
        return if code == ERROR_FILE_NOT_FOUND {
            Ok(vec![SocketRoute::Direct])
        } else {
            Err(SshError::Proxy(format!(
                "无法读取系统代理设置（WinHTTP {code}）"
            )))
        };
    }
    // WinHTTP allocates these three strings individually with GlobalAlloc.
    let (exceptions, manual, pac) = unsafe {
        (
            take_setting(config.lpszProxyBypass),
            take_setting(config.lpszProxy),
            take_setting(config.lpszAutoConfigUrl),
        )
    };
    if bypass(host, port, &exceptions) {
        return Ok(vec![SocketRoute::Direct]);
    }
    if !manual.trim().is_empty() {
        let endpoint = windows_server(&manual).map_err(SshError::Proxy)?;
        return Ok(vec![SocketRoute::Proxy(ResolvedProxy::plain(endpoint))]);
    }
    if pac.is_empty() && config.fAutoDetect == 0 {
        return Ok(vec![SocketRoute::Direct]);
    }
    lookup(&pac_target(host, port)?, &pac, cancelled)
}

// Non-null strings supplied in WinHTTP structures are NUL-terminated UTF-16.
unsafe fn wide_string(value: *const u16) -> String {
    if value.is_null() {
        return String::new();
    }
    let mut len = 0;
    while unsafe { *value.add(len) } != 0 {
        len += 1;
    }
    String::from_utf16_lossy(unsafe { slice::from_raw_parts(value, len) })
}

unsafe fn take_setting(value: *mut u16) -> String {
    let string = unsafe { wide_string(value) };
    unsafe { GlobalFree(value.cast()) };
    string
}

struct Handle(*mut c_void);
impl Drop for Handle {
    fn drop(&mut self) {
        unsafe { WinHttpCloseHandle(self.0) };
    }
}

// WinHTTP can issue callbacks even after CloseHandle returns. Give it a
// numeric request ID rather than a pointer into a cancelled worker's stack.
static PENDING: LazyLock<Mutex<HashMap<usize, mpsc::Sender<u32>>>> =
    LazyLock::new(Default::default);
static NEXT_ID: AtomicUsize = AtomicUsize::new(1);

unsafe extern "system" fn completed(
    _: *mut c_void,
    id: usize,
    status: u32,
    info: *mut c_void,
    len: u32,
) {
    let code = match status {
        WINHTTP_CALLBACK_STATUS_GETPROXYFORURL_COMPLETE => ERROR_SUCCESS,
        WINHTTP_CALLBACK_STATUS_REQUEST_ERROR
            if !info.is_null() && len as usize >= size_of::<WINHTTP_ASYNC_RESULT>() =>
        unsafe { (*info.cast::<WINHTTP_ASYNC_RESULT>()).dwError },
        WINHTTP_CALLBACK_STATUS_REQUEST_ERROR => ERROR_INVALID_DATA,
        _ => return,
    };
    if let Some(sender) = PENDING
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .remove(&id)
    {
        let _ = sender.send(code);
    }
}

pub(super) fn lookup(target: &str, pac: &str, cancelled: &dyn Fn() -> bool) -> RouteResult {
    let session = unsafe {
        WinHttpOpen(
            ptr::null(),
            WINHTTP_ACCESS_TYPE_NO_PROXY,
            ptr::null(),
            ptr::null(),
            WINHTTP_FLAG_ASYNC,
        )
    };
    if session.is_null() {
        return Err(native_error(unsafe { GetLastError() }));
    }
    let session = Handle(session);
    let mut resolver = ptr::null_mut();
    let code = unsafe { WinHttpCreateProxyResolver(session.0, &mut resolver) };
    if code != ERROR_SUCCESS {
        return Err(native_error(code));
    }
    let resolver = Handle(resolver);
    let previous = unsafe {
        WinHttpSetStatusCallback(
            resolver.0,
            Some(completed),
            WINHTTP_CALLBACK_FLAG_GETPROXYFORURL_COMPLETE | WINHTTP_CALLBACK_FLAG_REQUEST_ERROR,
            0,
        )
    };
    if previous.is_some_and(|f| f as usize == usize::MAX) {
        return Err(native_error(unsafe { GetLastError() }));
    }

    let wide = |s: &str| s.encode_utf16().chain(Some(0)).collect::<Vec<_>>();
    let target = wide(target);
    let url = wide(pac);
    let mut options = WINHTTP_AUTOPROXY_OPTIONS::default();
    if pac.is_empty() {
        options.dwFlags = WINHTTP_AUTOPROXY_AUTO_DETECT;
        options.dwAutoDetectFlags = WINHTTP_AUTO_DETECT_TYPE_DHCP | WINHTTP_AUTO_DETECT_TYPE_DNS_A;
    } else {
        options.dwFlags = WINHTTP_AUTOPROXY_CONFIG_URL;
        options.lpszAutoConfigUrl = url.as_ptr();
    }
    let (sender, receiver) = mpsc::channel();
    let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    PENDING
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .insert(id, sender);
    let code = unsafe { WinHttpGetProxyForUrlEx(resolver.0, target.as_ptr(), &options, id) };
    let result = if code == ERROR_IO_PENDING {
        loop {
            if cancelled() {
                break Err(SshError::Proxy("已取消系统代理查询".into()));
            }
            match receiver.recv_timeout(Duration::from_millis(100)) {
                Ok(code) => break Ok(code),
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    break Err(SshError::Proxy("系统代理查询已中断".into()));
                }
            }
        }
    } else {
        Ok(code)
    };
    PENDING
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .remove(&id);
    match result? {
        ERROR_SUCCESS => proxy_result(&resolver),
        ERROR_WINHTTP_AUTODETECTION_FAILED if pac.is_empty() => Ok(vec![SocketRoute::Direct]),
        code => Err(native_error(code)),
    }
}

fn native_error(code: u32) -> SshError {
    match code {
        ERROR_WINHTTP_TIMEOUT
        | ERROR_WINHTTP_CANNOT_CONNECT
        | ERROR_WINHTTP_CONNECTION_ERROR
        | ERROR_WINHTTP_NAME_NOT_RESOLVED
        | ERROR_WINHTTP_UNABLE_TO_DOWNLOAD_SCRIPT => {
            SshError::ProxyUnavailable(format!("无法下载系统 PAC 脚本（WinHTTP {code}）"))
        }
        ERROR_WINHTTP_BAD_AUTO_PROXY_SCRIPT => {
            SshError::Proxy("系统 PAC 脚本执行失败，请检查 FindProxyForURL".into())
        }
        ERROR_WINHTTP_UNRECOGNIZED_SCHEME => {
            SshError::Proxy("Windows PAC 地址需使用 HTTP 或 HTTPS".into())
        }
        _ => SshError::Proxy(format!("系统 PAC 查询失败（WinHTTP {code}）")),
    }
}

fn proxy_result(resolver: &Handle) -> RouteResult {
    let mut result = WINHTTP_PROXY_RESULT::default();
    let code = unsafe { WinHttpGetProxyResult(resolver.0, &mut result) };
    if code != ERROR_SUCCESS {
        return Err(native_error(code));
    }
    let entries = if result.pEntries.is_null() {
        &[][..]
    } else {
        unsafe { slice::from_raw_parts(result.pEntries, result.cEntries as usize) }
    };
    let routes = decode(entries);
    unsafe { WinHttpFreeProxyResult(&mut result) };
    routes
}

fn decode(entries: &[WINHTTP_PROXY_RESULT_ENTRY]) -> RouteResult {
    let mut routes = Vec::new();
    for entry in entries {
        if entry.fProxy == 0 {
            routes.push(SocketRoute::Direct);
            continue;
        }
        let kind = match entry.ProxyScheme {
            WINHTTP_INTERNET_SCHEME_HTTP => ProxyKind::HttpConnect,
            WINHTTP_INTERNET_SCHEME_SOCKS => ProxyKind::Socks5,
            // HTTPS here is TLS to the proxy itself.
            _ => continue,
        };
        let host = unsafe { wide_string(entry.pwszProxy) };
        routes.push(proxy_route(kind, host, entry.ProxyPort)?);
    }
    pac_routes(routes)
}
