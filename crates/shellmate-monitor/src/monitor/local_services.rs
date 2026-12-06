//! Shared native service polling and visibility lifecycle.
use super::*;

impl Inner {
    pub(super) fn sync_services_with<Fut>(
        self: &Arc<Self>,
        state: &mut State,
        mut sample: impl FnMut(Option<Arc<Snapshot>>, Option<Arc<ServiceList>>) -> Fut + Send + 'static,
    ) where
        Fut: Future<Output = std::io::Result<ServiceList>> + Send,
    {
        let focus = *self.focus.borrow();
        if state.closed || !state.active || !matches!(focus, Focus::Services | Focus::Overview) {
            state.services_task = None;
            return;
        }
        if state
            .services_task
            .as_ref()
            .is_some_and(|(current, _)| *current == focus)
        {
            return;
        }
        let period = if focus == Focus::Services {
            self.options.poll_visible
        } else {
            self.options.poll_hidden
        };
        let weak = Arc::downgrade(self);
        let wake = self.wake_services.clone();
        state.services_task = Some((focus, AbortOnDrop(self.runtime.spawn(async move {
            loop {
                let Some((snapshot, previous)) = weak.upgrade().map(|inner| {
                    let state = lock(&inner.state);
                    (state.snapshot.clone(), state.services.clone())
                }) else { return };
                let list = Arc::new(match sample(snapshot, previous.clone()).await {
                    Ok(mut list) => { list.error = None; list },
                    Err(error) => {
                        let mut list = previous.as_deref().cloned().unwrap_or_default();
                        list.error = Some(format!("读取服务列表失败：{error}"));
                        list
                    }
                });
                {
                    let Some(inner) = weak.upgrade() else { return };
                    let mut state = lock(&inner.state);
                    if state.services_task.as_ref().is_none_or(|(_, task)| task.0.id() != tokio::task::id()) { return; }
                    if state.services.as_ref() != Some(&list) {
                        state.services = Some(list.clone());
                        inner.emit(&state, MonitorEvent::Services(list));
                    }
                }
                tokio::select! { () = tokio::time::sleep(period) => {}, () = wake.notified() => {} }
            }
        }))));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::sync::oneshot;
    #[tokio::test]
    async fn service_polling_wakes_for_actions_and_cancels_when_hidden() {
        tokio::time::timeout(Duration::from_secs(3), async {
            let (events, changes) = async_channel::unbounded();
            let monitor = Monitor::local(Handle::current(), events);
            let inner = &monitor.inner;
            let (requests, samples) = async_channel::unbounded();
            let focus = |active, focus| {
                let requests = requests.clone();
                let mut state = lock(&inner.state);
                state.active = active;
                inner.focus.send_replace(focus);
                inner.sync_services_with(&mut state, move |_, _| {
                    let (reply, result) = oneshot::channel();
                    requests.try_send(reply).unwrap();
                    async { result.await.unwrap() }
                });
            };
            focus(false, Focus::Services);
            focus(true, Focus::Docker);
            assert!(samples.is_empty());
            focus(true, Focus::Overview);
            let mut overview = samples.recv().await.unwrap();
            focus(true, Focus::Services);
            overview.closed().await;
            let first = ServiceList {
                error: None,
                services: crate::services::merge(
                    &crate::services::parse_list_units(
                        "example.service loaded active running Example",
                    ),
                    &[],
                    &[],
                ),
            };
            samples
                .recv()
                .await
                .unwrap()
                .send(Ok(first.clone()))
                .unwrap();
            assert!(matches!(
                changes.recv().await.unwrap(),
                MonitorEvent::Services(_)
            ));
            monitor.refresh(Topic::Services);
            samples
                .recv()
                .await
                .unwrap()
                .send(Err(std::io::Error::other("denied")))
                .unwrap();
            assert!(matches!(
                changes.recv().await.unwrap(),
                MonitorEvent::Services(_)
            ));
            let failed = monitor.services().unwrap();
            assert_eq!(failed.services, first.services);
            assert!(failed.error.as_ref().unwrap().contains("denied"));
            monitor.refresh(Topic::Services);
            samples.recv().await.unwrap().send(Ok(first)).unwrap();
            assert!(matches!(
                changes.recv().await.unwrap(),
                MonitorEvent::Services(_)
            ));
            assert!(monitor.services().unwrap().error.is_none());
            monitor.refresh(Topic::Services);
            let mut refresh = samples.recv().await.unwrap();
            focus(true, Focus::Processes);
            refresh.closed().await;
            focus(true, Focus::Services);
            let mut reopened = samples.recv().await.unwrap();
            monitor.set_active(false);
            reopened.closed().await;
            assert!(changes.is_empty());
        })
        .await
        .unwrap();
    }
}
