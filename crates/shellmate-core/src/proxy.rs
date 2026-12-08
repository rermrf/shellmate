//! SSH transport policy. Saved settings contain addresses only, never credentials.
use serde::{Deserialize, Serialize};

/// Network proxy used before the first SSH hop.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case", deny_unknown_fields)]
pub enum ProxyConfig {
    /// Follow the application's default SSH policy.
    #[default]
    Inherit,
    /// Open a socket directly, ignoring system and environment proxies.
    Direct,
    /// Resolve system/environment settings at connection time.
    System,
    /// An explicitly configured endpoint.
    Custom { endpoint: ProxyEndpoint },
}

/// Supported TCP tunnel protocols.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProxyKind {
    Socks5,
    HttpConnect,
}

impl ProxyKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Socks5 => "SOCKS5",
            Self::HttpConnect => "HTTP CONNECT",
        }
    }
}

/// An unauthenticated proxy endpoint. Password-bearing URLs are never stored here.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProxyEndpoint {
    pub kind: ProxyKind,
    pub host: String,
    pub port: u16,
}

impl ProxyEndpoint {
    pub fn validate(&self) -> Result<(), String> {
        if self.host.is_empty()
            || self.host.chars().any(|c| {
                c.is_whitespace()
                    || c.is_control()
                    || matches!(c, '/' | '@' | '?' | '#' | '[' | ']')
            })
        {
            return Err("代理地址应填写域名或 IP，不含协议、路径或用户名密码".into());
        }
        if self.host.contains(':') && self.host.parse::<std::net::Ipv6Addr>().is_err() {
            return Err("代理地址与端口请分别填写".into());
        }
        if self.port == 0 {
            return Err("代理端口应为 1–65535 之间的数字".into());
        }
        Ok(())
    }
    pub fn authority(&self) -> String {
        authority(&self.host, self.port)
    }
    pub fn label(&self) -> String {
        format!("{} {}", self.kind.label(), self.authority())
    }
}

/// Brackets IPv6 literals for CONNECT and display.
pub fn authority(host: &str, port: u16) -> String {
    if host.contains(':') {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    }
}

impl ProxyConfig {
    pub fn validate(&self) -> Result<(), String> {
        if let Self::Custom { endpoint } = self {
            endpoint.validate()?;
        }
        Ok(())
    }
    /// Resolve host inheritance without silently accepting a recursive default.
    pub fn effective<'a>(&'a self, default: &'a Self) -> Result<&'a Self, String> {
        let chosen = if matches!(self, Self::Inherit) {
            default
        } else {
            self
        };
        if matches!(chosen, Self::Inherit) {
            return Err("应用默认 SSH 代理不能设置为跟随应用".into());
        }
        chosen.validate()?;
        Ok(chosen)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn explicit_direct_overrides_system_and_custom_defaults() {
        assert_eq!(
            ProxyConfig::Direct.effective(&ProxyConfig::System).unwrap(),
            &ProxyConfig::Direct
        );
        assert_eq!(
            ProxyConfig::Inherit
                .effective(&ProxyConfig::System)
                .unwrap(),
            &ProxyConfig::System
        );
        assert!(
            ProxyConfig::Inherit
                .effective(&ProxyConfig::Inherit)
                .is_err()
        );
    }
    #[test]
    fn validates_endpoints_without_accepting_credentials_or_header_injection() {
        for host in [
            "",
            "http://localhost",
            "u:p@host",
            "h\r\nX: bad",
            "localhost:1080",
            "[::1]",
        ] {
            assert!(
                ProxyEndpoint {
                    kind: ProxyKind::Socks5,
                    host: host.into(),
                    port: 1080
                }
                .validate()
                .is_err()
            );
        }
        let endpoint = ProxyEndpoint {
            kind: ProxyKind::HttpConnect,
            host: "::1".into(),
            port: 8080,
        };
        assert!(endpoint.validate().is_ok());
        assert_eq!(endpoint.authority(), "[::1]:8080");
    }
}
