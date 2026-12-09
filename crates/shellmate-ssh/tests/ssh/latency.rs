//! Protocol RTT uses the authenticated connection and never opens a shell/exec channel.
use std::time::Duration;

use crate::support::{Env, Recorder, ServerOptions, TestServer, eventually, lock};
use shellmate_core::{AuthMethod, PtyDims, TerminalBackend};
use shellmate_ssh::{Connection, LatencyMonitor, Route, Secret, SshHost};

fn host(server: &TestServer) -> SshHost {
    SshHost::new("127.0.0.1", server.port, "alice", AuthMethod::Password)
        .with_password(Secret::new("secret"))
}
async fn measured(monitor: &LatencyMonitor) {
    let mut changes = monitor.subscribe();
    tokio::time::timeout(Duration::from_secs(3), changes.wait_for(Option::is_some))
        .await
        .unwrap()
        .unwrap();
    assert!(monitor.current().is_some());
}

#[tokio::test]
async fn shared_sampler_needs_no_shell_and_disconnect_invalidates_old_generation() {
    let server = TestServer::start(ServerOptions::default()).await;
    let env = Env::new();
    let connection = Connection::connect(Route::direct(host(&server)), env.trusting())
        .await
        .unwrap();
    let first = connection.watch_latency();
    let second = connection.clone().watch_latency();
    measured(&first).await;
    let one = first.subscribe();
    let two = second.subscribe();
    assert!(
        one.same_channel(&two),
        "tabs share the transport's sample stream"
    );
    assert_eq!(*lock(&server.state.connections), 1);
    assert_eq!(*lock(&server.state.session_channels), 0);
    assert!(lock(&server.state.execs).is_empty());
    assert_eq!(first.current(), second.current());
    server.state.kill_connections();
    connection.closed().await;
    assert!(first.current().is_none());
    let replacement = Connection::connect(Route::direct(host(&server)), env.trusting())
        .await
        .unwrap();
    let fresh = replacement.watch_latency();
    assert!(!one.same_channel(&fresh.subscribe()));
    measured(&fresh).await;
    assert!(first.current().is_none());
    replacement.disconnect().await;
}

#[tokio::test]
async fn closing_last_observer_and_shell_releases_the_transport() {
    let server = TestServer::start(ServerOptions::default()).await;
    let env = Env::new();
    let connection = Connection::connect(Route::direct(host(&server)), env.trusting())
        .await
        .unwrap();
    let weak = connection.downgrade();
    let monitor = connection.watch_latency();
    let (recorder, sink) = Recorder::sink();
    let dims = PtyDims::default();
    let mut shell = connection.open_shell(dims).await.unwrap().start(sink, dims);
    recorder.wait_for_text("fixture ready").await;
    measured(&monitor).await;
    drop(connection);
    drop(monitor);
    shell.close();
    drop(shell);
    eventually("sampler and shell to release their connection", || {
        (weak.upgrade().is_none() && *lock(&server.state.open_connections) == 0).then_some(())
    })
    .await;
}

#[tokio::test]
async fn latency_round_trip_reaches_the_target_through_two_jump_hosts() {
    let first = TestServer::start(ServerOptions {
        forwarding: true,
        ..Default::default()
    })
    .await;
    let second = TestServer::start(ServerOptions {
        forwarding: true,
        ..Default::default()
    })
    .await;
    let target = TestServer::start(ServerOptions::default()).await;
    let env = Env::new();
    let route = Route::direct(host(&target))
        .via(host(&first))
        .via(host(&second));
    let connection = Connection::connect(route, env.trusting()).await.unwrap();
    let monitor = connection.watch_latency();
    measured(&monitor).await;
    for server in [&first, &second, &target] {
        assert_eq!(*lock(&server.state.connections), 1);
        assert_eq!(*lock(&server.state.session_channels), 0);
    }
    target.state.kill_connections();
    connection.closed().await;
    assert!(
        monitor.current().is_none(),
        "a live jump does not mask a dead destination"
    );
}
