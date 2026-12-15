use super::*;
use shellmate_ai::{ToolOutput, policy::classify};
use shellmate_core::{HostId, Program, Secret};
use shellmate_term::{
    LocalPty, TerminalBackend,
    agent::{CAP as TERM_CAP, MarkerScanner},
};
use std::sync::Mutex;

struct Temp(PathBuf);
impl Temp {
    fn new() -> Self {
        let p = std::env::temp_dir().join(format!("shellmate-agent-{}", HostId::generate()));
        std::fs::create_dir(&p).unwrap();
        Self(p)
    }
}
impl Drop for Temp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
fn call(command: &str, target: Target, timeout: Duration) -> ToolCall {
    ToolCall {
        service: None,
        session_id: None,
        cwd: None, destination: None,
        id: HostId::generate().to_string(),
        command: command.into(),
        purpose: "测试".into(),
        target,
        timeout,
        run_in_background: false,
        exec_limits: shellmate_ai::agent::ExecLimits::default(),
        class: classify(command),
    }
}
async fn local(
    call: &ToolCall,
    cwd: PathBuf,
    shell: &str,
    home: Option<&std::path::Path>,
) -> ToolOutcome {
    let tasks = super::super::tasks::Tasks::new(cwd.clone(), "test".into());
    run_local(&tasks, call.clone(), cwd, shell, home).await
}
async fn run_local(
    tasks: &super::super::tasks::Tasks,
    call: ToolCall,
    cwd: PathBuf,
    shell: &str,
    home: Option<&std::path::Path>,
) -> ToolOutcome {
    let shell = shell.to_owned();
    let home = home.map(std::path::Path::to_path_buf);
    let work = call.clone();
    tasks
        .run(call, None, move |spool| {
            Box::pin(async move { super::local(&work, cwd, &shell, home.as_deref(), &spool).await })
        })
        .await
}
async fn ssh(connection: &Connection, call: &ToolCall) -> ToolOutcome {
    let temp = Temp::new();
    let tasks = super::super::tasks::Tasks::new(temp.0.clone(), "test".into());
    let connection = connection.clone();
    let work = call.clone();
    tasks
        .run(call.clone(), None, move |spool| {
            Box::pin(async move { super::ssh(&connection, &work, &spool).await })
        })
        .await
}
fn completed(out: ToolOutcome) -> ToolOutput {
    match out {
        ToolOutcome::Completed(out) => out,
        other => panic!("{other:?}"),
    }
}
#[tokio::test]
async fn local_stdout_stderr_exit_stdin_pager_and_cwd() {
    let temp = Temp::new();
    let out = completed(
        local(
            &call(
                "printf out; printf err >&2; exit 3",
                Target::Background,
                Duration::from_secs(3),
            ),
            temp.0.clone(),
            "/bin/sh",
            Some(&temp.0),
        )
        .await,
    );
    assert_eq!(out.stdout(), "out\n[stderr] err");
    assert_eq!(out.exit_code, Some(3));
    let out = completed(
        local(
            &call(
                "cat; printf '%s' \"$PAGER:$HOME:$PWD\"",
                Target::Background,
                Duration::from_secs(3),
            ),
            temp.0.clone(),
            "/bin/sh",
            Some(&temp.0),
        )
        .await,
    );
    assert!(!out.timed_out);
    assert!(out.stdout().starts_with("cat:"));
    assert!(out.stdout().contains(temp.0.to_str().unwrap()));
    for shell in ["/bin/sh", "/bin/bash", "/bin/zsh"] {
        let out = completed(
            local(
                &call(
                    "printf '%s' \"$PAGER:$GIT_PAGER:$SYSTEMD_PAGER:$SYSTEMD_COLORS:$TERM\"",
                    Target::Background,
                    Duration::from_secs(3),
                ),
                temp.0.clone(),
                shell,
                Some(&temp.0),
            )
            .await,
        );
        assert_eq!(out.stdout(), "cat:cat::0:dumb", "{shell}");
    }
}
fn process_exists(pid: i32) -> bool {
    // SAFETY: signal 0 probes existence without changing the process.
    unsafe { libc::kill(pid, 0) == 0 }
}
async fn assert_gone(pids: &[i32]) {
    let start = Instant::now();
    while pids.iter().any(|p| process_exists(*p)) && start.elapsed() < Duration::from_secs(5) {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(
        pids.iter().all(|p| !process_exists(*p)),
        "process group survived: {pids:?}"
    );
}
async fn pids(path: &std::path::Path) -> Vec<i32> {
    let start = Instant::now();
    loop {
        if let Ok(s) = std::fs::read_to_string(path) {
            let p: Vec<i32> = s.lines().filter_map(|s| s.parse().ok()).collect();
            if p.len() == 3 {
                return p;
            }
        }
        assert!(
            start.elapsed() < Duration::from_secs(3),
            "pid file never ready"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}
fn group_command() -> &'static str {
    "echo $$ > pids; sleep 60 & echo $! >> pids; sleep 60 & echo $! >> pids; wait"
}
#[tokio::test]
async fn local_timeout_promotes_then_stop_kills_entire_process_group() {
    let temp = Temp::new();
    let tasks = super::super::tasks::Tasks::new(temp.0.clone(), "test".into());
    let out = completed(
        run_local(
            &tasks,
            call(
                group_command(),
                Target::Background,
                Duration::from_millis(200),
            ),
            temp.0.clone(),
            "/bin/sh",
            Some(&temp.0),
        )
        .await,
    );
    assert!(out.task_id.is_some());
    let ids = pids(&temp.0.join("pids")).await;
    assert!(ids.iter().all(|id| process_exists(*id)));
    let stopped = tasks
        .local_tool(
            shellmate_ai::agent::LocalTool::StopTask {
                id: out.task_id.unwrap(),
            },
            Default::default(),
        )
        .await;
    assert!(stopped.inline.contains("已停止任务"));
    assert_gone(&pids(&temp.0.join("pids")).await).await;
}
#[tokio::test]
async fn local_drop_kills_entire_process_group() {
    let temp = Temp::new();
    let c = call(group_command(), Target::Background, Duration::from_secs(90));
    let mut run = Box::pin(local(&c, temp.0.clone(), "/bin/sh", Some(&temp.0)));
    let path = temp.0.join("pids");
    let ids = tokio::select! {ids=pids(&path)=>ids,_=&mut run=>panic!("finished early")};
    drop(run);
    assert_gone(&ids).await;
}
#[tokio::test]
async fn local_output_cap_drains_and_preserves_content() {
    let temp = Temp::new();
    let out = completed(
        local(
            &call(
                "printf 'TOKEN=hidden\\n'; head -c 300000 /dev/zero | tr '\\000' x",
                Target::Background,
                Duration::from_secs(4),
            ),
            temp.0.clone(),
            "/bin/sh",
            Some(&temp.0),
        )
        .await,
    );
    assert!(out.truncated);
    assert!(out.stdout().contains("TOKEN=hidden"));
    assert!(out.stdout().chars().count() < 2100);
    let path =
        shellmate_core::ai_output::path(&temp.0, "test", out.output_id.as_ref().unwrap()).unwrap();
    assert!(std::fs::metadata(path).unwrap().len() > 300000);
    assert_eq!(out.exit_code, Some(0));
}
struct PtyHarness {
    executor: AppExecutor,
    pty: Arc<Mutex<LocalPty>>,
    scan: Arc<Mutex<Option<(String, MarkerScanner)>>>,
    output: Arc<Mutex<Vec<u8>>>,
    typed: Arc<Mutex<Vec<Vec<u8>>>>,
    _temp: Temp,
    pump: tokio::task::JoinHandle<()>,
}

// Uses actual shells and the production router/host. Provider responses are scripted:
// this tests execution destinations, not a model's ability to interpret natural language.
#[tokio::test]
async fn discovered_resources_route_visible_and_separate_commands_for_main_and_child() {
    use crate::ai::{session_catalog::Catalog, target_router::Router, tasks::Tasks};
    use futures::StreamExt;
    use rig_core::test_utils::{MockHttpResponse, SequencedHttpClient};
    use serde_json::{Value, json};
    use shellmate_ai::{
        AgentEvent, Capabilities, Conversation, Entry, PermissionMode, RigClient, ToolHost,
        UserTurn, agent, subagent::ChildHost,
    };

    fn response(calls: Vec<(&str, &str, Value)>) -> MockHttpResponse {
        let finish = if calls.is_empty() { "stop" } else { "tool_calls" };
        let tools = calls.into_iter().enumerate().map(|(index, (id, name, args))| {
            json!({"index":index,"id":id,"type":"function","function":{"name":name,"arguments":args.to_string()}})
        }).collect::<Vec<_>>();
        let chunk = |delta: Value, finish: Value| json!({"id":"fixture","object":"chat.completion.chunk","created":1,"model":"fixture","choices":[{"index":0,"delta":delta,"finish_reason":finish}]});
        MockHttpResponse::success_typed(format!(
            "data: {}\n\ndata: {}\n\ndata: [DONE]\n\n",
            chunk(if tools.is_empty() { json!({"role":"assistant","content":"已完成"}) }
                else { json!({"role":"assistant","content":"","tool_calls":tools}) }, Value::Null),
            chunk(json!({}), json!(finish)),
        ), "text/event-stream")
    }

    let terminals = [PtyHarness::new().await, PtyHarness::new().await, PtyHarness::new().await];
    let (ui, events) = async_channel::unbounded();
    let catalog = Catalog::new(ui.clone());
    let labels = ["mqtt_device_simulator — zsh", "shellmate — zsh", "shellmate-agent — zsh"];
    catalog.update(terminals.iter().enumerate().map(|(index, h)| {
        std::fs::write(h._temp.0.join(format!("marker-{}", index + 1)), format!("contents-{}", index + 1)).unwrap();
        let mut binding = h.executor.binding.clone();
        binding.session = index + 1;
        binding.capabilities.background = true;
        binding.capabilities.cwd = Some(h._temp.0.to_string_lossy().into_owned());
        (binding, labels[index].into(), "本机终端".into(), None, "窗口 1".into())
    }).collect());
    let root = Temp::new();
    let db = shellmate_store::SharedStore::new(shellmate_store::HostStore::open_in_memory().unwrap());
    db.borrow_mut().set_ai_permission("local", PermissionMode::Full).unwrap();
    let router = Router::new(catalog, db, root.0.clone(), ui.clone());
    let ids = (1..=3).map(|n| router.catalog.session(n).unwrap().target.session_id).collect::<Vec<_>>();
    router.add(&ids[2], true).unwrap();
    let tasks = Tasks::new(root.0.clone(), "resource-routing".into());
    let host = Host {
        compaction: Default::default(), mode: Arc::new(Mutex::new(PermissionMode::Full)),
        ui: ui.clone(), alive: Arc::new(AtomicBool::new(true)), resolved: Default::default(),
        executor: Box::new(AppExecutor {
            lease: None, slots: None, router: Some(router.clone()), subagents: None, memory: None,
            tasks: tasks.clone(), binding: terminals[2].executor.binding.clone(), ui,
        }),
    };
    let senders = terminals.iter().map(|h| h.executor.ui.clone()).collect::<Vec<_>>();
    let bridge = tokio::spawn(async move {
        while let Ok(event) = events.recv().await {
            match event {
                Ui::TerminalStart { session, .. } | Ui::TerminalFinish { session, .. } => {
                    senders[session - 1].send(event).await.unwrap();
                }
                Ui::Running { ready, .. } => { ready.send(()).ok(); }
                Ui::Context { reply } => { reply.send(None).ok(); }
                Ui::Approval { .. } => panic!("no enrollment or command approval expected in full mode"),
                Ui::Finished(_) => {},
                _ => panic!("unexpected bridge event"),
            }
        }
    });
    let http = SequencedHttpClient::new([
        response(vec![("list", "list_sessions", json!({}))]), response(vec![]),
        response(vec![
            ("first", "run_command", json!({"command":"ls","session_id":ids[0],"target":"terminal"})),
            ("second", "run_command", json!({"command":"ls","session_id":ids[1],"target":"terminal"})),
        ]), response(vec![]),
        response(vec![
            ("read-first", "run_command", json!({"command":"cat marker-1","session_id":ids[0],"target":"background"})),
            ("read-second", "run_command", json!({"command":"cat marker-2","session_id":ids[1],"target":"background"})),
        ]), response(vec![]),
    ]);
    let config = shellmate_ai::Config {
        model: "fixture".into(), api_key: shellmate_ai::ApiKey::new("fixture"),
        provider: Default::default(), reasoning: Default::default(),
        max_output_tokens: Default::default(), context_window: Default::default(),
        autocompact_window: Default::default(), timeouts: Default::default(),
    };
    let client = RigClient::with_http(&config, http).unwrap();
    let mut log = Conversation::default();
    for (turn, question) in [
        "我现在打开了哪些终端",
        "在终端 mqtt_device_simulator 和 shellmate，也就是上面第1和第2个中执行 ls，我可以切过去看",
        "通过独立通道比较上面第1和第2个目录中的文件内容",
    ].into_iter().enumerate() {
        log.push_user(UserTurn::new(question, router.context()));
        let events = tokio::time::timeout(Duration::from_secs(10),
            agent::run(&client, &mut log, Capabilities::default(), &host, Default::default()).unwrap().collect::<Vec<_>>()
        ).await.unwrap();
        for event in events {
            if let AgentEvent::Error(error) = event { panic!("{error}"); }
        }
        if turn == 0 {
            assert_eq!(router.scope.lock().unwrap().targets.len(), 1, "listing is discovery only");
            let result = log.entries().iter().find_map(|e| match e {
                Entry::Step(s) if s.call.name == "list_sessions" => Some(&s.result.inline), _ => None,
            }).unwrap();
            let value: Value = serde_json::from_str(result).unwrap();
            for (index, row) in value["sessions"].as_array().unwrap().iter().enumerate() {
                assert_eq!(row["number"], index + 1);
                assert_eq!(row["session_id"], ids[index]);
                assert!(row.get("in_scope").is_none());
            }
        }
    }
    for (index, h) in terminals.iter().enumerate() {
        h.settled().await;
        assert_eq!(h.typed.lock().unwrap().len(), usize::from(index < 2));
        let screen = String::from_utf8_lossy(&h.output.lock().unwrap()).into_owned();
        assert_eq!(screen.contains(&format!("marker-{}", index + 1)), index < 2);
        assert!(!screen.contains("contents-"), "independent reads must not write to terminal pages");
    }
    let reads = log.entries().iter().filter_map(|e| match e {
        Entry::Step(s) if s.call.id.starts_with("read-") => Some(s), _ => None,
    }).collect::<Vec<_>>();
    assert_eq!(reads.len(), 2);
    for (index, s) in reads.iter().enumerate() {
        assert!(!s.result.is_error);
        assert!(s.result.inline.contains(&format!("contents-{}", index + 1)));
        assert_eq!(s.display.as_ref().unwrap().target, Target::Background);
    }

    let child = ChildHost::new(&host, shellmate_ai::SubagentRef {
        id: "child".into(), description: "visible child command".into(), kind: shellmate_ai::SubagentKind::General,
    }, Default::default());
    let mut command = call("sleep 0.15; printf child-done", Target::Terminal, Duration::from_secs(3));
    command.session_id = Some(ids[1].clone());
    command.run_in_background = true;
    assert!(completed(child.run(command).await).task_id.is_some());
    tokio::time::timeout(Duration::from_secs(3), async {
        while tasks.has_running() { tokio::time::sleep(Duration::from_millis(10)).await; }
    }).await.unwrap();
    terminals[1].settled().await;
    assert!(String::from_utf8_lossy(&terminals[1].output.lock().unwrap()).contains("child-done"));
    assert_eq!(terminals[1].typed.lock().unwrap().len(), 2);
    assert!(terminals[2].typed.lock().unwrap().is_empty());
    assert_eq!(router.resolve(None).unwrap().target.session_id, ids[2]);
    bridge.abort();
}
impl Drop for PtyHarness {
    fn drop(&mut self) {
        self.pty.lock().unwrap().close();
        self.pump.abort();
    }
}
impl PtyHarness {
    async fn new() -> Self {
        let temp = Temp::new();
        let scan = Arc::new(Mutex::new(None::<(String, MarkerScanner)>));
        let output = Arc::new(Mutex::new(Vec::new()));
        let (s, o) = (scan.clone(), output.clone());
        let alive = Arc::new(AtomicBool::new(true));
        let end = alive.clone();
        let program = Program {
            executable: "/bin/sh".into(),
            args: vec!["-i".into()],
            env: [
                ("HOME".into(), Secret::new(temp.0.to_str().unwrap())),
                ("ENV".into(), Secret::new("/dev/null")),
                ("PS1".into(), Secret::new("agent-test$ ")),
                ("TERM".into(), Secret::new("dumb")),
            ]
            .into(),
            cwd: Some(temp.0.clone()),
        };
        let pty = Arc::new(Mutex::new(
            LocalPty::spawn_program(
                &program,
                shellmate_term::PtyDims {
                    cols: 500,
                    rows: 30,
                    pixel_width: 0,
                    pixel_height: 0,
                },
                move |bytes| {
                    let render = if let Some((_, scanner)) = &mut *s.lock().unwrap() {
                        scanner.feed(bytes)
                    } else {
                        bytes.to_vec()
                    };
                    let mut out = o.lock().unwrap();
                    if out.len() < TERM_CAP {
                        out.extend(render);
                    }
                },
                move |_| end.store(false, Ordering::Release),
            )
            .unwrap(),
        ));
        let start = Instant::now();
        while !String::from_utf8_lossy(&output.lock().unwrap()).contains("agent-test$ ") {
            assert!(start.elapsed() < Duration::from_secs(3));
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let (ui, rx) = async_channel::unbounded();
        let (p, s) = (pty.clone(), scan.clone());
        let typed = Arc::new(Mutex::new(Vec::new()));
        let sent = typed.clone();
        let pump = tokio::spawn(async move {
            while let Ok(event) = rx.recv().await {
                match event {
                    Ui::TerminalStart {
                        command,
                        nonce,
                        spool,
                        reply,
                        ..
                    } => {
                        if reply.is_closed() {
                            continue;
                        }
                        assert_eq!(nonce.len(), 12);
                        assert!(nonce.bytes().all(|b| b.is_ascii_alphanumeric()));
                        if s.lock().unwrap().is_some() {
                            let _ = reply.send(Err(Box::new(ToolOutcome::Busy)));
                            continue;
                        }
                        let (scanner, handle) = MarkerScanner::spooled(&nonce, spool);
                        *s.lock().unwrap() = Some((nonce.clone(), scanner));
                        let line = shellmate_term::agent::command_line(&command, &nonce);
                        sent.lock().unwrap().push(line.clone());
                        p.lock().unwrap().write(&line).unwrap();
                        if reply.send(Ok(handle)).is_err() {
                            p.lock().unwrap().write(b"\x03").unwrap();
                            *s.lock().unwrap() = None;
                        }
                    }
                    Ui::TerminalFinish { nonce, .. } => {
                        let mut s = s.lock().unwrap();
                        if let Some((id, scanner)) = &*s
                            && *id == nonce
                        {
                            if scanner.running() {
                                p.lock().unwrap().write(b"\x03").unwrap();
                            }
                            *s = None;
                        }
                    }
                    _ => panic!("unexpected bridge event"),
                }
            }
        });
        Self {
            executor: AppExecutor {
                lease: None,
            slots: None,
                router: None,
                subagents: None,
                memory: None,
                tasks: super::super::tasks::Tasks::new(temp.0.clone(), "pty".into()),
                binding: Binding {
                    resource: None,
                    session: 1,
                    capabilities: shellmate_ai::agent::Capabilities {
                        terminal: true,
                        ..Default::default()
                    },
                    connection: None,
                    local: true,
                    alive,
                },
                ui,
            },
            pty,
            scan,
            output,
            typed,
            _temp: temp,
            pump,
        }
    }
    async fn settled(&self) {
        let start = Instant::now();
        while self.scan.lock().unwrap().is_some() {
            assert!(start.elapsed() < Duration::from_secs(3));
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        // The real terminal also enforces its 300 ms recent-output busy cooldown.
        tokio::time::sleep(Duration::from_millis(350)).await;
    }
}
#[tokio::test]
async fn terminal_real_pty_strips_echo_and_marker_and_parses_exit() {
    let h = PtyHarness::new().await;
    let out = completed(
        h.executor
            .execute(call(
                "printf 'a\\nb\\n'; false",
                Target::Terminal,
                Duration::from_secs(3),
            ))
            .await,
    );
    assert_eq!(out.stdout().trim(), "a\nb");
    assert_eq!(out.exit_code, Some(1));
    assert!(!out.timed_out);
    h.settled().await;
    assert!(
        !h.output
            .lock()
            .unwrap()
            .windows(7)
            .any(|b| b == b"\x1b]6973;")
    );
}
#[tokio::test]
async fn terminal_wait_expiry_keeps_sleep_until_explicit_stop_and_shell_recovers() {
    let h = PtyHarness::new().await;
    let out = completed(
        h.executor
            .execute(call("sleep 30", Target::Terminal, Duration::from_secs(1)))
            .await,
    );
    assert!(!out.timed_out);
    let id = out.task_id.unwrap();
    let rows = h.executor.tasks.overview();
    assert!(rows[0].wait_expired && rows[0].info.occupies_terminal());
    assert!(h.executor.tasks.stop(&id));
    h.settled().await;
    let out = completed(
        h.executor
            .execute(call(
                "printf alive",
                Target::Terminal,
                Duration::from_secs(3),
            ))
            .await,
    );
    assert_eq!(out.stdout().trim(), "alive");
    assert_eq!(out.exit_code, Some(0));
}
#[tokio::test]
async fn terminal_drop_interrupts_and_removes_capture() {
    let h = PtyHarness::new().await;
    let mut run = h
        .executor
        .execute(call("sleep 30", Target::Terminal, Duration::from_secs(90)));
    tokio::select! {_=&mut run=>panic!("early completion"),()=tokio::time::sleep(Duration::from_millis(200))=>{}}
    assert!(h.scan.lock().unwrap().is_some());
    drop(run);
    h.settled().await;
    let out = completed(
        h.executor
            .execute(call(
                "printf cancelled",
                Target::Terminal,
                Duration::from_secs(3),
            ))
            .await,
    );
    assert_eq!(out.stdout().trim(), "cancelled");
}

/// Same isolated Docker OpenSSH fixture/settings as shellmate-ssh/tests/ssh/e2e.rs.
#[tokio::test]
#[ignore = "needs the shellmate-e2e Docker SSH server on 127.0.0.1:2222; never run in the sandbox"]
async fn ssh_background_docker_uname_nonzero_timeout_stderr() {
    use shellmate_ssh::{
        ConnectOptions, HostKeyRequest, HostKeyVerifier, NoInteraction, Route, SshHost,
    };
    struct Trust;
    #[async_trait::async_trait]
    impl HostKeyVerifier for Trust {
        async fn verify(&self, _: HostKeyRequest) -> bool {
            true
        }
    }
    let temp = Temp::new();
    let options = ConnectOptions {
        default_proxy: shellmate_core::ProxyConfig::Direct,
        verifier: Arc::new(Trust),
        prompter: Arc::new(NoInteraction),
        known_hosts: temp.0.join("known_hosts"),
        ssh_dir: temp.0.clone(),
        agent_socket: Some(temp.0.join("no-agent.sock")),
        connect_timeout: Duration::from_secs(5),
        proxy_command_timeout: Duration::from_secs(5),
        connect_watchdog: Duration::from_secs(10),
        keepalive_interval: Duration::from_secs(30),
        keepalive_max: 3,
        on_event: None,
    };
    let port = std::env::var("SHELLMATE_E2E_PORT")
        .unwrap_or_else(|_| "2222".into())
        .parse()
        .unwrap();
    let user = std::env::var("SHELLMATE_E2E_USER").unwrap_or_else(|_| "tester".into());
    let password =
        std::env::var("SHELLMATE_E2E_PASSWORD").unwrap_or_else(|_| "e2e-pass-123".into());
    let connection = Connection::connect(
        Route::direct(
            SshHost::new(
                "127.0.0.1",
                port,
                user,
                shellmate_core::AuthMethod::Password,
            )
            .with_password(Secret::new(password)),
        ),
        options,
    )
    .await
    .unwrap();
    let out = completed(
        ssh(
            &connection,
            &call("uname -s", Target::Background, Duration::from_secs(5)),
        )
        .await,
    );
    assert_eq!(out.stdout().trim(), "Linux");
    assert_eq!(out.exit_code, Some(0));
    let out = completed(
        ssh(
            &connection,
            &call(
                "printf problem >&2; exit 3",
                Target::Background,
                Duration::from_secs(5),
            ),
        )
        .await,
    );
    assert_eq!(out.stdout(), "[stderr] problem");
    assert_eq!(out.exit_code, Some(3));
    let out = completed(
        ssh(
            &connection,
            &call("sleep 30", Target::Background, Duration::from_secs(1)),
        )
        .await,
    );
    assert!(!out.timed_out && out.task_id.is_some());
    let tasks = super::super::tasks::Tasks::new(temp.0.clone(), "docker".into());
    for (command, timeout, expected) in [
        (
            "printf HEAD; head -c 1048576 /dev/zero | tr '\\000' x; printf TAIL",
            Duration::from_secs(10),
            false,
        ),
        (
            "printf start; sleep 1; printf done",
            Duration::from_millis(50),
            true,
        ),
    ] {
        let c = call(command, Target::Background, timeout);
        let work = c.clone();
        let connection = connection.clone();
        let out = completed(
            tasks
                .run(c, None, move |spool| {
                    Box::pin(async move { super::ssh(&connection, &work, &spool).await })
                })
                .await,
        );
        assert_eq!(out.task_id.is_some(), expected);
        if expected {
            tokio::time::sleep(Duration::from_secs(2)).await;
            assert_eq!(
                tasks.list().last().unwrap().status,
                super::super::tasks::Status::Exited(Some(0))
            );
            assert!(!tasks.take_notices().is_empty());
        } else {
            assert_eq!(
                std::fs::metadata(
                    shellmate_core::ai_output::path(
                        &temp.0,
                        "docker",
                        out.output_id.as_ref().unwrap()
                    )
                    .unwrap()
                )
                .unwrap()
                .len(),
                1048584
            );
        }
    }
    let mut c = call(
        "while :; do printf tick; sleep 0.1; done",
        Target::Background,
        Duration::from_secs(10),
    );
    c.run_in_background = true;
    let work = c.clone();
    let link = connection.clone();
    let out = completed(
        tasks
            .run(c, None, move |spool| {
                Box::pin(async move { super::ssh(&link, &work, &spool).await })
            })
            .await,
    );
    tokio::time::sleep(Duration::from_millis(100)).await;
    let stopped = tasks
        .local_tool(
            shellmate_ai::agent::LocalTool::StopTask {
                id: out.task_id.unwrap(),
            },
            Default::default(),
        )
        .await;
    assert!(stopped.inline.contains("已停止任务"));
}

#[tokio::test]
async fn terminal_bound_session_disconnect_removes_capture() {
    let h = PtyHarness::new().await;
    let run = h
        .executor
        .execute(call("sleep 30", Target::Terminal, Duration::from_secs(30)));
    let disconnect = async {
        tokio::time::sleep(Duration::from_millis(150)).await;
        h.executor.binding.alive.store(false, Ordering::Release);
    };
    let (out, ()) = tokio::join!(run, disconnect);
    assert!(!completed(out).successful);
    assert_eq!(
        h.executor.tasks.list()[0].status,
        super::super::tasks::Status::Disconnected
    );
    h.settled().await;
}
#[tokio::test]
async fn terminal_cancel_before_start_reply_cleans_up_registration() {
    let (ui, rx) = async_channel::unbounded();
    let temp = Temp::new();
    let executor = AppExecutor {
        lease: None,
            slots: None,
        router: None,
        subagents: None,
        memory: None,
        tasks: super::super::tasks::Tasks::new(temp.0.clone(), "pty".into()),
        binding: Binding {
            resource: None,
            session: 17,
            capabilities: shellmate_ai::Capabilities {
                terminal: true,
                ..Default::default()
            },
            connection: None,
            local: false,
            alive: Arc::new(AtomicBool::new(true)),
        },
        ui,
    };
    let mut run = executor.execute(call("sleep 30", Target::Terminal, Duration::from_secs(30)));
    let request = tokio::select! {event=rx.recv()=>event.unwrap(),_=&mut run=>panic!("finished")};
    let Ui::TerminalStart {
        session,
        nonce,
        reply,
        ..
    } = request
    else {
        panic!("start")
    };
    assert_eq!(session, 17);
    drop(run);
    tokio::time::sleep(Duration::from_millis(25)).await;
    assert!(reply.is_closed());
    let Ui::TerminalFinish {
        session,
        nonce: cleanup,
    } = rx.recv().await.unwrap()
    else {
        panic!("cleanup")
    };
    assert_eq!(session, 17);
    assert_eq!(cleanup, nonce);
}

#[tokio::test]
async fn terminal_missing_marker_stays_busy_until_explicit_stop() {
    let h = PtyHarness::new().await;
    let out = completed(
        h.executor
            .execute(call(
                "printf partial # marker commented out",
                Target::Terminal,
                Duration::from_millis(100),
            ))
            .await,
    );
    assert!(out.message.as_ref().unwrap().contains("已结束等待"));
    assert!(h.scan.lock().unwrap().is_some());
    let read = h
        .executor
        .tasks
        .local_tool(
            shellmate_ai::agent::LocalTool::ReadOutput(shellmate_ai::agent::ReadOutput {
                id: out.output_id.clone().unwrap(),
                offset_line: 0,
                limit_lines: None,
                grep: None,
            }),
            Default::default(),
        )
        .await;
    assert!(read.inline.contains("partial"));
    assert_eq!(
        h.executor
            .execute(call(
                "printf busy",
                Target::Terminal,
                Duration::from_secs(1)
            ))
            .await,
        ToolOutcome::Busy
    );
    h.executor
        .tasks
        .local_tool(
            shellmate_ai::agent::LocalTool::StopTask {
                id: out.task_id.unwrap(),
            },
            Default::default(),
        )
        .await;
    h.settled().await;
}

#[tokio::test]
async fn local_megabyte_and_disk_ring_preserve_head_tail_and_failure() {
    for (size, code) in [(1_048_576, 0), (1_048_576, 3), (65 * 1024 * 1024, 0)] {
        let temp = Temp::new();
        let command = format!(
            "printf 'HEAD\\n'; head -c {size} /dev/zero | tr '\\000' x; printf '\\nTAIL\\n'; exit {code}"
        );
        let out = completed(
            local(
                &call(&command, Target::Background, Duration::from_secs(60)),
                temp.0.clone(),
                "/bin/sh",
                Some(&temp.0),
            )
            .await,
        );
        assert_eq!(out.exit_code, Some(code));
        assert_eq!(out.successful, code == 0);
        assert!(out.stdout().contains("HEAD"));
        if code != 0 {
            assert!(out.stdout().contains("TAIL"));
            assert!(out.stdout().chars().count() <= 10000);
        } else {
            assert!(out.stdout().contains("完整输出已保存"));
        }
        let path =
            shellmate_core::ai_output::path(&temp.0, "test", out.output_id.as_ref().unwrap())
                .unwrap();
        let bytes = std::fs::read(path).unwrap();
        assert!(bytes.starts_with(b"HEAD\n"));
        assert!(bytes.ends_with(b"\nTAIL\n"));
        if size < 64 * 1024 * 1024 {
            assert_eq!(bytes.len(), size + 11);
        } else {
            assert!(bytes.len() < 64 * 1024 * 1024 + 256);
            assert!(
                bytes
                    .windows("省略中间输出".len())
                    .any(|w| w == "省略中间输出".as_bytes())
            );
        }
    }
}
#[tokio::test]
async fn terminal_megabyte_success_and_failure_spool_is_complete() {
    let h = PtyHarness::new().await;
    for code in [0, 3] {
        let cmd = format!(
            "printf 'HEAD\\n'; head -c 1048576 /dev/zero | tr '\\000' x; printf '\\nTAIL\\n'; (exit {code})"
        );
        let out = completed(
            h.executor
                .execute(call(&cmd, Target::Terminal, Duration::from_secs(15)))
                .await,
        );
        assert_eq!(out.exit_code, Some(code));
        assert!(out.stdout().contains("HEAD"));
        assert!(out.stdout().chars().count() <= if code == 0 { 2100 } else { 10000 });
        if code != 0 {
            assert!(out.stdout().contains("TAIL"));
        }
        let path =
            shellmate_core::ai_output::path(&h._temp.0, "pty", out.output_id.as_ref().unwrap())
                .unwrap();
        let bytes = std::fs::read(path).unwrap();
        assert!(bytes.len() >= 1_048_576);
        assert!(bytes.starts_with(b"HEAD\r\n"));
        assert!(bytes.ends_with(b"TAIL\r\n"));
        assert!(!bytes.windows(5).any(|w| w == b"6973;"));
        h.settled().await;
    }
}
#[tokio::test]
async fn local_background_returns_immediately_read_running_then_notice_and_retained_inventory() {
    use shellmate_ai::agent::{LocalTool, ReadOutput};
    let temp = Temp::new();
    let tasks = super::super::tasks::Tasks::new(temp.0.clone(), "test".into());
    let mut c = call(
        "cd .; printf 'zero\none\nmatch-a\n'; while [ ! -f release ]; do sleep 0.02; done; printf 'match-b\nend\n'",
        Target::Background,
        Duration::from_secs(30),
    );
    c.run_in_background = true;
    let now = Instant::now();
    let out = completed(run_local(&tasks, c, temp.0.clone(), "/bin/sh", Some(&temp.0)).await);
    assert!(now.elapsed() < Duration::from_secs(1));
    let message = out.message.unwrap();
    assert!(message.contains("异步启动"));
    assert!(message.contains("其中的 cd 不会影响后续命令"));
    assert!(!message.contains("命令仍在终端中运行"));
    let id = out.task_id.unwrap();
    let read = |offset, limit, grep: Option<&str>| {
        LocalTool::ReadOutput(ReadOutput {
            id: id.clone(),
            offset_line: offset,
            limit_lines: Some(limit),
            grep: grep.map(str::to_owned),
        })
    };
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let filtered = tasks
            .local_tool(read(0, 2000, Some("match")), Default::default())
            .await;
        if filtered.inline.contains("match-a") {
            assert!(!filtered.inline.contains("match-b"));
            break;
        }
        assert!(Instant::now() < deadline, "initial output never arrived");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let running = tasks.local_tool(read(1, 1, None), Default::default()).await;
    assert!(running.inline.ends_with("one\n"));
    assert!(running.inline.contains("日志读取成功 · 原命令：运行中"));
    assert!(!running.inline.contains("退出码"));
    assert!(!running.is_error);
    let (active, outputs) = tasks.state();
    assert_eq!(active.len(), 1);
    assert!(outputs[0].contains(out.output_id.as_ref().unwrap()));
    std::fs::write(temp.0.join("release"), []).unwrap();
    while tasks.has_running() {
        assert!(
            Instant::now() < deadline,
            "task did not finish after release"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(
        tasks.take_notices(),
        ["异步任务 #1 · 已退出 · 退出码 0 · 用 read_output 查看输出"]
    );
    assert!(tasks.take_notices().is_empty());
    assert!(tasks.state().0.is_empty());
    let filtered = tasks
        .local_tool(read(0, 2000, Some("match")), Default::default())
        .await;
    assert!(filtered.inline.contains("match-a\nmatch-b\n"));
    assert!(filtered.inline.contains("原命令：已退出 · 退出码 0"));
    shellmate_core::ai_output::delete_conversation(&temp.0, "test").unwrap();
    assert_eq!(
        tasks
            .local_tool(read(0, 2000, None), Default::default())
            .await
            .inline,
        shellmate_core::ai_output::CLEARED
    );
}
#[tokio::test]
async fn wait_expiry_promotes_both_sleep_and_compound_commands() {
    let temp = Temp::new();
    let tasks = super::super::tasks::Tasks::new(temp.0.clone(), "test".into());
    let out = completed(
        run_local(
            &tasks,
            call(
                "cd .; sleep 0.3; printf done",
                Target::Background,
                Duration::from_millis(50),
            ),
            temp.0.clone(),
            "/bin/sh",
            Some(&temp.0),
        )
        .await,
    );
    let message = out.message.unwrap();
    assert!(message.contains("其中的 cd 不会影响后续命令"));
    assert!(!message.contains("命令仍在终端中运行"));
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(
        tasks.list()[0].status,
        super::super::tasks::Status::Exited(Some(0))
    );
    assert_eq!(tasks.take_notices().len(), 1);
    let start = Instant::now();
    let out = completed(
        run_local(
            &tasks,
            call(
                "TOKEN=x sleep 30",
                Target::Background,
                Duration::from_millis(50),
            ),
            temp.0.clone(),
            "/bin/sh",
            Some(&temp.0),
        )
        .await,
    );
    assert!(!out.timed_out && out.successful);
    assert!(start.elapsed() < Duration::from_secs(1));
    let id = out.task_id.unwrap();
    assert!(tasks.overview().iter().any(|r| r.info.id == id && r.running() && r.wait_expired));
    assert!(tasks.stop(&id));
    tokio::time::timeout(Duration::from_secs(3), async {
        while tasks.has_running() { tokio::time::sleep(Duration::from_millis(10)).await; }
    }).await.unwrap();
    assert_eq!(tasks.list()[1].status, super::super::tasks::Status::Stopped);
}
#[tokio::test]
async fn terminal_timeout_keeps_capture_busy_stop_task_interrupts_and_shell_recovers() {
    let h = PtyHarness::new().await;
    let out = completed(
        h.executor
            .execute(call(
                "printf 'started\\n'; sleep 30",
                Target::Terminal,
                Duration::from_millis(100),
            ))
            .await,
    );
    assert!(out.message.unwrap().contains("已结束等待"));
    assert!(h.scan.lock().unwrap().is_some());
    let read = h
        .executor
        .tasks
        .local_tool(
            shellmate_ai::agent::LocalTool::ReadOutput(shellmate_ai::agent::ReadOutput {
                id: out.output_id.unwrap(),
                offset_line: 0,
                limit_lines: None,
                grep: None,
            }),
            Default::default(),
        )
        .await;
    assert!(read.inline.contains("started"));
    assert_eq!(
        h.executor
            .execute(call("echo busy", Target::Terminal, Duration::from_secs(1)))
            .await,
        ToolOutcome::Busy
    );
    let mut busy = call("echo still-busy", Target::Terminal, Duration::from_secs(1));
    busy.run_in_background = true;
    assert_eq!(h.executor.execute(busy).await, ToolOutcome::Busy);
    let stopped = h
        .executor
        .tasks
        .local_tool(
            shellmate_ai::agent::LocalTool::StopTask {
                id: out.task_id.unwrap(),
            },
            Default::default(),
        )
        .await;
    assert!(stopped.inline.contains("已停止任务"));
    h.settled().await;
    let out = completed(
        h.executor
            .execute(call(
                "printf usable",
                Target::Terminal,
                Duration::from_secs(3),
            ))
            .await,
    );
    assert_eq!(out.stdout().trim(), "usable");
}
#[tokio::test]
async fn dropping_registry_stops_background_process_groups() {
    let temp = Temp::new();
    let tasks = super::super::tasks::Tasks::new(temp.0.clone(), "test".into());
    let mut c = call(group_command(), Target::Background, Duration::from_secs(60));
    c.run_in_background = true;
    run_local(&tasks, c, temp.0.clone(), "/bin/sh", Some(&temp.0)).await;
    let ids = pids(&temp.0.join("pids")).await;
    drop(tasks);
    assert_gone(&ids).await;
}

#[tokio::test]
async fn service_is_owned_by_conversation_survives_child_and_has_real_http_readiness() {
    use crate::ai::tasks::{ServiceState, Tasks};
    use shellmate_ai::agent::{LocalTool, ReadOutput, ServiceOptions};
    let temp = Temp::new();
    let parent = Tasks::new(temp.0.clone(), "services".into());
    let child = parent.child_tasks();
    parent.attach_child_outputs("agent-1", &child);
    let script = "import http.server,os; s=http.server.HTTPServer(('127.0.0.1',0),http.server.SimpleHTTPRequestHandler); open('port','w').write(str(s.server_port)); open('pid','w').write(str(os.getpid())); print('SERVICE_READY',flush=True); s.serve_forever()";
    let mut c = call(
        &format!(
            "/usr/bin/python3 -u -c '{script}'",
            script = script.replace('\'', "'\\''")
        ),
        Target::Background,
        Duration::from_secs(10),
    );
    c.service = Some(ServiceOptions {
        ready_pattern: Some("SERVICE_READY".into()),
        startup_timeout_secs: 5,
    });
    let out = completed(run_local(&child, c, temp.0.clone(), "/bin/sh", Some(&temp.0)).await);
    assert!(out.message.as_ref().unwrap().contains("已匹配就绪输出"));
    let id = format!("agent-1/{}", out.task_id.unwrap());
    let pid = std::fs::read_to_string(temp.0.join("pid"))
        .unwrap()
        .parse::<i32>()
        .unwrap();
    let port = std::fs::read_to_string(temp.0.join("port"))
        .unwrap()
        .parse::<u16>()
        .unwrap();
    child.finish_agent_commands();
    drop(child);
    let running = parent.running();
    assert_eq!(running.len(), 1);
    assert_eq!(running[0].id, id);
    assert_eq!(running[0].service, Some(ServiceState::Ready));
    assert!(parent.state().0.iter().any(|s| s.contains(&id)));
    let body = tokio::task::spawn_blocking(move || {
        use std::io::{Read, Write};
        let mut connection = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
        connection
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        connection
            .write_all(b"GET / HTTP/1.0\r\nHost: localhost\r\n\r\n")
            .unwrap();
        let mut result = String::new();
        connection.read_to_string(&mut result).unwrap();
        result
    })
    .await
    .unwrap();
    assert!(body.starts_with("HTTP/1.0 200"), "{body}");
    let read = parent
        .local_tool(
            LocalTool::ReadOutput(ReadOutput {
                id: id.clone(),
                offset_line: 0,
                limit_lines: None,
                grep: None,
            }),
            Default::default(),
        )
        .await;
    assert!(read.inline.contains("SERVICE_READY"));
    assert!(read.inline.contains("原命令：运行中"));
    assert!(!read.inline.contains("退出码"));
    assert!(parent.wait_tasks(vec![id.clone()], true).await.is_error);
    assert!(
        !parent
            .local_tool(LocalTool::StopTask { id: id.clone() }, Default::default())
            .await
            .is_error
    );
    assert_gone(&[pid]).await;
    assert!(!parent.has_running());
    let notices = parent.take_notices();
    assert!(notices.iter().any(|s| s.contains("持续服务") && s.contains("已停止")));
    assert!(notices.iter().all(|s| !s.contains("退出码")));
    let stopped = parent.list().into_iter().find(|t| t.id == id).unwrap();
    assert_eq!(crate::ai::tool_model::service_detail(&stopped).as_deref(), Some("持续服务"));
    assert!(crate::ai::tool_model::service_history(&stopped).unwrap().contains("曾出现就绪信号"));
    let read = parent.local_tool(LocalTool::ReadOutput(ReadOutput {
        id, offset_line: 0, limit_lines: None, grep: None,
    }), Default::default()).await;
    assert!(!read.is_error);
    assert!(read.inline.contains("原命令：已停止"));
    assert!(!read.inline.contains("退出码"));
    assert!(read.inline.contains("SERVICE_READY"));
}

#[tokio::test]
async fn reading_failed_command_log_reports_real_exit_and_preserves_paging() {
    use shellmate_ai::agent::{LocalTool, ReadOutput};
    let temp = Temp::new();
    let tasks = super::super::tasks::Tasks::new(temp.0.clone(), "failed-read".into());
    let out = completed(run_local(&tasks, call("printf 'line0\nline1\n'; exit 7", Target::Background,
        Duration::from_secs(3)), temp.0.clone(), "/bin/sh", Some(&temp.0)).await);
    for (offset, expected) in [(0, "line0\n"), (1, "line1\n"), (987, "")] {
        let read = tasks.local_tool(LocalTool::ReadOutput(ReadOutput {
            id: out.output_id.clone().unwrap(), offset_line: offset,
            limit_lines: Some(1), grep: None,
        }), Default::default()).await;
        assert!(!read.is_error);
        assert!(read.inline.contains("日志读取成功 · 原命令：已退出 · 退出码 7"));
        let view = crate::ai::output_view::display(&read.inline);
        assert_eq!(view.preview, expected);
        assert_eq!(view.output_id, out.output_id.as_deref());
    }
}

#[tokio::test]
async fn service_readiness_failure_timeout_and_parent_drop_do_not_leak_processes() {
    use crate::ai::tasks::{ServiceState, Tasks};
    use shellmate_ai::agent::ServiceOptions;
    let temp = Temp::new();
    let parent = Tasks::new(temp.0.clone(), "service-lifecycle".into());
    for agent in ["agent-1", "agent-2"] {
        let child = parent.child_tasks();
        parent.attach_child_outputs(agent, &child);
        let mut c = call(
            "printf starting; sleep 60",
            Target::Background,
            Duration::from_secs(10),
        );
        c.service = Some(ServiceOptions {
            ready_pattern: Some("READY".into()),
            startup_timeout_secs: 1,
        });
        let out = completed(run_local(&child, c, temp.0.clone(), "/bin/sh", Some(&temp.0)).await);
        assert!(out.message.unwrap().contains("尚未确认就绪"));
        child.finish_agent_commands();
    }
    assert_eq!(
        parent
            .running()
            .iter()
            .map(|t| t.id.as_str())
            .collect::<Vec<_>>(),
        ["agent-1/1", "agent-2/1"]
    );
    assert!(
        parent
            .running()
            .iter()
            .all(|t| t.service == Some(ServiceState::Unverified))
    );
    parent.stop("agent-1/1");
    assert_eq!(
        parent
            .list()
            .iter()
            .find(|t| t.id == "agent-2/1")
            .unwrap()
            .status,
        crate::ai::tasks::Status::Running
    );
    parent.stop_all();
    let child = parent.child_tasks();
    parent.attach_child_outputs("agent-3", &child);
    let mut failed = call(
        "printf failed >&2; exit 0",
        Target::Background,
        Duration::from_secs(5),
    );
    failed.service = Some(ServiceOptions {
        ready_pattern: Some("READY".into()),
        startup_timeout_secs: 2,
    });
    let out = completed(run_local(&child, failed, temp.0.clone(), "/bin/sh", Some(&temp.0)).await);
    assert!(
        !out.successful,
        "exit 0 before readiness is not service success"
    );
    assert_eq!(child.list()[0].service, Some(ServiceState::Failed));
    let mut running = call(
        "echo $$ > pids; sleep 60 & echo $! >> pids; sleep 60 & echo $! >> pids; printf READY; wait",
        Target::Background,
        Duration::from_secs(5),
    );
    running.service = Some(ServiceOptions {
        ready_pattern: Some("READY".into()),
        startup_timeout_secs: 2,
    });
    run_local(&child, running, temp.0.clone(), "/bin/sh", Some(&temp.0)).await;
    let ids = pids(&temp.0.join("pids")).await;
    drop(child);
    drop(parent);
    assert_gone(&ids).await;
}

#[tokio::test]
async fn terminal_directory_change_persists_after_timeout_or_background() {
    for run_in_background in [false, true] {
        let h = PtyHarness::new().await;
        let command = "cd /; printf 'directory changed\\n'; sleep 0.3; pwd";
        let mut c = call(command, Target::Terminal, Duration::from_millis(50));
        c.run_in_background = run_in_background;
        let out = completed(h.executor.execute(c).await);
        let message = out.message.unwrap();
        assert!(message.contains(if run_in_background {
            "异步启动"
        } else {
            "已结束等待"
        }));
        assert!(message.contains("命令仍在终端中运行"));
        assert!(message.contains("结束后终端状态（包括目录变化）会保留"));
        assert!(message.contains("在此之前终端处于占用状态"));
        assert!(!message.contains("其中的 cd 不会影响后续命令"));

        let deadline = Instant::now() + Duration::from_secs(5);
        while h.executor.tasks.has_running() {
            assert!(Instant::now() < deadline, "terminal command did not finish");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        h.settled().await;
        {
            let typed = h.typed.lock().unwrap();
            assert_eq!(typed.len(), 1);
            // Preserve the pre-M3 input envelope and marker, with the approved
            // command itself typed verbatim, including its original quotes.
            let line = String::from_utf8_lossy(&typed[0]);
            assert!(line.starts_with(&format!("\x15 {command}; printf '\\033]6973;")));
            assert!(!line.contains("eval"));
        }
        let out = completed(
            h.executor
                .execute(call("pwd", Target::Terminal, Duration::from_secs(5)))
                .await,
        );
        assert_eq!(out.exit_code, Some(0));
        assert_eq!(out.stdout().trim(), "/");
    }
}

#[tokio::test]
async fn live_interaction_promotes_a_real_command_without_restarting_or_killing_it() {
    use shellmate_ai::interaction::Intent;
    let temp = Temp::new();
    let tasks = super::super::tasks::Tasks::new(temp.0.clone(), "live".into());
    let command =
        "printf 'started\\n'; while [ ! -f release ]; do sleep 0.01; done; printf 'finished\\n'";
    let mut run = Box::pin(run_local(
        &tasks,
        call(command, Target::Background, Duration::from_secs(10)),
        temp.0.clone(),
        "/bin/sh",
        Some(&temp.0),
    ));
    tokio::select! {_=&mut run=>panic!("command must wait"),_=tokio::time::sleep(Duration::from_millis(50))=>{}}
    let before = tasks.list();
    assert_eq!(before.len(), 1);
    let id = before[0].id.clone();
    let output = before[0].output_id.clone();
    tasks.control().request(Intent::Detach);
    let out = completed(
        tokio::time::timeout(Duration::from_secs(1), run)
            .await
            .unwrap(),
    );
    assert!(out.task_id.is_some());
    assert!(tasks.has_running());
    tasks.control().take_intent();
    assert_eq!(tasks.list()[0].output_id, output);
    tasks.control().request(Intent::SendNow);
    assert!(!tasks.wait_tasks(vec![id.clone()], true).await.is_error);
    assert_eq!(tasks.take_released_waits(), std::slice::from_ref(&id));
    tasks.control().take_intent();
    std::fs::write(temp.0.join("release"), "").unwrap();
    let result = tokio::time::timeout(Duration::from_secs(3), tasks.wait_tasks(vec![id], true))
        .await
        .unwrap();
    assert!(!result.is_error);
    assert!(tasks.take_released_waits().is_empty());
    let text =
        std::fs::read_to_string(shellmate_core::ai_output::path(&temp.0, "live", &output).unwrap())
            .unwrap();
    assert_eq!(text, "started\nfinished\n");
    assert_eq!(tasks.control().snapshot().completions.len(), 1);
}

#[tokio::test]
async fn terminal_service_keeps_selected_channel_and_releases_shell_when_stopped() {
    let h = PtyHarness::new().await;
    let mut c = call(
        "printf '%s%s' SERVICE _READY; sleep 60",
        Target::Terminal,
        Duration::from_secs(3),
    );
    c.service = Some(shellmate_ai::agent::ServiceOptions {
        ready_pattern: Some("SERVICE_READY".into()),
        startup_timeout_secs: 3,
    });
    let out = completed(h.executor.execute(c).await);
    assert!(out.message.unwrap().contains("已匹配就绪输出"));
    let task = h.executor.tasks.running().pop().unwrap();
    assert_eq!(task.target, Target::Terminal);
    assert!(task.background);
    assert!(h.scan.lock().unwrap().is_some());
    assert_eq!(h.typed.lock().unwrap().len(), 1);
    h.executor.tasks.finish_agent_commands();
    assert!(h.executor.tasks.has_running());
    assert!(h.executor.tasks.stop(&task.id));
    h.settled().await;
    let out = completed(
        h.executor
            .execute(call(
                "printf shell_released",
                Target::Terminal,
                Duration::from_secs(3),
            ))
            .await,
    );
    assert_eq!(out.stdout().trim(), "shell_released");
}

#[tokio::test]
async fn retired_conversation_rejects_late_child_service_without_starting_process() {
    let temp = Temp::new();
    let parent = crate::ai::tasks::Tasks::new(temp.0.clone(), "retired-service".into());
    let child = parent.child_tasks();
    parent.attach_child_outputs("agent-1", &child);
    parent.retire();
    let mut c = call(
        "touch should-not-exist",
        Target::Background,
        Duration::from_secs(3),
    );
    c.service = Some(shellmate_ai::agent::ServiceOptions {
        ready_pattern: None,
        startup_timeout_secs: 1,
    });
    let out = run_local(&child, c, temp.0.clone(), "/bin/sh", Some(&temp.0)).await;
    assert_eq!(out, ToolOutcome::Disconnected);
    assert!(!temp.0.join("should-not-exist").exists());
    assert!(parent.list().is_empty());
}

#[tokio::test]
async fn service_startup_wait_yields_to_user_input_without_stopping_process() {
    let temp = Temp::new();
    let tasks = crate::ai::tasks::Tasks::new(temp.0.clone(), "service-input".into());
    let mut c = call(
        group_command(),
        Target::Background,
        Duration::from_secs(30),
    );
    c.service = Some(shellmate_ai::agent::ServiceOptions {
        ready_pattern: Some("NEVER_READY".into()),
        startup_timeout_secs: 30,
    });
    let mut run = Box::pin(run_local(
        &tasks,
        c,
        temp.0.clone(),
        "/bin/sh",
        Some(&temp.0),
    ));
    let pid_path = temp.0.join("pids");
    let ids = tokio::select! {
        _ = &mut run => panic!("must still be checking startup"),
        ids = pids(&pid_path) => ids,
    };
    let control = tasks.control();
    assert!(control.enqueue(
        "followup".into(),
        "先看看其他项目".into(),
        Default::default()
    ));
    control.request(shellmate_ai::interaction::Intent::SendNow);
    let out = completed(
        tokio::time::timeout(Duration::from_secs(1), run)
            .await
            .unwrap(),
    );
    assert!(out.message.unwrap().contains("尚未确认就绪"));
    assert!(tasks.has_running());
    assert_eq!(control.snapshot().inputs.len(), 1);
    tasks.stop_all();
    assert_gone(&ids).await;
}

#[tokio::test]
async fn stopping_by_displayed_number_or_output_id_cancels_the_owned_process(){
    use crate::ai::tasks::Tasks;
    use shellmate_ai::agent::LocalTool;
    for output_id in [false,true]{
        let temp=Temp::new();let tasks=Tasks::new(temp.0.clone(),"stop-alias".into());
        let mut c=call(group_command(),Target::Background,Duration::from_secs(60));c.run_in_background=true;
        let out=completed(run_local(&tasks,c,temp.0.clone(),"/bin/sh",Some(&temp.0)).await);let ids=pids(&temp.0.join("pids")).await;
        let reference=if output_id{out.output_id.unwrap()}else{format!("#{}",out.task_id.unwrap())};
        let stopped=tasks.local_tool(LocalTool::StopTask{id:reference.clone()},Default::default()).await;assert!(!stopped.is_error,"{}",stopped.inline);
        assert_gone(&ids).await;
        let waited=tasks.wait_tasks(vec![reference],true).await;assert!(!waited.is_error,"{}",waited.inline);
    }
}
#[tokio::test]
async fn stop_reply_keeps_the_same_task_and_terminal_until_explicit_stop() {
    use shellmate_ai::interaction::Intent;
    let h = PtyHarness::new().await;
    let c = call(
        "printf 'started\\n'; sleep 8",
        Target::Terminal,
        Duration::from_secs(15),
    );
    let mut run = Box::pin(h.executor.execute(c));
    let tasks = &h.executor.tasks;
    tokio::select! {
        _ = &mut run => panic!("unexpected completion"),
        _ = tokio::time::timeout(Duration::from_secs(3), async {
            while h.scan.lock().unwrap().is_none() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        }) => assert!(h.scan.lock().unwrap().is_some()),
    }
    assert_eq!(tasks.list().len(), 1);
    assert!(!tasks.list()[0].background);
    let id = tasks.list()[0].id.clone();
    tasks.release_interaction();
    tasks.control().request(Intent::StopReply);
    let out = completed(
        tokio::time::timeout(Duration::from_secs(2), run)
            .await
            .unwrap(),
    );
    assert_eq!(out.task_id.as_ref(), Some(&id));
    assert!(tasks.control().snapshot().held);
    assert_eq!(tasks.running()[0].id, id);
    assert!(tasks.running()[0].occupies_terminal());
    assert_eq!(tasks.running()[0].stop_label(), "停止命令");
    assert!(h.scan.lock().unwrap().is_some());
    assert_eq!(tasks.control().take_intent(), Intent::StopReply);
    assert_eq!(
        h.executor
            .execute(call(
                "printf 'second'",
                Target::Terminal,
                Duration::from_secs(1)
            ))
            .await,
        ToolOutcome::Busy
    );
    assert!(tasks.stop(&id));
    h.settled().await;
    assert_eq!(tasks.list()[0].status, super::super::tasks::Status::Stopped);
}
#[test]
fn channel_validation_follows_edited_text_directory_and_wait_mode() {
    let mut caps = shellmate_ai::agent::Capabilities {
        terminal: true,
        background: true,
        ..Default::default()
    };
    let mut c = call("pwd", Target::Terminal, Duration::from_secs(10));
    for asynchronous in [false, true] {
        c.run_in_background = asynchronous;
        assert!(channel_issue(&caps, true, &c, Target::Terminal, "pwd").is_none());
        for text in ["pwd\nls", "pwd\r", "ls\t-l"] {
            assert!(channel_issue(&caps, true, &c, Target::Terminal, text).is_some());
        }
        assert!(channel_issue(&caps, true, &c, Target::Background, "pwd").is_some());
        caps.cwd = Some("/tmp".into());
        assert!(channel_issue(&caps, true, &c, Target::Background, "pwd\nls").is_none());
        assert!(channel_issue(&caps, true, &c, Target::Background, "  ").is_some());
        caps.cwd = None;
    }
    c.cwd = Some("/tmp".into());
    assert!(channel_issue(&caps, false, &c, Target::Terminal, "pwd").is_some());
    c.destination = Some(shellmate_ai::session_tools::Destination {
        session_id: "s1".into(),
        label: "dev".into(),
        protocol: "SSH".into(),
        host_id: None,
        cwd: None,
    });
    for path in [None, Some("relative"), Some(r"D:\project")] {
        caps.cwd = path.map(str::to_owned);
        assert!(channel_issue(&caps, false, &c, Target::Background, "pwd").is_some());
    }
    caps.cwd = Some("/tmp".into());
    assert!(channel_issue(&caps, false, &c, Target::Background, "pwd").is_none());
    caps.background = false;
    assert!(channel_issue(&caps, false, &c, Target::Background, "pwd").is_some());
}
