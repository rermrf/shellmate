use super::{RouteResult, SocketRoute, SshError, bypass, pac_routes, pac_target, proxy_route};
use shellmate_core::ProxyKind;
use std::{cell::Cell, ffi::c_void, ptr, time::Duration};
use system_configuration::{
    core_foundation::{
        array::{CFArray, CFArrayRef},
        base::{CFIndex, CFType, TCFType},
        dictionary::CFDictionary,
        error::{CFError, CFErrorRef},
        number::CFNumber,
        runloop::{
            CFRunLoop, CFRunLoopRunResult, CFRunLoopSource, CFRunLoopSourceInvalidate,
            CFRunLoopSourceRef,
        },
        string::{CFString, CFStringRef},
        url::{CFURL, CFURLCreateWithString, CFURLRef},
    },
    dynamic_store::SCDynamicStoreBuilder,
};

type Dictionary = CFDictionary<CFString, CFType>;

pub(super) fn platform(host: &str, port: u16, cancelled: &dyn Fn() -> bool) -> RouteResult {
    let store = SCDynamicStoreBuilder::new("Shellmate SSH proxy")
        .build()
        .ok_or_else(|| SshError::Proxy("无法读取系统网络代理".into()))?;
    match store.get_proxies() {
        Some(settings) => resolve_settings(&settings, host, port, cancelled),
        None => Ok(vec![SocketRoute::Direct]),
    }
}

fn number(map: &Dictionary, key: &str) -> i64 {
    map.find(CFString::new(key))
        .and_then(|v| v.downcast::<CFNumber>())
        .and_then(|v| v.to_i64())
        .unwrap_or(0)
}

fn string(map: &Dictionary, key: &str) -> Option<String> {
    map.find(CFString::new(key))
        .and_then(|v| v.downcast::<CFString>())
        .map(|v| v.to_string())
}

pub(super) fn resolve_settings(
    map: &Dictionary,
    host: &str,
    port: u16,
    cancelled: &dyn Fn() -> bool,
) -> RouteResult {
    let exceptions = map
        .find(CFString::new("ExceptionsList"))
        .and_then(|v| v.downcast::<CFArray>())
        .map(|values| {
            values
                .iter()
                .filter_map(|v| unsafe { CFType::wrap_under_get_rule(*v) }.downcast::<CFString>())
                .map(|v| v.to_string())
                .collect::<Vec<_>>()
                .join(",")
        })
        .unwrap_or_default();
    if bypass(host, port, &exceptions)
        || (number(map, "ExcludeSimpleHostnames") == 1 && bypass(host, port, "<local>"))
    {
        return Ok(vec![SocketRoute::Direct]);
    }
    for (prefix, kind) in [
        ("SOCKS", ProxyKind::Socks5),
        ("HTTPS", ProxyKind::HttpConnect),
        ("HTTP", ProxyKind::HttpConnect),
    ] {
        if number(map, &format!("{prefix}Enable")) == 1 {
            let name = string(map, &format!("{prefix}Proxy"))
                .ok_or_else(|| SshError::Proxy("系统代理缺少地址".into()))?;
            let port = u16::try_from(number(map, &format!("{prefix}Port")))
                .map_err(|_| SshError::Proxy("系统代理端口无效".into()))?;
            return Ok(vec![proxy_route(kind, name, port)?]);
        }
    }
    let discovery = number(map, "ProxyAutoDiscoveryEnable") == 1;
    if !discovery && number(map, "ProxyAutoConfigEnable") != 1 {
        return Ok(vec![SocketRoute::Direct]);
    }
    // configd populates the effective PAC URL from DHCP option 252 or the
    // network's DNS WPAD name. Evaluate that specific PAC, never the implicit
    // DIRECT appended to the outer list by CFNetworkCopyProxiesForURL.
    let target = cf_url(&pac_target(host, port)?)?;
    const DNS_WPAD: &str = "http://wpad/wpad.dat";
    if let Some(url) = string(map, "ProxyAutoConfigURLString").filter(|s| !s.is_empty()) {
        return evaluate(
            Pac::Url(cf_url(&url)?),
            &target,
            discovery && url == DNS_WPAD,
            cancelled,
        );
    }
    if let Some(script) = string(map, "ProxyAutoConfigJavaScript").filter(|s| !s.is_empty()) {
        return evaluate(
            Pac::Script(CFString::new(&script)),
            &target,
            false,
            cancelled,
        );
    }
    if discovery {
        return evaluate(Pac::Url(cf_url(DNS_WPAD)?), &target, true, cancelled);
    }
    Err(SshError::Proxy("系统 PAC 缺少脚本地址".into()))
}

fn cf_url(value: &str) -> Result<CFURL, SshError> {
    url::Url::parse(value).map_err(|_| SshError::Proxy("系统 PAC URL 无效".into()))?;
    let string = CFString::new(value);
    let url = unsafe {
        CFURLCreateWithString(ptr::null_mut(), string.as_concrete_TypeRef(), ptr::null())
    };
    if url.is_null() {
        Err(SshError::Proxy("系统 PAC URL 无效".into()))
    } else {
        Ok(unsafe { CFURL::wrap_under_create_rule(url) })
    }
}

enum Pac {
    Url(CFURL),
    Script(CFString),
}

// CFStreamClientContext from CFStream.h. The three optional callbacks are
// null because the context lives on the thread running this private run loop.
#[repr(C)]
struct ClientContext {
    version: CFIndex,
    info: *mut c_void,
    retain: Option<unsafe extern "C" fn(*const c_void) -> *const c_void>,
    release: Option<unsafe extern "C" fn(*const c_void)>,
    copy_description: Option<unsafe extern "C" fn(*const c_void) -> CFStringRef>,
}
type Callback = unsafe extern "C" fn(*mut c_void, CFArrayRef, CFErrorRef);

#[link(name = "CFNetwork", kind = "framework")]
unsafe extern "C" {
    fn CFNetworkExecuteProxyAutoConfigurationURL(
        url: CFURLRef,
        target: CFURLRef,
        callback: Callback,
        context: *mut ClientContext,
    ) -> CFRunLoopSourceRef;
    fn CFNetworkExecuteProxyAutoConfigurationScript(
        script: CFStringRef,
        target: CFURLRef,
        callback: Callback,
        context: *mut ClientContext,
    ) -> CFRunLoopSourceRef;
}

struct Evaluation {
    result: Cell<Option<RouteResult>>,
    dns_discovery: bool,
}

unsafe extern "C" fn completed(info: *mut c_void, proxies: CFArrayRef, error: CFErrorRef) {
    // CFNetwork invokes this on the loop where the source is scheduled.
    let state = unsafe { &*info.cast::<Evaluation>() };
    let routes = if !error.is_null() {
        let error = unsafe { CFError::wrap_under_get_rule(error) };
        let domain = error.domain().to_string();
        let code = error.code();
        let network_error = matches!(
            domain.as_str(),
            "kCFErrorDomainCFNetwork" | "NSURLErrorDomain"
        );
        let message = format!("系统 PAC 下载或执行失败（{domain} {code}）");
        if state.dns_discovery && network_error && matches!(code, 1 | -1003) {
            Ok(vec![SocketRoute::Direct]) // DNS did not publish a WPAD host on this network.
        } else if network_error && matches!(code, 1 | -1001 | -1003 | -1004 | -1005 | -1006 | -1009)
        {
            Err(SshError::ProxyUnavailable(message))
        } else {
            Err(SshError::Proxy(message))
        }
    } else if proxies.is_null() {
        Err(SshError::Proxy("系统 PAC 没有返回结果".into()))
    } else {
        // CFProxySupport.h specifies an ordered array of proxy dictionaries.
        let proxies: CFArray<Dictionary> = unsafe { CFArray::wrap_under_get_rule(proxies) };
        decode(&proxies)
    };
    state.result.set(Some(routes));
}

fn decode(proxies: &CFArray<Dictionary>) -> RouteResult {
    let mut routes = Vec::new();
    for proxy in proxies.iter() {
        let kind = match string(&proxy, "kCFProxyTypeKey").as_deref() {
            Some("kCFProxyTypeNone") => {
                routes.push(SocketRoute::Direct);
                continue;
            }
            // CFNetwork calls the CONNECT proxy for an HTTPS target "HTTPS".
            Some("kCFProxyTypeHTTP" | "kCFProxyTypeHTTPS") => ProxyKind::HttpConnect,
            Some("kCFProxyTypeSOCKS") => ProxyKind::Socks5,
            _ => continue,
        };
        let host = string(&proxy, "kCFProxyHostNameKey")
            .ok_or_else(|| SshError::Proxy("PAC 代理缺少地址".into()))?;
        let port = u16::try_from(number(&proxy, "kCFProxyPortNumberKey"))
            .map_err(|_| SshError::Proxy("PAC 代理端口无效".into()))?;
        routes.push(proxy_route(kind, host, port)?);
    }
    pac_routes(routes)
}

fn evaluate(
    pac: Pac,
    target: &CFURL,
    dns_discovery: bool,
    cancelled: &dyn Fn() -> bool,
) -> RouteResult {
    let state = Evaluation {
        result: Cell::new(None),
        dns_discovery,
    };
    let mut context = ClientContext {
        version: 0,
        info: ptr::from_ref(&state).cast_mut().cast(),
        retain: None,
        release: None,
        copy_description: None,
    };
    let target = target.as_concrete_TypeRef();
    let source = unsafe {
        match &pac {
            Pac::Url(url) => CFNetworkExecuteProxyAutoConfigurationURL(
                url.as_concrete_TypeRef(),
                target,
                completed,
                &mut context,
            ),
            Pac::Script(script) => CFNetworkExecuteProxyAutoConfigurationScript(
                script.as_concrete_TypeRef(),
                target,
                completed,
                &mut context,
            ),
        }
    };
    if source.is_null() {
        return Err(SshError::Proxy("无法启动系统 PAC 解析".into()));
    }
    let source = unsafe { CFRunLoopSource::wrap_under_create_rule(source) };
    let run_loop = CFRunLoop::get_current();
    let mode = CFString::from_static_string("Shellmate SSH PAC");
    run_loop.add_source(&source, mode.as_concrete_TypeRef());
    let result = loop {
        if cancelled() {
            break Err(SshError::Proxy("已取消系统代理查询".into()));
        }
        let status =
            CFRunLoop::run_in_mode(mode.as_concrete_TypeRef(), Duration::from_millis(100), true);
        if let Some(result) = state.result.take() {
            break result;
        }
        if status == CFRunLoopRunResult::Finished {
            break Err(SshError::Proxy("系统 PAC 查询结束时没有返回结果".into()));
        }
    };
    // No callback can run after this worker leaves the loop. Invalidation
    // also stops an outstanding download when the connection is cancelled.
    unsafe { CFRunLoopSourceInvalidate(source.as_concrete_TypeRef()) };
    run_loop.remove_source(&source, mode.as_concrete_TypeRef());
    result
}
