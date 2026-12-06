//! Discover/recheck local Docker without blocking the system sampler.
use super::*;

impl Task {
    pub(super) async fn local_docker(self, mut probe: Arc<Probe>) {
        let Some(mut focus) = self.with(|inner, _| inner.focus.subscribe()) else {
            return;
        };
        let mut watchers = Vec::new();
        loop {
            #[cfg(target_os = "macos")]
            let runtime = match crate::local::runner::docker_path() {
                Some(path) => Some(crate::local::runner::docker_probe(&path).await),
                None => None,
            };
            #[cfg(windows)]
            let runtime = match crate::local_windows::docker::path() {
                Some(path) => Some(crate::local_windows::docker::probe(&path).await),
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
