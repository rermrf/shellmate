use super::ResolvedProxy;
use shellmate_core::ProxyEndpoint;
#[cfg(any(target_os = "macos", windows, test))]
use shellmate_core::ProxyKind;

pub(super) fn resolve(host: &str, port: u16) -> Result<Option<ResolvedProxy>, String> {
    resolve_with(host, port, |name| std::env::var(name).ok(), platform)
}

fn resolve_with(
    host: &str,
    port: u16,
    env: impl Fn(&str) -> Option<String>,
    platform: impl FnOnce(&str, u16) -> Result<Option<ProxyEndpoint>, String>,
) -> Result<Option<ResolvedProxy>, String> {
    let read = |lower, upper| {
        env(lower)
            .filter(|v| !v.trim().is_empty())
            .or_else(|| env(upper).filter(|v| !v.trim().is_empty()))
    };
    if read("no_proxy", "NO_PROXY").is_some_and(|rules| bypass(host, port, &rules)) {
        return Ok(None);
    }
    for (lower, upper) in [
        ("all_proxy", "ALL_PROXY"),
        ("https_proxy", "HTTPS_PROXY"),
        ("http_proxy", "HTTP_PROXY"),
    ] {
        if let Some(value) = read(lower, upper) {
            return ResolvedProxy::from_url(value.trim()).map(Some);
        }
    }
    platform(host, port).map(|p| p.map(ResolvedProxy::plain))
}

/// Domain suffixes, IP literals, CIDR, wildcard patterns and Windows <local>.
fn bypass(host: &str, port: u16, rules: &str) -> bool {
    let host = host
        .trim_matches(['[', ']'])
        .trim_end_matches('.')
        .to_ascii_lowercase();
    rules
        .split([',', ';'])
        .map(str::trim)
        .filter(|r| !r.is_empty())
        .any(|rule| {
            let rule = rule.to_ascii_lowercase();
            if rule == "<local>" {
                return !host.contains('.') && !host.contains(':');
            }
            if let Ok(network) = rule.parse::<ipnet::IpNet>() {
                return host
                    .parse::<std::net::IpAddr>()
                    .is_ok_and(|ip| network.contains(&ip));
            }
            let rule = if rule.starts_with('[') {
                if let Some((name, suffix)) = rule.split_once(']') {
                    if !suffix.is_empty()
                        && suffix.strip_prefix(':').and_then(|v| v.parse::<u16>().ok())
                            != Some(port)
                    {
                        return false;
                    }
                    name.trim_start_matches('[')
                } else {
                    return false;
                }
            } else if rule.matches(':').count() == 1 {
                let (name, suffix) = rule.rsplit_once(':').unwrap();
                if suffix.parse::<u16>().ok() != Some(port) {
                    return false;
                }
                name
            } else {
                rule.as_str()
            };
            let rule = rule.trim_start_matches('.').trim_end_matches('.');
            if rule.contains('*') || rule.contains('?') {
                return wildcard(rule.as_bytes(), host.as_bytes());
            }
            host == rule
                || (host.ends_with(rule)
                    && host
                        .as_bytes()
                        .get(host.len().saturating_sub(rule.len() + 1))
                        == Some(&b'.'))
        })
}
fn wildcard(pattern: &[u8], text: &[u8]) -> bool {
    let (mut p, mut t, mut star) = (0, 0, None);
    while t < text.len() {
        if pattern.get(p) == Some(&b'*') {
            star = Some((p, t));
            p += 1;
        } else if pattern.get(p).is_some_and(|c| *c == b'?' || *c == text[t]) {
            p += 1;
            t += 1;
        } else if let Some((s, n)) = star {
            t = n + 1;
            p = s + 1;
            star = Some((s, t));
        } else {
            return false;
        }
    }
    pattern[p..].iter().all(|c| *c == b'*')
}

#[cfg(target_os = "macos")]
fn platform(host: &str, port: u16) -> Result<Option<ProxyEndpoint>, String> {
    use system_configuration::{
        core_foundation::{
            array::CFArray,
            base::{CFType, TCFType},
            dictionary::CFDictionary,
            number::CFNumber,
            string::CFString,
        },
        dynamic_store::SCDynamicStoreBuilder,
    };
    let store = SCDynamicStoreBuilder::new("Shellmate SSH proxy")
        .build()
        .ok_or("无法读取系统网络代理")?;
    let Some(map) = store.get_proxies() else {
        return Ok(None);
    };
    fn number(map: &CFDictionary<CFString, CFType>, key: &str) -> i64 {
        map.find(CFString::new(key))
            .and_then(|v| v.downcast::<CFNumber>())
            .and_then(|v| v.to_i64())
            .unwrap_or(0)
    }
    fn string(map: &CFDictionary<CFString, CFType>, key: &str) -> Option<String> {
        map.find(CFString::new(key))
            .and_then(|v| v.downcast::<CFString>())
            .map(|v| v.to_string())
    }
    // The untyped CFArray owns each element while it is retained and type-checked below.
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
        || (number(&map, "ExcludeSimpleHostnames") == 1 && bypass(host, port, "<local>"))
    {
        return Ok(None);
    }
    for (prefix, kind) in [
        ("SOCKS", ProxyKind::Socks5),
        ("HTTPS", ProxyKind::HttpConnect),
        ("HTTP", ProxyKind::HttpConnect),
    ] {
        if number(&map, &format!("{prefix}Enable")) != 1 {
            continue;
        }
        let endpoint = ProxyEndpoint {
            kind,
            host: string(&map, &format!("{prefix}Proxy")).ok_or("系统代理缺少地址")?,
            port: u16::try_from(number(&map, &format!("{prefix}Port")))
                .map_err(|_| "系统代理端口无效")?,
        };
        endpoint.validate()?;
        return Ok(Some(endpoint));
    }
    if number(&map, "ProxyAutoConfigEnable") == 1 || number(&map, "ProxyAutoDiscoveryEnable") == 1 {
        return Err("SSH 暂不支持系统 PAC／自动发现，请指定 SOCKS5 或 HTTP CONNECT 代理".into());
    }
    Ok(None)
}

#[cfg(windows)]
fn platform(host: &str, port: u16) -> Result<Option<ProxyEndpoint>, String> {
    let settings = match windows_registry::CURRENT_USER
        .open(r"Software\Microsoft\Windows\CurrentVersion\Internet Settings")
    {
        Ok(settings) => settings,
        Err(error) => return Err(format!("无法读取系统代理设置：{error}")),
    };
    if bypass(
        host,
        port,
        &settings.get_string("ProxyOverride").unwrap_or_default(),
    ) {
        return Ok(None);
    }
    if settings.get_u32("ProxyEnable").unwrap_or(0) == 0 {
        if settings
            .get_string("AutoConfigURL")
            .is_ok_and(|v| !v.is_empty())
        {
            return Err("SSH 暂不支持系统 PAC，请指定 SOCKS5 或 HTTP CONNECT 代理".into());
        }
        return Ok(None);
    }
    windows_server(
        &settings
            .get_string("ProxyServer")
            .map_err(|_| "系统代理缺少地址")?,
    )
}
#[cfg(any(windows, test))]
fn windows_server(value: &str) -> Result<Option<ProxyEndpoint>, String> {
    let (address, kind) = if value.contains('=') {
        ["socks", "https", "http"]
            .into_iter()
            .find_map(|wanted| {
                value
                    .split(';')
                    .filter_map(|entry| entry.split_once('='))
                    .find(|(key, _)| key.trim().eq_ignore_ascii_case(wanted))
                    .map(|(_, addr)| {
                        (
                            addr.trim(),
                            if wanted == "socks" {
                                ProxyKind::Socks5
                            } else {
                                ProxyKind::HttpConnect
                            },
                        )
                    })
            })
            .ok_or("系统代理没有可用于 SSH 的 SOCKS／HTTP 地址")?
    } else {
        (value.trim(), ProxyKind::HttpConnect)
    };
    let value = if address.contains("://") {
        address.to_string()
    } else {
        format!(
            "{}://{address}",
            if kind == ProxyKind::Socks5 {
                "socks5"
            } else {
                "http"
            }
        )
    };
    Ok(Some(ResolvedProxy::from_url(&value)?.endpoint))
}
#[cfg(not(any(target_os = "macos", windows)))]
fn platform(_host: &str, _port: u16) -> Result<Option<ProxyEndpoint>, String> {
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn environment_priority_and_bypass_do_not_use_live_environment() {
        let env = |key: &str| match key {
            "ALL_PROXY" => Some("socks5://127.0.0.1:1080".into()),
            "HTTPS_PROXY" => Some("http://127.0.0.1:8080".into()),
            "NO_PROXY" => Some(".internal,10.0.0.0/8".into()),
            _ => None,
        };
        assert!(
            resolve_with("db.internal", 22, env, |_, _| panic!("bypassed"))
                .unwrap()
                .is_none()
        );
        assert!(
            resolve_with("10.1.2.3", 22, env, |_, _| panic!("bypassed"))
                .unwrap()
                .is_none()
        );
        let proxy = resolve_with("public.example", 22, env, |_, _| panic!("env wins"))
            .unwrap()
            .unwrap();
        assert_eq!(proxy.endpoint.kind, ProxyKind::Socks5);
    }
    #[test]
    fn invalid_or_unsupported_environment_proxy_fails_closed() {
        for value in [
            "bad",
            "https://localhost:8080",
            "socks4://localhost:1080",
            "http://u:secret@proxy/path",
        ] {
            let error = resolve_with(
                "h",
                22,
                |k| (k == "ALL_PROXY").then(|| value.into()),
                |_, _| panic!("no fallback"),
            )
            .unwrap_err();
            assert!(!error.contains("secret"));
        }
        let proxy = ResolvedProxy::from_url("http://user:p%40ss@localhost:8080").unwrap();
        assert!(!format!("{proxy:?}").contains("p@ss"));
        assert_eq!(proxy.credentials.unwrap().1.expose(), "p@ss");
    }
    #[test]
    fn bypass_rules_and_windows_protocol_selection() {
        for (host, rules, expected) in [
            ("a.example.com", ".example.com", true),
            ("notexample.com", "example.com", false),
            ("::1", "[::1]", true),
            ("fe80::1", "fe80::/10", true),
            ("local", "<local>", true),
            ("a.corp", "*.corp", true),
            ("remote", "*", true),
            ("target", "target:22", true),
            ("target", "target:80", false),
            ("::1", "[::1]:22", true),
            ("::1", "[::1]:80", false),
        ] {
            assert_eq!(bypass(host, 22, rules), expected, "{host} {rules}");
        }
        assert_eq!(
            windows_server("http=localhost:8080;socks=[::1]:1080")
                .unwrap()
                .unwrap()
                .kind,
            ProxyKind::Socks5
        );
        assert_eq!(
            windows_server("localhost:8080").unwrap().unwrap().port,
            8080
        );
        assert!(windows_server("ftp=localhost:21").is_err());
    }
}
