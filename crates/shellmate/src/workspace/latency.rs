//! The footer observes one sampler per shared connection, across tabs and windows.
use gpui::Context;
use shellmate_ssh::{Connection, LatencyMonitor};
use std::time::Duration;

use super::{Route, Workspace};

pub(super) struct GroupLatency {
    pub monitor: LatencyMonitor,
    pub keepalive: Duration,
    _task: gpui::Task<()>,
}
impl Workspace {
    pub(super) fn latency_connected(
        &mut self,
        group_id: usize,
        connection: &Connection,
        cx: &mut Context<Self>,
    ) {
        let monitor = connection.watch_latency();
        let mut updates = monitor.subscribe();
        let source = connection.downgrade();
        let task = cx.spawn(async move |_, cx| {
            while updates.changed().await.is_ok() {
                let current = Route::Group(group_id).deliver(cx, |this, _, cx| {
                    // A completion queued before reconnect must not update the replacement group.
                    let matches = source.upgrade().is_some_and(|source| {
                        this.group(group_id)
                            .and_then(|group| group.live_connection())
                            .is_some_and(|live| live.same_transport(&source))
                    });
                    // A closed source still needs a redraw to clear the last value. The value
                    // itself is read from the group's current monitor, never from this event.
                    this.project(Route::Group(group_id), cx, |_, cx| cx.notify());
                    matches
                });
                if current != Some(true) {
                    break;
                }
            }
        });
        if let Some(mut group) = self.group_mut(group_id) {
            group.latency = Some(GroupLatency {
                monitor,
                keepalive: connection.keepalive_interval(),
                _task: task,
            });
        }
    }

    pub(super) fn ssh_latency(&self, ssh: &super::ssh::SshSession) -> (Option<Duration>, Duration) {
        let Some(group) = self.group(ssh.group) else {
            return (None, Duration::from_secs(30));
        };
        let Some(latency) = &group.latency else {
            return (None, Duration::from_secs(30));
        };
        let current = (ssh.status == super::ssh::SshStatus::Connected
            && group.live_connection().is_some())
        .then(|| latency.monitor.current())
        .flatten();
        (current, latency.keepalive)
    }
}
