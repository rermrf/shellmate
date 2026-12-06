//! Native Windows sampling shares monitor visibility, cancellation and events.
use super::*;
use crate::local_windows::Sampler;
use std::{
    io,
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
};
use windows_sys::Win32::{Foundation::FILETIME, System::Threading::*};

impl Inner {
    pub(super) fn sync_native(self: &Arc<Self>, state: &mut State) {
        self.sync_ports(state);
        self.sync_services_with(state, |snapshot, _| async move {
            tokio::task::spawn_blocking(move || {
                crate::local_windows::services::sample(snapshot.as_deref())
            })
            .await
            .map_err(io::Error::other)?
        });
    }
}

impl Task {
    pub(super) async fn run_local(self) {
        let mut sampler = Sampler::default();
        let mut first = true;
        let mut _docker = None;
        loop {
            sampler = match tokio::task::spawn_blocking(move || {
                sampler.sample();
                sampler
            })
            .await
            {
                Ok(sampler) => sampler,
                Err(e) => {
                    return self.finish(Phase::Failed(format!("读取 Windows 系统信息失败：{e}")));
                }
            };
            let probe = first.then(|| Arc::new(sampler.probe()));
            let snapshot = Arc::new(sampler.snapshot.clone());
            if self
                .with(|inner, state| {
                    if let Some(probe) = probe {
                        state.probe = Some(probe.clone());
                        inner.emit(state, MonitorEvent::Probe(probe.clone()));
                        state.docker = None;
                        _docker = Some(AbortOnDrop(inner.runtime.spawn(self.clone().local_docker(probe))));
                    }
                    state.snapshot = Some(snapshot.clone());
                    inner.emit(state, MonitorEvent::Snapshot(snapshot));
                    inner.set_phase(state, Phase::Collecting);
                })
                .is_none()
            {
                return;
            }
            tokio::time::sleep(if first {
                Duration::from_millis(500)
            } else {
                Duration::from_secs(2)
            })
            .await;
            first = false;
        }
    }
}

impl Monitor {
    /// Run a native SCM operation, keeping its selected configuration and refreshing after completion.
    pub fn run_windows_service(
        &self,
        key: String,
        action: crate::commands::ServiceAction,
        expected: crate::services::windows::Identity,
    ) -> ActionId {
        let local = self.inner.local;
        let timeout = self.inner.options.action_timeout;
        let wake = self.inner.wake_services.clone();
        self.spawn_action(format!("{} {key}", action.verb()), async move {
            if !local {
                return ActionOutcome::Error("此操作仅适用于本机 Windows 服务".into());
            }
            let result =
                crate::local_windows::services::dispatch(key, expected, action, timeout).await;
            wake.notify_one();
            match result {
                Ok(()) => ActionOutcome::Success {
                    output: String::new(),
                },
                Err(err) => ActionOutcome::Error(err.to_string()),
            }
        })
    }

    /// Act on the same Windows process identity that the user selected, without launching a shell.
    pub fn run_windows_process(&self, pid: u32, start_time: u64, lower_priority: bool) -> ActionId {
        let local = self.inner.local;
        let label = format!(
            "{} PID {pid}",
            if lower_priority {
                "降低优先级"
            } else {
                "结束进程"
            }
        );
        self.spawn_action(label, async move {
            if !local {
                return ActionOutcome::Error("此操作仅适用于本机 Windows 进程".into());
            }
            match tokio::task::spawn_blocking(move || {
                process_action(pid, start_time, lower_priority)
            })
            .await
            {
                Ok(Ok(())) => ActionOutcome::Success {
                    output: String::new(),
                },
                Ok(Err(e)) => ActionOutcome::Error(e.to_string()),
                Err(e) => ActionOutcome::Error(e.to_string()),
            }
        })
    }
}

fn process_action(pid: u32, expected: u64, lower_priority: bool) -> io::Result<()> {
    if pid <= 4 || pid == std::process::id() || expected == 0 {
        return Err(io::Error::other("不能操作此进程"));
    }
    unsafe {
        let access = PROCESS_QUERY_LIMITED_INFORMATION
            | if lower_priority {
                PROCESS_SET_INFORMATION
            } else {
                PROCESS_TERMINATE
            };
        let handle = OpenProcess(access, 0, pid);
        if handle.is_null() {
            return Err(io::Error::last_os_error());
        }
        let process = OwnedHandle::from_raw_handle(handle);
        let mut times = [std::mem::zeroed::<FILETIME>(); 4];
        if GetProcessTimes(
            process.as_raw_handle(),
            &mut times[0],
            &mut times[1],
            &mut times[2],
            &mut times[3],
        ) == 0
        {
            return Err(io::Error::last_os_error());
        }
        if crate::local_windows::creation_seconds(times[0]) != expected {
            return Err(io::Error::other(
                "进程已退出或 PID 已被其他进程使用，请刷新后重试",
            ));
        }
        let ok = if lower_priority {
            let priority = GetPriorityClass(process.as_raw_handle());
            if priority == 0 {
                return Err(io::Error::last_os_error());
            }
            let next = if matches!(priority, IDLE_PRIORITY_CLASS | BELOW_NORMAL_PRIORITY_CLASS) {
                IDLE_PRIORITY_CLASS
            } else {
                BELOW_NORMAL_PRIORITY_CLASS
            };
            SetPriorityClass(process.as_raw_handle(), next)
        } else {
            TerminateProcess(process.as_raw_handle(), 1)
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}


impl Monitor {
    /// Execute container words against the same captured local endpoint as the displayed inventory.
    pub fn run_windows_docker(
        &self,
        runtime: crate::ContainerRuntime,
        words: crate::commands::Command,
    ) -> ActionId {
        let current = self.inner.local
            && self
                .probe()
                .as_deref()
                .and_then(Probe::usable_container_runtime)
                == Some(&runtime);
        let timeout = self.inner.options.action_timeout;
        let wake = self.inner.wake_docker.clone();
        self.spawn_action(words.line(), async move {
            if !current {
                return ActionOutcome::Error("Docker 连接已变化，请刷新后重试".into());
            }
            let result =
                crate::local_windows::docker::exec(&runtime, &words, timeout, 64 << 10).await;
            wake.notify_one();
            outcome(result.map_err(|err| err.to_string()))
        })
    }

    /// Follow both Docker log streams; dropping the guard closes the CLI and its child processes.
    pub fn follow_windows_docker(
        &self,
        runtime: crate::ContainerRuntime,
        words: crate::commands::Command,
    ) -> Option<Follow> {
        if !self.inner.local
            || lock(&self.inner.state).closed
            || self
                .probe()
                .as_deref()
                .and_then(Probe::usable_container_runtime)
                != Some(&runtime)
        {
            return None;
        }
        let (tx, events) = async_channel::bounded(1024);
        let task = self.inner.runtime.spawn(async move {
            let why = match crate::local_windows::docker::Stream::open(&runtime, &words, true) {
                Ok(mut stream) => {
                    while let Some(line) = stream.next_line().await {
                        if tx.send(FollowEvent::Line(line)).await.is_err() {
                            return;
                        }
                    }
                    stream.finish().await
                }
                Err(err) => err.to_string(),
            };
            let _ = tx.send(FollowEvent::Ended(why)).await;
        });
        Some(Follow {
            events,
            _task: AbortOnDrop(task),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::windows::process::CommandExt;
    #[tokio::test]
    async fn native_monitor_waits_for_visibility_and_stops_when_hidden() {
        let (tx, rx) = async_channel::unbounded();
        let monitor = Monitor::local(Handle::current(), tx);
        assert!(monitor.snapshot().is_none());
        assert!(rx.is_empty());
        monitor.set_active(true);
        tokio::time::timeout(Duration::from_secs(20), async {
            loop {
                if matches!(rx.recv().await.unwrap(), MonitorEvent::Snapshot(_)) {
                    break;
                }
            }
        })
        .await
        .unwrap();
        assert!(monitor.probe().unwrap().local_windows());
        assert!(monitor.snapshot().unwrap().memory.unwrap().total > 0);
        monitor.set_window_hidden(true);
        while rx.try_recv().is_ok() {}
        assert_eq!(monitor.phase(), Phase::Idle);
        tokio::time::sleep(Duration::from_millis(700)).await;
        assert!(rx.is_empty());
        monitor.shutdown();
    }
    #[tokio::test]
    async fn native_ports_follow_page_visibility_and_keep_cached_rows() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let (tx, rx) = async_channel::unbounded();
        let monitor = Monitor::local(Handle::current(), tx);
        assert!(monitor.ports().unwrap().rows.is_none());
        monitor.set_active(true);
        assert!(lock(&monitor.inner.state).ports_task.is_none());
        monitor.set_focus(Focus::Ports);
        tokio::time::timeout(Duration::from_secs(20), async {
            loop {
                if matches!(rx.recv().await.unwrap(), MonitorEvent::Ports) {
                    break;
                }
            }
        })
        .await
        .unwrap();
        let list = monitor.ports().unwrap();
        assert!(list.error.is_none(), "{:?}", list.error);
        let rows = list.rows.as_ref().unwrap();
        assert!(rows.iter().any(|r| r.pid == std::process::id()
            && r.port == port
            && r.protocol == crate::ports::Protocol::Tcp
            && r.family == crate::ports::Family::V4
            && r.owner_start.is_some_and(|start| start > 0)));
        monitor.set_focus(Focus::Processes);
        assert!(lock(&monitor.inner.state).ports_task.is_none());
        assert!(Arc::ptr_eq(
            monitor.ports().unwrap().rows.as_ref().unwrap(),
            rows
        ));
        monitor.set_focus(Focus::Ports);
        assert!(lock(&monitor.inner.state).ports_task.is_some());
        monitor.set_window_hidden(true);
        assert!(lock(&monitor.inner.state).ports_task.is_none());
        assert!(Arc::ptr_eq(
            monitor.ports().unwrap().rows.as_ref().unwrap(),
            rows
        ));
        monitor.set_window_hidden(false);
        monitor.set_active(true);
        assert!(lock(&monitor.inner.state).ports_task.is_some());
        monitor.shutdown();
        assert!(lock(&monitor.inner.state).ports_task.is_none());
    }

    #[tokio::test]
    async fn native_services_follow_visibility_and_preserve_the_cached_inventory() {
        let (tx, rx) = async_channel::unbounded();
        let monitor = Monitor::local(Handle::current(), tx);
        monitor.set_focus(Focus::Services);
        assert!(lock(&monitor.inner.state).services_task.is_none());
        monitor.set_active(true);
        let list = tokio::time::timeout(Duration::from_secs(20), async {
            loop {
                if let MonitorEvent::Services(list) = rx.recv().await.unwrap() {
                    break list;
                }
            }
        })
        .await
        .unwrap();
        assert!(list.error.is_none(), "{:?}", list.error);
        assert!(!list.services.is_empty());
        assert!(
            list.services
                .iter()
                .all(|service| service.windows.is_some())
        );
        monitor.set_focus(Focus::Processes);
        assert!(lock(&monitor.inner.state).services_task.is_none());
        assert!(Arc::ptr_eq(&monitor.services().unwrap(), &list));
        monitor.set_focus(Focus::Services);
        assert!(lock(&monitor.inner.state).services_task.is_some());
        monitor.set_window_hidden(true);
        assert!(lock(&monitor.inner.state).services_task.is_none());
        monitor.set_window_hidden(false);
        monitor.set_active(true);
        assert!(lock(&monitor.inner.state).services_task.is_some());
        monitor.shutdown();
        assert!(lock(&monitor.inner.state).services_task.is_none());
    }

    #[test]
    fn sampled_identity_can_lower_priority_and_end_its_own_fixture() {
        let mut child = std::process::Command::new("powershell.exe")
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "Start-Sleep -Seconds 30",
            ])
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .unwrap();
        let mut sampler = Sampler::default();
        sampler.sample();
        let start = sampler.snapshot.process(child.id()).map(|p| p.start_time);
        let result = start
            .ok_or_else(|| io::Error::other("fixture process missing"))
            .and_then(|start| {
                process_action(child.id(), start, true)?;
                process_action(child.id(), start, false)
            });
        // Always reap the owned fixture, including an assertion failure.
        let _ = child.kill();
        let _ = child.wait();
        result.unwrap();
    }

    #[test]
    fn recycled_pid_is_rejected_before_any_process_action() {
        let mut child = std::process::Command::new("powershell.exe")
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "Start-Sleep -Seconds 30",
            ])
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .unwrap();
        let result = process_action(child.id(), 1, false);
        let alive = child.try_wait().unwrap().is_none();
        let _ = child.kill();
        let _ = child.wait();
        assert!(result.is_err());
        assert!(alive);
        assert!(process_action(std::process::id(), 1, false).is_err());
    }
}
