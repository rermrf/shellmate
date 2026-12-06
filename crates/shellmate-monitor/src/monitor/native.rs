use super::*;
use crate::local::{Sampler, host_probe, runner};
use tokio::time::{Instant, sleep_until};

impl Inner {
    pub(super) fn sync_native(self: &Arc<Self>, state: &mut State) {
        self.sync_ports(state);
        let inventory = self.inventory.clone();
        self.sync_services_with(state, move |snapshot, previous| {
            let inventory = inventory.clone();
            async move { Ok(inventory.lock().await.sample(snapshot, previous).await) }
        });
    }
}

impl Monitor {
    /// Follow the selected job's configured file while the pane owns the returned guard.
    pub fn follow_service_file(&self, key: &str, path: &str) -> Option<Follow> {
        if !self.inner.local || !crate::services::launchd::safe_path(path) { return None; }
        let list = self.services()?;
        if list.get(key)?.launchd.as_ref()?.log.as_deref() != Some(path) { return None; }
        let path = path.to_owned();
        let (tx, events) = async_channel::bounded(300);
        let task = self.inner.runtime.spawn(async move {
            if let Err(err) = crate::local::services::follow_file(&path, &tx).await {
                let _ = tx.send(FollowEvent::Ended(err.to_string())).await;
            }
        });
        Some(Follow { events, _task: AbortOnDrop(task) })
    }

    /// Re-resolve the confirmed words against the latest domain-qualified inventory before dispatch.
    pub fn run_local_service(&self, key: &str, action: crate::commands::ServiceAction, expected: &crate::commands::Command) -> Option<ActionId> {
        if !self.inner.local { return None; }
        let list = self.services()?;
        let (system, words) = crate::local::services::validated(&list, key, action, expected)?;
        let timeout = self.inner.options.action_timeout;
        Some(self.spawn_action(words.line(), crate::local::services::dispatch(system, words, move |mut cmd| async move {
            runner::output(&mut cmd, timeout, 64 << 10).await
        })))
    }
}

impl Task {
    pub(super) async fn run_local(self) {
        let probe = host_probe();
        let mut sampler = Sampler::default();
        sampler.snapshot.host.os_name = probe.os_name.clone();
        sampler.snapshot.host.kernel.clone_from(&probe.kernel);
        let probe = Arc::new(probe);
        let Some(_docker) = self.with(|inner, state| {
            state.probe = Some(probe.clone());
            state.docker = None;
            inner.emit(state, MonitorEvent::Probe(probe.clone()));
            AbortOnDrop(inner.runtime.spawn(self.clone().local_docker(probe)))
        }) else {
            return;
        };
        let mut system_at = Instant::now();
        let mut processes_at = system_at;
        let mut warm = true;
        loop {
            sleep_until(system_at.min(processes_at)).await;
            let now = Instant::now();
            let system = now >= system_at;
            let processes = now >= processes_at;
            if system {
                sampler = match tokio::task::spawn_blocking(move || {
                    sampler.system();
                    sampler
                })
                .await
                {
                    Ok(sampler) => sampler,
                    Err(err) => return self.finish(Phase::Failed(err.to_string())),
                };
            }
            let error = if processes {
                sampler.processes().await.err()
            } else {
                None
            };
            let snapshot = Arc::new(sampler.snapshot.clone());
            if self
                .with(|inner, state| {
                    state.snapshot = Some(snapshot.clone());
                    inner.emit(state, MonitorEvent::Snapshot(snapshot));
                    inner.set_phase(state, Phase::Collecting);
                })
                .is_none()
            {
                return;
            }
            if let Some(err) = error {
                return self.finish(Phase::Failed(format!("无法读取 /bin/ps：{err}")));
            }
            if warm {
                system_at = Instant::now() + Duration::from_millis(500);
                processes_at = system_at;
                warm = false;
            } else {
                if system {
                    system_at = now + Duration::from_secs(2);
                }
                if processes {
                    processes_at = now + Duration::from_secs(3);
                }
            }
        }
    }

    async fn local_docker(self, mut probe: Arc<Probe>) {
        let Some(mut focus) = self.with(|inner, _| inner.focus.subscribe()) else {
            return;
        };
        let mut watchers = Vec::new();
        loop {
            let runtime = match runner::docker_path() {
                Some(path) => Some(runner::docker_probe(&path).await),
                None => None,
            };
            let containers = runtime.into_iter().collect::<Vec<_>>();
            if containers != probe.containers {
                watchers.clear();
                Arc::make_mut(&mut probe).containers = containers;
                if self
                    .with(|inner, state| {
                        state.docker = None;
                        state.probe = Some(probe.clone());
                        inner.emit(state, MonitorEvent::Probe(probe.clone()));
                    })
                    .is_none()
                {
                    return;
                }
                watchers = self.start_pollers(&probe);
            }
            loop {
                tokio::select! {
                    () = tokio::time::sleep(self.options.poll_hidden) => break,
                    changed = focus.changed() => {
                        if changed.is_err() { return; }
                        if *focus.borrow() == Focus::Docker { break; }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(flavor = "current_thread")]
    async fn ordering_out_cancels_grace_and_reopening_starts_a_fresh_run() {
        // No yields: the executor never polls a system sampler or launches a process.
        let (events, _) = async_channel::unbounded();
        let monitor = Monitor::local(Handle::current(), events);
        monitor.set_active(true);
        let old_run = monitor.inner.task(&lock(&monitor.inner.state));
        monitor.set_active(false);
        assert!(lock(&monitor.inner.state).grace.is_some());
        monitor.set_window_hidden(true);
        assert_eq!(monitor.phase(), Phase::Idle);
        assert!(old_run.with(|_, _| ()).is_none());
        monitor.set_active(true);
        assert!(!lock(&monitor.inner.state).run_alive);
        monitor.set_window_hidden(false);
        monitor.set_active(true);
        assert_eq!(monitor.phase(), Phase::Starting);
        assert!(lock(&monitor.inner.state).run_alive);
        monitor.shutdown();
    }
}
