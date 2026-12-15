//! SSH transport policy for the first hop of a route.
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
    /// Local command whose standard input and output carry SSH packets.
    Command { command: String },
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
    pub fn command(&self) -> Option<&str> {
        match self {
            Self::Command { command } => Some(command),
            _ => None,
        }
    }

    /// A local command belongs to the hop whose placeholders it expands. A
    /// ProxyJump target may reach its first jump through that jump's command.
    pub fn for_route(hosts: &[crate::Host]) -> Result<Self, String> {
        let Some((first, rest)) = hosts.split_first() else {
            return Err("没有可连接的主机".into());
        };
        let target = rest.last().unwrap_or(first);
        if target.protocol != crate::Protocol::Ssh {
            return Ok(Self::Direct);
        }
        if rest.iter().any(|host| host.proxy.command().is_some()) {
            return Err("ProxyCommand 只能用于 SSH 路径的第一站，请检查跳板机配置".into());
        }
        if !rest.is_empty() && first.proxy.command().is_some() {
            if !matches!(target.proxy, Self::Inherit | Self::Direct) {
                return Err("第一台跳板机使用 ProxyCommand，无法同时使用目标主机的网络代理".into());
            }
            return Ok(first.proxy.clone());
        }
        Ok(target.proxy.clone())
    }

    pub fn validate(&self) -> Result<(), String> {
        if let Self::Command { command } = self
            && (command.trim().is_empty() || command.contains(['\0', '\r', '\n']))
        {
            return Err("ProxyCommand 应填写一行本机命令".into());
        }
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
