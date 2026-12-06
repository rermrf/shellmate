//! Native CLI transport integration; this executable doubles as an isolated Docker CLI fixture.
#[cfg(not(windows))]
fn main() {}
#[cfg(windows)]
fn main() {
    native::run();
}
#[cfg(windows)]
mod native {
    use shellmate_monitor::{
        ActionId, ActionOutcome, ContainerAccess, Focus, FollowEvent, Monitor, MonitorEvent,
        commands::{self, ContainerAction},
        docker,
    };
    use std::{
        io::Write,
        path::{Path, PathBuf},
        time::Duration,
    };
    const ID: &str = "aaaaaaaaaaaa1111";
    const HOST: &str = "npipe:////./pipe/shellmate_fixture";

    pub fn run() {
        let args = std::env::args().skip(1).collect::<Vec<_>>();
        if !args.is_empty() {
            fixture(&args);
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let bin = temp.path().join("Docker's 测试工具");
        std::fs::create_dir(&bin).unwrap();
        let cli = bin.join("docker.exe");
        std::fs::copy(std::env::current_exe().unwrap(), &cli).unwrap();
        std::fs::write(temp.path().join("host"), HOST).unwrap();
        let old_path = std::env::var_os("PATH").unwrap_or_default();
        let paths =
            std::env::join_paths(std::iter::once(bin).chain(std::env::split_paths(&old_path)))
                .unwrap();
        // A standalone single-threaded executable, before starting the runtime or any child.
        unsafe {
            std::env::set_var("PATH", paths);
            std::env::set_var("SHELLMATE_DOCKER_FIXTURE", temp.path());
            std::env::set_var("DOCKER_CONTEXT", "fixture-context");
        }
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(scenario(temp.path(), &cli));
        println!(
            "Windows Docker transport: discovery, argv, inventory, stats, actions, logs, cancellation and PowerShell passed"
        );
    }

    fn root() -> PathBuf {
        std::env::var_os("SHELLMATE_DOCKER_FIXTURE").unwrap().into()
    }
    fn read(name: &str) -> String {
        std::fs::read_to_string(root().join(name)).unwrap_or_default()
    }
    fn json(value: serde_json::Value) {
        println!("{value}");
        std::io::stdout().flush().unwrap();
    }

    #[allow(clippy::zombie_processes)] // The monitor's Job Object owns both processes; termination is asserted below.
    fn hold(kind: &str) {
        std::fs::write(
            root().join(format!("{kind}.pid")),
            std::process::id().to_string(),
        )
        .unwrap();
        let _child = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--descendant", kind])
            .spawn()
            .unwrap();
        loop {
            if kind == "stats" {
                json(
                    serde_json::json!({"Name":"fixture","CPUPerc":"12.5%","MemUsage":"1MiB / 8MiB","MemPerc":"12.5%"}),
                );
            }
            std::thread::sleep(Duration::from_millis(80));
        }
    }

    fn fixture(args: &[String]) {
        if args[0] == "--descendant" {
            std::fs::write(
                root().join(format!("{}-child.pid", args[1])),
                std::process::id().to_string(),
            )
            .unwrap();
            loop {
                std::thread::sleep(Duration::from_secs(60));
            }
        }
        if args[0] != "--host" || args.get(2).is_none_or(|verb| verb != "exec") {
            assert!(
                unsafe { windows_sys::Win32::System::Console::GetConsoleWindow() }.is_null(),
                "background commands must not open a console window"
            );
        }
        if args[0] == "context" {
            assert_eq!(
                args,
                [
                    "context",
                    "inspect",
                    "--format",
                    "{{json .Endpoints.docker.Host}}"
                ]
            );
            assert_eq!(std::env::var("DOCKER_CONTEXT").unwrap(), "fixture-context");
            json(serde_json::json!(read("host")));
            return;
        }
        assert_eq!(&args[..2], ["--host", HOST]);
        assert!(std::env::var_os("DOCKER_CONTEXT").is_none());
        let args = &args[2..];
        match args[0].as_str() {
            "version" => {
                if root().join("offline").exists() {
                    eprintln!("Cannot connect to Docker Engine 测试离线");
                    std::process::exit(1);
                }
                json(serde_json::json!({"Version":"29.1.0","Os":"linux"}));
            }
            "ps" => {
                if !root().join("removed").exists() {
                    json(
                        serde_json::json!({"ID": ID,"Names":"fixture","Image":"fixture:local","State":"running","Status":"Up 1 minute","Ports":"0.0.0.0:18080->80/tcp"}),
                    );
                }
            }
            "inspect" => {
                assert_eq!(args, ["inspect", "--format", docker::INSPECT_TEMPLATE, ID]);
                json(
                    serde_json::json!({"id":ID,"name":"/fixture","restarts":2,"oom":false,"memory":8388608,"labels":{},"nets":{}}),
                );
            }
            "system" => json(serde_json::json!({"Type":"Images","TotalCount":"2","Size":"4MB"})),
            "images" => json(serde_json::json!({"Size":"1MB"})),
            "stats" => hold("stats"),
            "events" => {
                json(serde_json::json!({"Type":"container","Action":"start"}));
                hold("events");
            }
            "logs" => {
                assert_eq!(args.last().unwrap(), ID);
                println!("2026-12-06T01:00:00Z stdout 中文");
                eprintln!("2026-12-06T01:00:01Z stderr 中文");
                std::io::stdout().flush().unwrap();
                if args.iter().any(|arg| arg == "-f") {
                    hold("logs");
                }
            }
            "exec" => {
                assert_eq!(
                    args,
                    [
                        "exec",
                        "-it",
                        ID,
                        "sh",
                        "-c",
                        "command -v bash >/dev/null && exec bash || exec sh"
                    ]
                );
                std::fs::write(
                    root().join("interactive.json"),
                    serde_json::to_vec(args).unwrap(),
                )
                .unwrap();
            }
            "start" | "stop" | "restart" | "rm" | "image" => {
                if root().join("hold-action").exists() {
                    hold("action");
                }
                if root().join("fail-action").exists() {
                    eprintln!("容器操作失败 fixture");
                    std::process::exit(7);
                }
                if args[0] == "image" {
                    assert_eq!(args, ["image", "prune", "-f"]);
                } else {
                    assert_eq!(args[1], ID);
                }
                if args[0] == "rm" {
                    std::fs::write(root().join("removed"), b"yes").unwrap();
                }
                std::fs::write(
                    root().join(format!("action-{}", args[0])),
                    serde_json::to_vec(args).unwrap(),
                )
                .unwrap();
            }
            other => panic!("unexpected Docker command: {other}"),
        }
    }

    async fn until(mut check: impl FnMut() -> bool) {
        tokio::time::timeout(Duration::from_secs(20), async {
            while !check() {
                tokio::time::sleep(Duration::from_millis(30)).await;
            }
        })
        .await
        .expect("monitor did not reach expected state");
    }
    async fn action(events: &async_channel::Receiver<MonitorEvent>, id: ActionId) -> ActionOutcome {
        tokio::time::timeout(Duration::from_secs(15), async {
            loop {
                if let MonitorEvent::Action(report) = events.recv().await.unwrap()
                    && report.id == id
                {
                    return report.outcome;
                }
            }
        })
        .await
        .unwrap()
    }

    struct Process(std::os::windows::io::OwnedHandle);
    impl Process {
        async fn recorded(path: &Path) -> Self {
            use std::os::windows::io::FromRawHandle;
            use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_SYNCHRONIZE};
            until(|| std::fs::read_to_string(path).is_ok_and(|s| s.parse::<u32>().is_ok())).await;
            let pid = std::fs::read_to_string(path).unwrap().parse().unwrap();
            let handle = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, 0, pid) };
            assert!(!handle.is_null());
            Self(unsafe { std::os::windows::io::OwnedHandle::from_raw_handle(handle) })
        }
        fn exited(&self) -> bool {
            use std::os::windows::io::AsRawHandle;
            unsafe {
                windows_sys::Win32::System::Threading::WaitForSingleObject(
                    self.0.as_raw_handle(),
                    0,
                ) == 0
            }
        }
    }

    async fn scenario(root: &Path, cli: &Path) {
        let (tx, events) = async_channel::unbounded();
        let monitor = Monitor::local(tokio::runtime::Handle::current(), tx);
        monitor.set_focus(Focus::Docker);
        monitor.set_active(true);
        until(|| {
            monitor.docker().is_some_and(|view| {
                view.containers
                    .first()
                    .is_some_and(|c| c.cpu_percent == Some(12.5))
                    && view.usage.images == Some(2)
                    && view.dangling.count == 1
            })
        })
        .await;
        let probe = monitor.probe().unwrap();
        let runtime = probe.usable_container_runtime().unwrap().clone();
        assert_eq!(Path::new(&runtime.path), cli);
        let view = monitor.docker().unwrap();
        assert_eq!(view.containers[0].restart_count, 2);
        assert_eq!(view.containers[0].memory_limit, Some(8388608));
        let stats = Process::recorded(&root.join("stats.pid")).await;
        let stats_child = Process::recorded(&root.join("stats-child.pid")).await;
        let event_process = Process::recorded(&root.join("events.pid")).await;
        let event_child = Process::recorded(&root.join("events-child.pid")).await;
        monitor.set_focus(Focus::Processes);
        until(|| stats.exited() && stats_child.exited()).await;
        assert!(
            !event_process.exited(),
            "container events live while the monitor is visible"
        );
        until(|| {
            monitor.docker().unwrap().containers[0]
                .cpu_percent
                .is_none()
        })
        .await;

        let logs = monitor
            .follow_windows_docker(
                runtime.clone(),
                docker::logs(&runtime.path, ID, true).unwrap(),
            )
            .unwrap();
        let mut lines = Vec::new();
        tokio::time::timeout(Duration::from_secs(10), async {
            while lines.len() < 2 {
                if let FollowEvent::Line(line) = logs.events.recv().await.unwrap() {
                    lines.push(line);
                }
            }
        })
        .await
        .unwrap();
        assert!(
            lines.iter().any(|l| l.contains("stdout 中文"))
                && lines.iter().any(|l| l.contains("stderr 中文"))
        );
        let log_process = Process::recorded(&root.join("logs.pid")).await;
        let log_child = Process::recorded(&root.join("logs-child.pid")).await;
        drop(logs);
        until(|| log_process.exited() && log_child.exited()).await;

        for verb in [
            ContainerAction::Start,
            ContainerAction::Stop,
            ContainerAction::Restart,
            ContainerAction::Remove,
        ] {
            let words = commands::container(&runtime.path, verb, ID).unwrap();
            let id = monitor.run_windows_docker(runtime.clone(), words);
            assert!(matches!(
                action(&events, id).await,
                ActionOutcome::Success { .. }
            ));
        }
        until(|| monitor.docker().is_some_and(|v| v.containers.is_empty())).await;
        let prune = commands::prune_dangling_images(&runtime.path).unwrap();
        assert!(matches!(
            action(
                &events,
                monitor.run_windows_docker(runtime.clone(), prune.clone())
            )
            .await,
            ActionOutcome::Success { .. }
        ));
        std::fs::write(root.join("fail-action"), b"yes").unwrap();
        assert!(
            matches!(action(&events, monitor.run_windows_docker(runtime.clone(), prune.clone())).await, ActionOutcome::Failure { code: Some(7), message } if message.contains("容器操作失败"))
        );

        // Both PowerShell 5.1 and 7 pass the generated interactive line back as the exact argv.
        let system = std::env::var_os("SystemRoot").unwrap();
        let ps5 = PathBuf::from(system).join("System32/WindowsPowerShell/v1.0/powershell.exe");
        let ps7 = std::env::split_paths(&std::env::var_os("PATH").unwrap())
            .map(|p| p.join("pwsh.exe"))
            .find(|p| p.is_file());
        for shell in std::iter::once(ps5).chain(ps7) {
            let result = std::process::Command::new(&shell)
                .args([
                    "-NoProfile",
                    "-Command",
                    &docker::windows::terminal(&runtime, ID).unwrap(),
                ])
                .output()
                .unwrap();
            assert!(
                result.status.success(),
                "{shell:?}: {}",
                String::from_utf8_lossy(&result.stderr)
            );
            assert!(root.join("interactive.json").is_file());
            std::fs::remove_file(root.join("interactive.json")).unwrap();
        }

        monitor.set_window_hidden(true);
        until(|| event_process.exited() && event_child.exited()).await;
        std::fs::write(root.join("host"), "ssh://remote.example").unwrap();
        monitor.set_window_hidden(false);
        monitor.set_active(true);
        until(|| {
            monitor.probe().is_some_and(|p| {
                p.containers
                    .first()
                    .is_some_and(|r| r.access == ContainerAccess::Error)
            })
        })
        .await;
        assert!(monitor.docker().is_none());
        assert!(matches!(
            action(&events, monitor.run_windows_docker(runtime.clone(), prune)).await,
            ActionOutcome::Error(_)
        ));
        assert!(
            monitor
                .follow_windows_docker(
                    runtime.clone(),
                    docker::logs(&runtime.path, ID, true).unwrap()
                )
                .is_none()
        );
        std::fs::write(root.join("host"), HOST).unwrap();
        std::fs::write(root.join("offline"), b"yes").unwrap();
        monitor.set_window_hidden(true);
        monitor.set_window_hidden(false);
        monitor.set_active(true);
        until(|| {
            monitor.probe().is_some_and(|p| {
                p.containers
                    .first()
                    .is_some_and(|r| r.access == ContainerAccess::NoDaemon)
            })
        })
        .await;
        std::fs::remove_file(root.join("offline")).unwrap();
        monitor.set_window_hidden(true);
        monitor.set_window_hidden(false);
        monitor.set_active(true);
        until(|| {
            monitor
                .probe()
                .is_some_and(|p| p.usable_container_runtime().is_some())
        })
        .await;
        std::fs::write(root.join("hold-action"), b"yes").unwrap();
        let id = monitor.run_windows_docker(
            runtime.clone(),
            commands::prune_dangling_images(&runtime.path).unwrap(),
        );
        let _ = id;
        let action_process = Process::recorded(&root.join("action.pid")).await;
        let action_child = Process::recorded(&root.join("action-child.pid")).await;
        monitor.shutdown();
        until(|| action_process.exited() && action_child.exited()).await;
    }
}
