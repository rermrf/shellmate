//! First-hop transport selection, including ordered routes returned by a system PAC.
mod system;
use crate::{ConnectEvent, ConnectOptions, SshError};
use base64::Engine as _;
use shellmate_core::{ProxyConfig, ProxyEndpoint, ProxyKind, Secret};
use std::net::{IpAddr, SocketAddr};
use std::time::Duration;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
};

#[derive(Clone, Debug)]
pub(crate) struct ResolvedProxy {
    pub endpoint: ProxyEndpoint,
    // Only read from the process environment; never saved or included in diagnostics.
    credentials: Option<(Secret, Secret)>,
}

impl ResolvedProxy {
    fn plain(endpoint: ProxyEndpoint) -> Self {
        Self {
            endpoint,
            credentials: None,
        }
    }
    fn from_url(value: &str) -> Result<Self, String> {
        let url = url::Url::parse(value).map_err(|_| "系统代理 URL 无效".to_string())?;
        let kind = match url.scheme() {
            "socks5" | "socks5h" => ProxyKind::Socks5,
            "http" => ProxyKind::HttpConnect,
            _ => return Err("SSH 系统代理仅支持 socks5://、socks5h:// 和 http://".into()),
        };
        if !matches!(url.path(), "" | "/") || url.query().is_some() || url.fragment().is_some() {
            return Err("系统代理 URL 不能包含路径、查询或片段".into());
        }
        let host = url
            .host_str()
            .ok_or("系统代理缺少地址")?
            .trim_start_matches('[')
            .trim_end_matches(']')
            .to_string();
        let endpoint = ProxyEndpoint {
            kind,
            host,
            port: url
                .port()
                .unwrap_or(if kind == ProxyKind::Socks5 { 1080 } else { 80 }),
        };
        endpoint.validate()?;
        let decode = |v: &str| {
            percent_encoding::percent_decode_str(v)
                .decode_utf8()
                .map(|v| Secret::new(v.into_owned()))
                .map_err(|_| "代理认证信息编码无效".to_string())
        };
        let credentials = if !url.username().is_empty() || url.password().is_some() {
            Some((
                decode(url.username())?,
                decode(url.password().unwrap_or_default())?,
            ))
        } else {
            None
        };
        Ok(Self {
            endpoint,
            credentials,
        })
    }
}

#[derive(Debug)]
pub(crate) enum SocketRoute {
    Direct,
    Proxy(ResolvedProxy),
}

pub(crate) enum FirstHop {
    Sockets(Vec<SocketRoute>),
    Command(String),
}

pub(crate) async fn resolve(
    config: &ProxyConfig,
    host: &str,
    port: u16,
    timeout: Duration,
) -> Result<FirstHop, SshError> {
    match config {
        ProxyConfig::Direct => Ok(FirstHop::Sockets(vec![SocketRoute::Direct])),
        ProxyConfig::Command { command } => Ok(FirstHop::Command(command.clone())),
        ProxyConfig::Custom { endpoint } => {
            endpoint.validate().map_err(SshError::Proxy)?;
            Ok(FirstHop::Sockets(vec![SocketRoute::Proxy(
                ResolvedProxy::plain(endpoint.clone()),
            )]))
        }
        ProxyConfig::Inherit => Err(SshError::Proxy("尚未解析默认代理".into())),
        ProxyConfig::System => tokio::time::timeout(timeout, system::resolve(host, port))
            .await
            .map_err(|_| SshError::ProxyUnavailable("查找系统代理超时".into()))?
            .map(FirstHop::Sockets),
    }
}

/// Only transport failures advance to another PAC candidate. The caller begins
/// SSH key verification and authentication after this function has finished.
pub(crate) async fn open_socket(
    routes: &[SocketRoute],
    host: &str,
    port: u16,
    options: &ConnectOptions,
) -> Result<(TcpStream, Option<SocketAddr>), SshError> {
    let mut last_error = None;
    for route in routes {
        let description = match route {
            SocketRoute::Proxy(proxy) => Some(proxy.endpoint.label()),
            SocketRoute::Direct if routes.len() > 1 => Some("DIRECT（直接连接）".into()),
            SocketRoute::Direct => None,
        };
        if let Some(description) = description {
            options.emit(ConnectEvent::ProxySelected { description });
        }
        let attempt = async {
            match route {
                SocketRoute::Proxy(proxy) => connect(proxy, host, port).await,
                SocketRoute::Direct => {
                    TcpStream::connect((host, port))
                        .await
                        .map_err(|err| SshError::Connect {
                            host: host.into(),
                            port,
                            reason: if err.kind() == std::io::ErrorKind::ConnectionRefused {
                                "连接被拒绝（端口未开放或服务未运行）".into()
                            } else {
                                err.to_string()
                            },
                        })
                }
            }
        };
        let error = match tokio::time::timeout(options.connect_timeout, attempt).await {
            Ok(Ok(stream)) => {
                let peer = match route {
                    SocketRoute::Direct => stream.peer_addr().ok(),
                    SocketRoute::Proxy(_) => None,
                };
                let _ = stream.set_nodelay(true);
                return Ok((stream, peer));
            }
            Ok(Err(error @ (SshError::ProxyUnavailable(_) | SshError::Connect { .. }))) => error,
            Ok(Err(error)) => return Err(error),
            Err(_) => match route {
                SocketRoute::Proxy(proxy) => SshError::ProxyUnavailable(format!(
                    "{}：连接或握手超时",
                    proxy.endpoint.label()
                )),
                SocketRoute::Direct => SshError::ConnectTimeout {
                    host: host.into(),
                    port,
                    secs: options.connect_timeout.as_secs(),
                },
            },
        };
        last_error = Some(error);
    }
    Err(last_error.unwrap_or_else(|| SshError::Proxy("系统没有返回可用的 SSH 代理路线".into())))
}

pub(crate) async fn connect(
    proxy: &ResolvedProxy,
    host: &str,
    port: u16,
) -> Result<TcpStream, SshError> {
    if host.is_empty()
        || host
            .chars()
            .any(|c| c.is_control() || c.is_whitespace() || matches!(c, '/' | '@' | '[' | ']'))
    {
        return Err(SshError::Proxy("目标地址无效".into()));
    }
    let endpoint = &proxy.endpoint;
    let result = async {
        let mut stream = TcpStream::connect((endpoint.host.as_str(), endpoint.port)).await?;
        stream.set_nodelay(true)?;
        match endpoint.kind {
            ProxyKind::Socks5 => {
                socks5(&mut stream, host, port, proxy.credentials.as_ref()).await?
            }
            ProxyKind::HttpConnect => {
                http_connect(&mut stream, host, port, proxy.credentials.as_ref()).await?
            }
        }
        Ok::<_, std::io::Error>(stream)
    }
    .await;
    result.map_err(|e| {
        let message = format!("{}：{e}", endpoint.label());
        if matches!(
            e.kind(),
            std::io::ErrorKind::InvalidData
                | std::io::ErrorKind::InvalidInput
                | std::io::ErrorKind::PermissionDenied
        ) {
            SshError::Proxy(message)
        } else {
            SshError::ProxyUnavailable(message)
        }
    })
}

fn invalid(message: impl Into<String>) -> std::io::Error {
    std::io::Error::new(std::io::ErrorKind::InvalidData, message.into())
}

async fn socks5(
    stream: &mut TcpStream,
    host: &str,
    port: u16,
    auth: Option<&(Secret, Secret)>,
) -> std::io::Result<()> {
    stream
        .write_all(if auth.is_some() {
            &[5, 2, 0, 2]
        } else {
            &[5, 1, 0]
        })
        .await?;
    let mut reply = [0u8; 2];
    stream.read_exact(&mut reply).await?;
    if reply[0] != 5 {
        return Err(invalid("SOCKS5 版本无效"));
    }
    match reply[1] {
        0 => {}
        2 => {
            let (user, password) = auth.ok_or_else(|| {
                invalid("代理要求用户名密码；可选择系统代理并通过 ALL_PROXY 配置认证信息")
            })?;
            let (user, password) = (user.expose().as_bytes(), password.expose().as_bytes());
            if user.is_empty() || user.len() > 255 || password.is_empty() || password.len() > 255 {
                return Err(invalid("SOCKS5 用户名和密码须为 1–255 字节"));
            }
            let mut request = zeroize::Zeroizing::new(vec![1, user.len() as u8]);
            request.extend_from_slice(user);
            request.push(password.len() as u8);
            request.extend_from_slice(password);
            stream.write_all(&request).await?;
            stream.read_exact(&mut reply).await?;
            if reply != [1, 0] {
                return Err(invalid("代理认证失败"));
            }
        }
        _ => return Err(invalid("代理拒绝了认证方式")),
    }
    let mut request = vec![5, 1, 0];
    match host.parse::<IpAddr>() {
        Ok(IpAddr::V4(ip)) => {
            request.push(1);
            request.extend_from_slice(&ip.octets());
        }
        Ok(IpAddr::V6(ip)) => {
            request.push(4);
            request.extend_from_slice(&ip.octets());
        }
        Err(_) => {
            let host = url::Host::parse(host)
                .map_err(|_| invalid("目标域名无效"))?
                .to_string();
            if host.len() > 255 {
                return Err(invalid("目标域名过长"));
            }
            request.extend_from_slice(&[3, host.len() as u8]);
            request.extend_from_slice(host.as_bytes());
        }
    }
    request.extend_from_slice(&port.to_be_bytes());
    stream.write_all(&request).await?;
    let mut head = [0; 4];
    stream.read_exact(&mut head).await?;
    if head[0] != 5 || head[2] != 0 {
        return Err(invalid("SOCKS5 响应无效"));
    }
    if (3..=6).contains(&head[1]) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::ConnectionRefused,
            match head[1] {
                3 => "代理无法访问目标网络",
                4 => "代理无法访问目标主机",
                5 => "目标拒绝连接",
                _ => "代理连接超时",
            },
        ));
    }
    if head[1] != 0 {
        return Err(invalid(match head[1] {
            2 => "代理规则拒绝连接",
            _ => "代理无法建立隧道",
        }));
    }
    let len = match head[3] {
        1 => 4,
        4 => 16,
        3 => stream.read_u8().await? as usize,
        _ => return Err(invalid("SOCKS5 地址类型无效")),
    };
    let mut bound = vec![0; len + 2];
    stream.read_exact(&mut bound).await?;
    Ok(())
}

async fn http_connect(
    stream: &mut TcpStream,
    host: &str,
    port: u16,
    auth: Option<&(Secret, Secret)>,
) -> std::io::Result<()> {
    let authority = shellmate_core::proxy::authority(host, port);
    let mut request = zeroize::Zeroizing::new(format!(
        "CONNECT {authority} HTTP/1.1\r\nHost: {authority}\r\n"
    ));
    if let Some((user, password)) = auth {
        if user.expose().contains(':') {
            return Err(invalid("HTTP 代理用户名不能包含冒号"));
        }
        let credentials =
            zeroize::Zeroizing::new(format!("{}:{}", user.expose(), password.expose()));
        let encoded = zeroize::Zeroizing::new(
            base64::engine::general_purpose::STANDARD.encode(credentials.as_bytes()),
        );
        request.push_str("Proxy-Authorization: Basic ");
        request.push_str(&encoded);
        request.push_str("\r\n");
    }
    request.push_str("\r\n");
    stream.write_all(request.as_bytes()).await?;
    // Read only the header, preserving SSH bytes coalesced with the CONNECT response.
    let mut header = Vec::new();
    loop {
        if header.len() >= 16 * 1024 {
            return Err(invalid("HTTP 代理响应头过长"));
        }
        header.push(stream.read_u8().await?);
        if header.ends_with(b"\r\n\r\n") {
            break;
        }
    }
    let line = std::str::from_utf8(&header)
        .map_err(|_| invalid("HTTP 代理响应无效"))?
        .split("\r\n")
        .next()
        .unwrap_or("");
    let mut fields = line.split_whitespace();
    if !matches!(fields.next(), Some("HTTP/1.0" | "HTTP/1.1")) {
        return Err(invalid("HTTP 代理响应无效"));
    }
    let status = fields
        .next()
        .filter(|s| s.len() == 3)
        .and_then(|s| s.parse::<u16>().ok())
        .ok_or_else(|| invalid("HTTP 代理状态码无效"))?;
    if (500..600).contains(&status) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::ConnectionRefused,
            format!("HTTP 代理暂时不可用（{status}）"),
        ));
    }
    if !(200..300).contains(&status) {
        return Err(invalid(if status == 407 {
            "代理要求认证或认证失败；系统代理模式可通过 ALL_PROXY 配置认证信息".into()
        } else {
            format!("HTTP CONNECT 被拒绝（{status}）")
        }));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::net::TcpListener;
    async fn listener(kind: ProxyKind) -> (TcpListener, ResolvedProxy) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let proxy = ResolvedProxy::plain(ProxyEndpoint {
            kind,
            host: "127.0.0.1".into(),
            port: listener.local_addr().unwrap().port(),
        });
        (listener, proxy)
    }

    #[tokio::test]
    async fn pac_tries_direct_only_if_listed_and_the_proxy_is_unavailable() {
        let options = ConnectOptions::new(
            std::sync::Arc::new(crate::NoInteraction),
            std::sync::Arc::new(crate::NoInteraction),
        );
        for (status, lists_direct, connects) in
            [(502, false, false), (407, true, false), (502, true, true)]
        {
            let target = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let (listener, proxy) = listener(ProxyKind::HttpConnect).await;
            let server = tokio::spawn(async move {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut request = Vec::new();
                while !request.ends_with(b"\r\n\r\n") {
                    request.push(socket.read_u8().await.unwrap());
                }
                socket
                    .write_all(format!("HTTP/1.1 {status} Error\r\n\r\n").as_bytes())
                    .await
                    .unwrap();
            });
            let mut routes = vec![SocketRoute::Proxy(proxy)];
            if lists_direct {
                routes.push(SocketRoute::Direct);
            }
            let address = target.local_addr().unwrap();
            let result = open_socket(&routes, "127.0.0.1", address.port(), &options).await;
            if connects {
                assert_eq!(result.unwrap().1, Some(address));
            } else {
                assert!(result.is_err());
                assert!(
                    tokio::time::timeout(Duration::from_millis(50), target.accept())
                        .await
                        .is_err()
                );
            }
            server.await.unwrap();
        }
    }
    #[tokio::test]
    async fn http_connect_preserves_coalesced_ssh_banner_and_formats_ipv6() {
        let (listener, proxy) = listener(ProxyKind::HttpConnect).await;
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut request = Vec::new();
            while !request.ends_with(b"\r\n\r\n") {
                request.push(stream.read_u8().await.unwrap());
            }
            assert_eq!(
                String::from_utf8(request).unwrap(),
                "CONNECT [::1]:22 HTTP/1.1\r\nHost: [::1]:22\r\n\r\n"
            );
            stream
                .write_all(b"HTTP/1.1 200 Connection established\r\n\r\nSSH-2.0-fixture\r\n")
                .await
                .unwrap();
        });
        let mut stream = connect(&proxy, "::1", 22).await.unwrap();
        let mut banner = String::new();
        stream.read_to_string(&mut banner).await.unwrap();
        assert_eq!(banner, "SSH-2.0-fixture\r\n");
        server.await.unwrap();
    }
    #[tokio::test]
    async fn http_auth_is_sent_without_returning_credentials_in_errors() {
        let (listener, mut proxy) = listener(ProxyKind::HttpConnect).await;
        proxy.credentials = Some((Secret::new("user"), Secret::new("password")));
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut request = Vec::new();
            while !request.ends_with(b"\r\n\r\n") {
                request.push(stream.read_u8().await.unwrap());
            }
            assert!(
                String::from_utf8(request)
                    .unwrap()
                    .contains("Proxy-Authorization: Basic dXNlcjpwYXNzd29yZA==\r\n")
            );
            stream
                .write_all(b"HTTP/1.1 407 user password\r\n\r\n")
                .await
                .unwrap();
        });
        let error = connect(&proxy, "target.invalid", 22)
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains("认证"));
        assert!(!error.contains("password"));
        server.await.unwrap();
    }
    #[tokio::test]
    async fn http_rejects_redirects_malformed_and_oversized_headers() {
        for response in [
            b"HTTP/1.1 302 redirect\r\n\r\n".to_vec(),
            b"broken 200\r\n\r\n".to_vec(),
            vec![b'x'; 16384],
        ] {
            let (listener, proxy) = listener(ProxyKind::HttpConnect).await;
            let server = tokio::spawn(async move {
                let (mut stream, _) = listener.accept().await.unwrap();
                let mut request = Vec::new();
                while !request.ends_with(b"\r\n\r\n") {
                    request.push(stream.read_u8().await.unwrap());
                }
                stream.write_all(&response).await.unwrap();
            });
            assert!(connect(&proxy, "target.invalid", 22).await.is_err());
            server.await.unwrap();
        }
    }
    #[tokio::test]
    async fn socks_auth_and_remote_dns_preserve_following_data() {
        let (listener, mut proxy) = listener(ProxyKind::Socks5).await;
        proxy.credentials = Some((Secret::new("user"), Secret::new("pass")));
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut greeting = [0; 4];
            stream.read_exact(&mut greeting).await.unwrap();
            assert_eq!(greeting, [5, 2, 0, 2]);
            stream.write_all(&[5, 2]).await.unwrap();
            let mut auth = [0; 11];
            stream.read_exact(&mut auth).await.unwrap();
            assert_eq!(&auth, b"\x01\x04user\x04pass");
            stream.write_all(&[1, 0]).await.unwrap();
            let mut head = [0; 5];
            stream.read_exact(&mut head).await.unwrap();
            assert_eq!(&head[..4], &[5, 1, 0, 3]);
            let mut name = vec![0; head[4] as usize];
            stream.read_exact(&mut name).await.unwrap();
            assert_eq!(name, b"unresolved.invalid");
            assert_eq!(stream.read_u16().await.unwrap(), 2222);
            stream
                .write_all(b"\x05\x00\x00\x01\x7f\x00\x00\x01\x12\x34SSH")
                .await
                .unwrap();
        });
        let mut stream = connect(&proxy, "unresolved.invalid", 2222).await.unwrap();
        let mut data = String::new();
        stream.read_to_string(&mut data).await.unwrap();
        assert_eq!(data, "SSH");
        server.await.unwrap();
    }
    #[tokio::test]
    async fn socks_ipv6_request_and_proxy_refusal() {
        let (listener, proxy) = listener(ProxyKind::Socks5).await;
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut greeting = [0; 3];
            stream.read_exact(&mut greeting).await.unwrap();
            assert_eq!(greeting, [5, 1, 0]);
            stream.write_all(&[5, 0]).await.unwrap();
            let mut request = [0; 22];
            stream.read_exact(&mut request).await.unwrap();
            assert_eq!(&request[..4], &[5, 1, 0, 4]);
            assert_eq!(&request[4..20], &std::net::Ipv6Addr::LOCALHOST.octets());
            stream.write_all(&[5, 5, 0, 1]).await.unwrap();
        });
        let error = connect(&proxy, "::1", 22).await.unwrap_err().to_string();
        assert!(error.contains("拒绝连接"));
        server.await.unwrap();
    }
}
