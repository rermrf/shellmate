//! Real SSH sessions over TCP proxies, including an SSH jump after the proxy.
use crate::support::{Env, Recorder, ServerOptions, TestServer, lock};
use shellmate_core::{AuthMethod, ProxyConfig, ProxyEndpoint, ProxyKind, PtyDims, TerminalBackend};
use shellmate_ssh::{Connection, Route, Secret, SshHost};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
};

async fn proxy(kind: ProxyKind, destination: u16) -> (ProxyConfig, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = ProxyEndpoint {
        kind,
        host: "127.0.0.1".into(),
        port: listener.local_addr().unwrap().port(),
    };
    let task = tokio::spawn(async move {
        let (mut client, _) = listener.accept().await.unwrap();
        match kind {
            ProxyKind::HttpConnect => {
                let mut header = Vec::new();
                while !header.ends_with(b"\r\n\r\n") {
                    header.push(client.read_u8().await.unwrap());
                }
                assert!(
                    String::from_utf8(header)
                        .unwrap()
                        .starts_with(&format!("CONNECT proxy-resolved.invalid:{destination} "))
                );
                client.write_all(b"HTTP/1.1 200 OK\r\n\r\n").await.unwrap();
            }
            ProxyKind::Socks5 => {
                let mut greeting = [0; 3];
                client.read_exact(&mut greeting).await.unwrap();
                assert_eq!(greeting, [5, 1, 0]);
                client.write_all(&[5, 0]).await.unwrap();
                let mut head = [0; 5];
                client.read_exact(&mut head).await.unwrap();
                assert_eq!(&head[..4], &[5, 1, 0, 3]);
                let mut host = vec![0; head[4] as usize];
                client.read_exact(&mut host).await.unwrap();
                assert_eq!(host, b"proxy-resolved.invalid");
                assert_eq!(client.read_u16().await.unwrap(), destination);
                client
                    .write_all(&[5, 0, 0, 1, 127, 0, 0, 1, 0, 0])
                    .await
                    .unwrap();
            }
        }
        let mut target = TcpStream::connect(("127.0.0.1", destination))
            .await
            .unwrap();
        let _ = tokio::io::copy_bidirectional(&mut client, &mut target).await;
    });
    (ProxyConfig::Custom { endpoint }, task)
}
fn host(name: &str, port: u16) -> SshHost {
    SshHost::new(name, port, "alice", AuthMethod::Password).with_password(Secret::new("secret"))
}

#[tokio::test]
async fn real_shell_through_each_proxy_with_and_without_jump() {
    tokio::time::timeout(std::time::Duration::from_secs(20), async {
        for kind in [ProxyKind::Socks5, ProxyKind::HttpConnect] {
            for with_jump in [false, true] {
                let target = TestServer::start(ServerOptions::default()).await;
                let jump = TestServer::start(ServerOptions {
                    forwarding: true,
                    ..Default::default()
                })
                .await;
                let first = if with_jump { jump.port } else { target.port };
                let (policy, task) = proxy(kind, first).await;
                let mut route = if with_jump {
                    Route::direct(host("127.0.0.1", target.port))
                        .via(host("proxy-resolved.invalid", jump.port))
                } else {
                    Route::direct(host("proxy-resolved.invalid", target.port))
                };
                let env = Env::new();
                let mut options = env.trusting();
                if with_jump {
                    route.proxy = policy;
                    options.default_proxy = ProxyConfig::Custom {
                        endpoint: ProxyEndpoint {
                            kind,
                            host: "127.0.0.1".into(),
                            port: 1,
                        },
                    };
                } else {
                    route.proxy = ProxyConfig::Inherit;
                    options.default_proxy = policy;
                }
                let connection = Connection::connect(route, options).await.unwrap();
                assert!(
                    connection.peer_addr().is_none(),
                    "proxy address is not the target address"
                );
                let latency = connection.watch_latency();
                let mut readings = latency.subscribe();
                tokio::time::timeout(std::time::Duration::from_secs(3), readings.wait_for(Option::is_some)).await.unwrap().unwrap();
                assert!(latency.current().is_some(), "measure the complete proxy/jump path");
                assert_eq!(*lock(&target.state.session_channels), 0, "RTT does not execute a command");
                let (recorder, sink) = Recorder::sink();
                let dims = PtyDims::default();
                let mut shell = connection.open_shell(dims).await.unwrap().start(sink, dims);
                recorder.wait_for_text("fixture ready").await;
                shell.write(b"proxy shell works").unwrap();
                recorder.wait_for_text("proxy shell works").await;
                assert_eq!(*lock(&target.state.connections), 1);
                if with_jump {
                    assert_eq!(lock(&jump.state.forwards).len(), 1);
                }
                connection.disconnect().await;
                task.abort();
            }
        }
    })
    .await
    .unwrap();
}
#[tokio::test]
async fn failed_and_stalled_proxy_never_connect_directly() {
    let target = TestServer::start(ServerOptions::default()).await;
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let mut route = Route::direct(host("127.0.0.1", target.port));
    route.proxy = ProxyConfig::Custom {
        endpoint: ProxyEndpoint {
            kind: ProxyKind::Socks5,
            host: "127.0.0.1".into(),
            port,
        },
    };
    let env = Env::new();
    let mut options = env.trusting();
    options.connect_timeout = std::time::Duration::from_millis(80);
    let error = Connection::connect(route.clone(), options.clone())
        .await
        .err()
        .unwrap();
    assert!(error.to_string().contains("超时"));
    assert!(matches!(
        error,
        shellmate_ssh::SshError::ProxyUnavailable(_)
    ));
    assert_eq!(*lock(&target.state.connections), 0);
    drop(listener);
    assert!(matches!(
        Connection::connect(route, options).await,
        Err(shellmate_ssh::SshError::ProxyUnavailable(_))
    ));
    assert_eq!(*lock(&target.state.connections), 0);
}
#[tokio::test]
async fn explicit_direct_ignores_default_proxy() {
    let target = TestServer::start(ServerOptions::default()).await;
    let env = Env::new();
    let mut options = env.trusting();
    options.default_proxy = ProxyConfig::Custom {
        endpoint: ProxyEndpoint {
            kind: ProxyKind::Socks5,
            host: "127.0.0.1".into(),
            port: 1,
        },
    };
    let connection = Connection::connect(Route::direct(host("127.0.0.1", target.port)), options)
        .await
        .unwrap();
    assert!(connection.peer_addr().is_some());
    connection.disconnect().await;
}

#[tokio::test]
async fn cancelling_connection_closes_a_pending_proxy_handshake() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut route = Route::direct(host("unresolved.invalid", 22));
    route.proxy = ProxyConfig::Custom {
        endpoint: ProxyEndpoint {
            kind: ProxyKind::Socks5,
            host: "127.0.0.1".into(),
            port: listener.local_addr().unwrap().port(),
        },
    };
    let env = Env::new();
    let connecting = tokio::spawn(Connection::connect(route, env.trusting()));
    let (mut socket, _) = listener.accept().await.unwrap();
    let mut greeting = [0; 3];
    socket.read_exact(&mut greeting).await.unwrap();
    assert_eq!(greeting, [5, 1, 0]);
    connecting.abort();
    let _ = connecting.await;
    let mut byte = [0];
    assert_eq!(
        tokio::time::timeout(std::time::Duration::from_secs(2), socket.read(&mut byte))
            .await
            .unwrap()
            .unwrap(),
        0
    );
}
