use std::{fs, path::Path, time::Duration};

use shellmate_core::{AuthMethod, Host, ProxyConfig};
use shellmate_ssh::{Connection, HostSecrets, Route, Secret, SshError, SshHost};

use crate::support::{Env, ServerOptions, TestServer, eventually, lock};

fn route(command: String, port: u16) -> Route {
    let mut route = Route::direct(SshHost::new("127.0.0.1", port, "alice", AuthMethod::Password));
    route.proxy = ProxyConfig::Command { command };
    route
}

#[tokio::test]
async fn a_failed_command_reports_its_status_and_never_dials_the_target() {
    let server = TestServer::start(Default::default()).await;
    let env = Env::new();
    let script = env.dir.path().join("fail.sh");
    fs::write(
        &script,
        "sleep 60 </dev/null >/dev/null 2>&1 &\necho $! > \"$0.worker\"\nexit 17\n",
    )
    .unwrap();
    let error = Connection::connect(
        route(format!("/bin/sh '{}'", script.display()), server.port),
        env.trusting(),
    )
    .await
    .unwrap_err();
    assert!(matches!(error, SshError::Proxy(message) if message.contains("ProxyCommand") && message.contains("17")));
    assert_eq!(*lock(&server.state.connections), 0);
    reaped(pid(&script.with_extension("sh.worker")).await).await;
}

async fn pid(path: &Path) -> i32 {
    eventually("proxy PID", || {
        fs::read_to_string(path).ok()?.trim().parse::<i32>().ok()
    })
    .await
}

async fn reaped(pid: i32) {
    eventually("proxy process to be reaped", || {
        (unsafe { libc::kill(pid, 0) } == -1 && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH))
            .then_some(())
    })
    .await;
}

#[tokio::test]
async fn proxy_startup_timeout_and_cancellation_reap_the_process_group() {
    for cancel_after_banner in [false, true] {
        let env = Env::new();
        let script = env.dir.path().join("wait.sh");
        let banner = if cancel_after_banner { "echo SSH-2.0-test" } else { "" };
        fs::write(
            &script,
            format!("echo $$ > \"$0.pid\"\nsleep 60 &\necho $! > \"$0.worker\"\n{banner}\nwait\n"),
        )
        .unwrap();
        let mut options = env.trusting();
        options.proxy_command_timeout = Duration::from_millis(350);
        let task = tokio::spawn(Connection::connect(
            route(format!("/bin/sh '{}'", script.display()), 22),
            options,
        ));
        let parent = pid(&env.dir.path().join("wait.sh.pid")).await;
        let worker = pid(&env.dir.path().join("wait.sh.worker")).await;
        if cancel_after_banner {
            task.abort();
            assert!(task.await.unwrap_err().is_cancelled());
        } else {
            assert!(matches!(task.await.unwrap(), Err(SshError::ProxyUnavailable(_))));
        }
        reaped(parent).await;
        reaped(worker).await;
    }
}

#[tokio::test]
async fn slow_external_login_has_its_own_budget_then_the_handshake_watchdog_resumes() {
    let env = Env::new();
    let script = env.dir.path().join("slow-login.sh");
    fs::write(
        &script,
        "sleep 0.4\necho ready > \"$0.ready\"\necho SSH-2.0-fake\nexec sleep 60\n",
    )
    .unwrap();
    let options = env.trusting().with_connect_watchdog(Duration::from_millis(150));
    let result = Connection::connect(route(format!("/bin/sh '{}'", script.display()), 22), options).await;
    assert!(matches!(result, Err(SshError::Timeout { .. })));
    assert!(
        script.with_extension("sh.ready").is_file(),
        "the helper finished login before the SSH timeout"
    );
}

#[tokio::test]
async fn a_proxy_command_on_the_first_jump_runs_once_with_the_jumps_tokens() {
    let env = Env::new();
    let jump_server = TestServer::start(ServerOptions {
        forwarding: true,
        ..Default::default()
    })
    .await;
    let target = TestServer::start(Default::default()).await;
    let mut jump = Host::new("gateway", "gateway.invalid");
    jump.port = jump_server.port;
    jump.auth = AuthMethod::Password;
    let script = env.dir.path().join("jump.sh");
    fs::write(&script, "echo \"$1 $2\" >> \"$0.args\"\nexec nc 127.0.0.1 \"$2\"\n").unwrap();
    jump.proxy = ProxyConfig::Command {
        command: format!("/bin/sh '{}' %n %p", script.display()),
    };
    let mut destination = Host::new("target", "127.0.0.1");
    destination.auth = AuthMethod::Password;
    destination.port = target.port;
    destination.jump.push(jump.id.clone());
    let route = Route::from_hosts(&[jump, destination], "alice", |_| HostSecrets {
        password: Some(Secret::new("secret")),
        ..Default::default()
    })
    .unwrap();
    let connection = Connection::connect(route, env.trusting()).await.unwrap();
    assert_eq!(connection.hops().len(), 2);
    assert_eq!(
        fs::read_to_string(script.with_extension("sh.args")).unwrap(),
        format!("gateway {}\n", jump_server.port)
    );
    assert_eq!(lock(&jump_server.state.forwards).len(), 1);
    connection.disconnect().await;
}
