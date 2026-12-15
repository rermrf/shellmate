//! Opening the subsystem and letting go of it.

use shellmate_core::AuthMethod;
use shellmate_sftp::{SftpError, SftpSession};
use shellmate_ssh::{Connection, Route, Secret, SshHost};

use crate::fixture::Fixture;
use crate::support::{Env, ServerOptions, TestServer, eventually, lock};

#[tokio::test]
async fn a_server_without_sftp_refuses_the_subsystem_with_a_clear_message() {
    let server = TestServer::start(ServerOptions::default()).await;
    let env = Env::new();
    let host =
        SshHost::new("127.0.0.1", server.port, "alice", AuthMethod::Password).with_password(Secret::new("secret"));
    let connection = Connection::connect(Route::direct(host), env.trusting()).await.unwrap();
    let error = match SftpSession::open(&connection).await {
        Err(error) => error,
        Ok(_) => panic!("the server has no sftp subsystem"),
    };
    assert!(matches!(error, SftpError::Ssh(_)), "{error:?}");
    assert_eq!(error.to_string(), "无法打开会话：服务器拒绝了「sftp」子系统请求");
    assert_eq!(*lock(&server.state.subsystem_requests), ["sftp"]);
    // The connection is fine, the shell still works.
    assert!(!connection.is_closed());
}

#[tokio::test]
async fn the_connection_closes_when_the_session_and_the_connection_are_dropped() {
    let fx = Fixture::default().await;
    let (session, connection, server) = (fx.session, fx.connection, fx.server);
    let weak = connection.downgrade();
    assert!(session.list("/").await.is_ok());
    drop(connection);
    assert!(weak.upgrade().is_some(), "the SFTP channel keeps the connection up");
    assert_eq!(*lock(&server.state.open_connections), 1);
    drop(session);
    eventually("the connection to close with its last channel", || {
        (*lock(&server.state.open_connections) == 0).then_some(())
    })
    .await;
    eventually("the weak handle to go dead", || weak.upgrade().is_none().then_some(())).await;
}

#[tokio::test]
async fn two_sessions_share_one_connection() {
    let fx = Fixture::default().await;
    fx.file("/shared.txt", "both see this", 0o644);
    let second = SftpSession::open(&fx.connection).await.unwrap();
    assert_eq!(second.open_text("/shared.txt").await.unwrap().text, "both see this");
    assert_eq!(fx.session.list("/").await.unwrap().len(), 2, "home and shared.txt");
    assert_eq!(*lock(&fx.server.state.connections), 1, "one TCP connection");
}

#[tokio::test]
async fn imported_proxy_command_carries_shell_sftp_and_forwarding_on_one_transport() {
    use shellmate_core::{PtyDims, TerminalBackend, candidates, parse_ssh_config, plan_import};
    use shellmate_ssh::HostSecrets;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use crate::fixture::runner;
    use crate::support::{EchoServer, Recorder};

    let env = Env::new();
    let root = env.dir.path();
    std::fs::create_dir_all(root.join("home/tester")).unwrap();
    std::fs::write(root.join("example.txt"), "through the command").unwrap();
    let server = TestServer::start(ServerOptions {
        subsystems: vec![("sftp", runner(root.into(), Default::default(), Default::default()))],
        forwarding: true,
        ..Default::default()
    }).await;
    let helper = root.join("local proxy.sh");
    std::fs::write(&helper, format!(
        "printf '%s\\n' \"$@\" > \"$0.args\"\necho $$ > \"$0.pid\"\nexec nc 127.0.0.1 {}\n", server.port
    )).unwrap();
    let config = format!("Host home-cf\nHostName remote.invalid\nUser alice\n\
        ProxyCommand /bin/sh \"{}\" access ssh --hostname %h %n %r %p %%\n", helper.display());
    let rows = candidates(&parse_ssh_config(&config, None), &[]);
    let plan = plan_import(&rows, &rows, &[], None);
    let route = Route::from_hosts(&plan.hosts, "me", |_| HostSecrets {
        password: Some(Secret::new("secret")), ..Default::default()
    }).unwrap();
    let connection = Connection::connect(route.clone(), env.trusting()).await.unwrap();
    let args = std::fs::read_to_string(root.join("local proxy.sh.args")).unwrap();
    assert_eq!(args, "access\nssh\n--hostname\nremote.invalid\nhome-cf\nalice\n22\n%\n");
    assert!(env.known_hosts_text().contains("remote.invalid"));
    assert!(connection.peer_addr().is_none());

    let (recorder, sink) = Recorder::sink();
    let dims = PtyDims::default();
    let mut shell = connection.open_shell(dims).await.unwrap().start(sink, dims);
    shell.write(b"shell over proxy\r").unwrap();
    recorder.wait_for_text("shell over proxy").await;
    let files = SftpSession::open(&connection).await.unwrap();
    assert_eq!(files.open_text("/example.txt").await.unwrap().text, "through the command");
    let echo = EchoServer::start().await;
    let mut forward = connection.open_direct_tcpip("127.0.0.1", echo.port, "127.0.0.1:0".parse().unwrap()).await.unwrap();
    forward.write_all(b"ping").await.unwrap();
    let mut reply = [0; 4];
    forward.read_exact(&mut reply).await.unwrap();
    assert_eq!(&reply, b"ping");
    assert_eq!(*lock(&server.state.connections), 1);
    connection.disconnect().await;
    // Even callers retaining a Connection or a panel must not retain its process after disconnect.
    let pid = std::fs::read_to_string(root.join("local proxy.sh.pid")).unwrap();
    let pid = pid.trim().parse::<i32>().unwrap();
    eventually("ProxyCommand to exit", || (unsafe { libc::kill(pid, 0) } == -1).then_some(())).await;
    let reconnected = Connection::connect(route, env.trusting()).await.unwrap();
    assert_eq!(reconnected.target().host_key_state, shellmate_core::FingerprintState::Known);
    assert_eq!(*lock(&server.state.connections), 2);
    reconnected.disconnect().await;
}
