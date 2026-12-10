use super::{ResolvedProxy, SocketRoute};
use crate::SshError;
#[cfg(any(target_os = "macos", windows, test))]
use shellmate_core::{ProxyEndpoint, ProxyKind};

#[cfg(target_os = "macos")]
mod macos;
#[cfg(all(test, any(target_os = "macos", windows)))]
mod native_tests;
#[cfg(windows)]
mod windows;
#[cfg(target_os = "macos")]
use macos::platform;
#[cfg(windows)]
use windows::platform;

type RouteResult = Result<Vec<SocketRoute>, SshError>;

pub(super) async fn resolve(host: &str, port: u16) -> RouteResult {
    let host = host.to_owned();
    let (send, receive) = tokio::sync::oneshot::channel();
    // Dropping the receiver (timeout, watchdog or user cancellation) also
    // tells the native worker to unschedule its PAC source / close its resolver.
    tokio::task::spawn_blocking(move || {
        if send.is_closed() {
            return;
        }
        let routes = resolve_with(
            &host,
            port,
            |name| std::env::var(name).ok(),
            |host, port| platform(host, port, &|| send.is_closed()),
        );
        let _ = send.send(routes);
    });
    receive
        .await
        .map_err(|_| SshError::Proxy("读取系统代理失败".into()))?
}

fn resolve_with(
    host: &str,
    port: u16,
    env: impl Fn(&str) -> Option<String>,
    platform: impl FnOnce(&str, u16) -> RouteResult,
) -> RouteResult {
    let read = |lower, upper| {
        env(lower)
            .filter(|v| !v.trim().is_empty())
            .or_else(|| env(upper).filter(|v| !v.trim().is_empty()))
    };
    if read("no_proxy", "NO_PROXY").is_some_and(|rules| bypass(host, port, &rules)) {
        return Ok(vec![SocketRoute::Direct]);
    }
    for (lower, upper) in [
        ("all_proxy", "ALL_PROXY"),
        ("https_proxy", "HTTPS_PROXY"),
        ("http_proxy", "HTTP_PROXY"),
    ] {
        if let Some(value) = read(lower, upper) {
            let proxy = ResolvedProxy::from_url(value.trim()).map_err(SshError::Proxy)?;
            return Ok(vec![SocketRoute::Proxy(proxy)]);
        }
    }
    platform(host, port)
}

#[cfg(any(target_os = "macos", windows, test))]
fn pac_target(host: &str, port: u16) -> Result<String, SshError> {
    let name = host
        .parse::<std::net::Ipv6Addr>()
        .map(url::Host::Ipv6)
        .or_else(|_| url::Host::parse(host))
        .map_err(|_| SshError::Proxy("PAC 查询的 SSH 主机地址无效".into()))?;
    if port == 0 {
        return Err(SshError::Proxy("PAC 查询的 SSH 端口无效".into()));
    }
    Ok(format!("https://{name}:{port}/"))
}

#[cfg(any(target_os = "macos", windows))]
fn proxy_route(kind: ProxyKind, host: String, port: u16) -> Result<SocketRoute, SshError> {
    let host = match host.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
        Some(ip) if ip.parse::<std::net::Ipv6Addr>().is_ok() => ip.to_owned(),
        _ => host,
    };
    let endpoint = ProxyEndpoint { kind, host, port };
    endpoint.validate().map_err(SshError::Proxy)?;
    Ok(SocketRoute::Proxy(ResolvedProxy::plain(endpoint)))
}

#[cfg(any(target_os = "macos", windows))]
fn pac_routes(routes: Vec<SocketRoute>) -> RouteResult {
    if routes.is_empty() {
        Err(SshError::Proxy("PAC 没有返回可用的代理或 DIRECT".into()))
    } else {
        Ok(routes)
    }
}

#[cfg(not(any(target_os = "macos", windows)))]
fn platform(_host: &str, _port: u16, _cancelled: &dyn Fn() -> bool) -> RouteResult {
    Ok(vec![SocketRoute::Direct])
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

#[cfg(any(windows, test))]
fn windows_server(value: &str) -> Result<ProxyEndpoint, String> {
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
    Ok(ResolvedProxy::from_url(&value)?.endpoint)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn pac_query_uses_first_hop_authority_and_preserves_the_ssh_port() {
        assert_eq!(
            pac_target("bastion.example", 2222).unwrap(),
            "https://bastion.example:2222/"
        );
        assert_eq!(
            pac_target("2001:db8::1", 443).unwrap(),
            "https://[2001:db8::1]:443/"
        );
        for host in ["user@host", "host/path", "host#fragment", "bad\r\nhost", ""] {
            assert!(pac_target(host, 22).is_err(), "{host:?}");
        }
    }
    #[test]
    fn environment_priority_and_bypass_do_not_use_live_environment() {
        let env = |key: &str| match key {
            "ALL_PROXY" => Some("socks5://127.0.0.1:1080".into()),
            "HTTPS_PROXY" => Some("http://127.0.0.1:8080".into()),
            "NO_PROXY" => Some(".internal,10.0.0.0/8".into()),
            _ => None,
        };
        for host in ["db.internal", "10.1.2.3"] {
            let routes = resolve_with(host, 22, env, |_, _| panic!("bypassed")).unwrap();
            assert!(matches!(routes.as_slice(), [SocketRoute::Direct]));
        }
        let routes = resolve_with("public.example", 22, env, |_, _| panic!("env wins")).unwrap();
        assert!(
            matches!(routes.as_slice(), [SocketRoute::Proxy(proxy)] if proxy.endpoint.kind == ProxyKind::Socks5)
        );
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
            assert!(!error.to_string().contains("secret"));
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
                .kind,
            ProxyKind::Socks5
        );
        assert_eq!(windows_server("localhost:8080").unwrap().port, 8080);
        assert!(windows_server("ftp=localhost:21").is_err());
    }
}
