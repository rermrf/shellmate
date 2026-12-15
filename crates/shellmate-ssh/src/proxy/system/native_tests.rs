//! Exercise the platform PAC engine with a loopback PAC server, without
//! changing the machine's network settings or relying on a WPAD network.
use super::*;
use crate::{ConnectOptions, NoInteraction, proxy::open_socket};
use std::{
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::TcpListener,
};

#[cfg(target_os = "macos")]
fn native(
    pac: &str,
    host: &str,
    port: u16,
    discovered: bool,
    cancelled: &dyn Fn() -> bool,
) -> RouteResult {
    use system_configuration::core_foundation::{
        base::TCFType, dictionary::CFDictionary, number::CFNumber, string::CFString,
    };
    let settings = CFDictionary::from_CFType_pairs(&[
        (
            CFString::new("ProxyAutoConfigEnable"),
            CFNumber::from(1).as_CFType(),
        ),
        (
            CFString::new("ProxyAutoDiscoveryEnable"),
            CFNumber::from(i32::from(discovered)).as_CFType(),
        ),
        (
            CFString::new("ProxyAutoConfigURLString"),
            CFString::new(pac).as_CFType(),
        ),
    ]);
    macos::resolve_settings(&settings, host, port, cancelled)
}

#[cfg(windows)]
fn native(pac: &str, host: &str, port: u16, _: bool, cancelled: &dyn Fn() -> bool) -> RouteResult {
    windows::lookup(&pac_target(host, port)?, pac, cancelled)
}

async fn serve_pac(script: String) -> (String, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/proxy.pac", listener.local_addr().unwrap());
    let task = tokio::spawn(async move {
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/x-ns-proxy-autoconfig\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{script}",
            script.len()
        );
        while let Ok((socket, _)) = listener.accept().await {
            let mut stream = BufReader::new(socket);
            let mut line = String::new();
            while let Ok(n) = stream.read_line(&mut line).await {
                if n == 0 || line == "\r\n" {
                    break;
                }
                line.clear();
            }
            let _ = stream.get_mut().write_all(response.as_bytes()).await;
        }
    });
    (url, task)
}

async fn lookup(pac: &str, host: &'static str, port: u16, discovered: bool) -> RouteResult {
    let url = pac.to_owned();
    tokio::task::spawn_blocking(move || {
        let deadline = Instant::now() + Duration::from_secs(8);
        native(&url, host, port, discovered, &|| Instant::now() >= deadline)
    })
    .await
    .unwrap()
}

#[tokio::test]
async fn native_pac_selects_by_first_hop_and_opens_the_listed_backup_proxy() {
    let unavailable = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let first = unavailable.local_addr().unwrap();
    let backup = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let second = backup.local_addr().unwrap();
    let script = format!(
        r#"function FindProxyForURL(url, host) {{
        if (host === "bastion.example.test" && url === "https://bastion.example.test:2222/") return "PROXY {first}; PROXY {second}";
        if (host === "socks.example.test") return "SOCKS 127.0.0.1:1080; DIRECT";
        return "DIRECT";
    }}"#
    );
    let (url, web) = serve_pac(script).await;
    let direct = lookup(&url, "target.example.test", 22, false)
        .await
        .unwrap();
    assert!(matches!(direct.as_slice(), [SocketRoute::Direct]));
    let socks = lookup(&url, "socks.example.test", 22, false).await.unwrap();
    assert!(
        matches!(socks.as_slice(), [SocketRoute::Proxy(p), SocketRoute::Direct]
        if p.endpoint.kind == ProxyKind::Socks5 && p.endpoint.port == 1080)
    );
    let routes = lookup(&url, "bastion.example.test", 2222, true)
        .await
        .unwrap();
    assert!(
        matches!(routes.as_slice(), [SocketRoute::Proxy(a), SocketRoute::Proxy(b)]
        if a.endpoint.port == first.port() && b.endpoint.port == second.port())
    );
    let server = tokio::spawn(async move {
        // Both endpoints are up. Only a transport-level failure on the first
        // one should cause a second CONNECT, before any SSH exchange.
        for (listener, response) in [
            (unavailable, "HTTP/1.1 502 Unavailable\r\n\r\n"),
            (backup, "HTTP/1.1 200 OK\r\n\r\nSSH-2.0-fixture\r\n"),
        ] {
            let (socket, _) = listener.accept().await.unwrap();
            let mut stream = BufReader::new(socket);
            let mut line = String::new();
            stream.read_line(&mut line).await.unwrap();
            assert_eq!(line, "CONNECT bastion.example.test:2222 HTTP/1.1\r\n");
            loop {
                line.clear();
                assert!(stream.read_line(&mut line).await.unwrap() > 0);
                if line == "\r\n" {
                    break;
                }
            }
            stream
                .get_mut()
                .write_all(response.as_bytes())
                .await
                .unwrap();
        }
    });
    let options = ConnectOptions::new(Arc::new(NoInteraction), Arc::new(NoInteraction));
    let (mut stream, peer) = open_socket(&routes, "bastion.example.test", 2222, &options)
        .await
        .unwrap();
    assert!(peer.is_none());
    let mut banner = String::new();
    stream.read_to_string(&mut banner).await.unwrap();
    assert_eq!(banner, "SSH-2.0-fixture\r\n");
    server.await.unwrap();
    web.abort();
}

#[tokio::test]
async fn invalid_or_unsupported_native_pac_does_not_authorize_direct() {
    for script in [
        "this is not JavaScript",
        "function FindProxyForURL() { return 'UNKNOWN invalid:123'; }",
    ] {
        let (url, web) = serve_pac(script.into()).await;
        assert!(
            lookup(&url, "bastion.example.test", 22, false)
                .await
                .is_err(),
            "{script}"
        );
        web.abort();
    }
}

#[tokio::test]
async fn pending_native_pac_can_be_cancelled_during_download() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/slow.pac", listener.local_addr().unwrap());
    let (send, receive) = tokio::sync::oneshot::channel();
    let worker = tokio::task::spawn_blocking(move || {
        let deadline = Instant::now() + Duration::from_secs(8);
        let result = native(&url, "target.example.test", 22, false, &|| {
            send.is_closed() || Instant::now() >= deadline
        });
        let _ = send.send(result);
    });
    let (_pending_download, _) = tokio::time::timeout(Duration::from_secs(5), listener.accept())
        .await
        .unwrap()
        .unwrap();
    drop(receive);
    tokio::time::timeout(Duration::from_secs(2), worker)
        .await
        .unwrap()
        .unwrap();
}
