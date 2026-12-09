//! One shared, cancellable round-trip sampler per authenticated transport.
use std::future::Future;
use std::sync::{Arc, Mutex, PoisonError, Weak};
use std::time::{Duration, Instant};

use tokio::sync::watch;
use tokio::task::JoinHandle;

use crate::{Connection, WeakConnection};

const INTERVAL: Duration = Duration::from_secs(10);
const TIMEOUT: Duration = Duration::from_secs(3);
const MAX_AGE: Duration = Duration::from_secs(15);

/// A successful SSH protocol round trip, including proxy/jump and session scheduling time.
#[derive(Clone, Copy, Debug)]
pub struct LatencySample {
    /// Time from queuing the request until the peer's matching reply.
    pub round_trip: Duration,
    /// Local monotonic time when that reply arrived; never persisted.
    pub measured_at: Instant,
}

/// Keeps the transport's shared sampler active. Drop all clones to cancel it immediately.
#[derive(Clone)]
pub struct LatencyMonitor(Arc<Tracker>);

pub(crate) struct Tracker {
    source: WeakConnection,
    updates: watch::Sender<Option<LatencySample>>,
    task: JoinHandle<()>,
}
impl Drop for Tracker {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl LatencyMonitor {
    /// Most recent fresh result, or None before a reply, after timeout, or on disconnect.
    pub fn current(&self) -> Option<Duration> {
        self.0.source.upgrade()?;
        self.0
            .updates
            .borrow()
            .filter(|sample| sample.measured_at.elapsed() <= MAX_AGE)
            .map(|sample| sample.round_trip)
    }
    /// Changes belong to this transport only; reconnecting creates a new monitor.
    pub fn subscribe(&self) -> watch::Receiver<Option<LatencySample>> {
        self.0.updates.subscribe()
    }
}

impl Connection {
    /// Observe latency over this SSH transport without opening a shell or executing a command.
    /// Multiple observers share one sampler; only the final target is probed for jump routes.
    pub fn watch_latency(&self) -> LatencyMonitor {
        let mut cached = self
            .inner
            .latency
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if let Some(tracker) = cached.upgrade() {
            return LatencyMonitor(tracker);
        }
        let source = self.downgrade();
        let probe_source = source.clone();
        let closed = self.inner.shared.closed.watch();
        let (updates, _) = watch::channel(None);
        let task = self.inner.runtime.spawn(sample_loop(
            move || {
                let source = probe_source.clone();
                async move {
                    let Some(connection) = source.upgrade() else {
                        return false;
                    };
                    // send_ping in russh 0.65 swallows a cancelled reply channel. Use the same
                    // packet through its checked request API so a disconnect is never a sample.
                    // REQUEST_FAILURE is also a valid round trip (as OpenSSH normally replies).
                    let reply = connection
                        .inner
                        .handle
                        .send_global_request("keepalive@openssh.com", &[], true)
                        .await;
                    !connection.is_closed()
                        && matches!(reply, Ok(_) | Err(russh::Error::RequestDenied))
                }
            },
            closed,
            updates.clone(),
            INTERVAL,
            TIMEOUT,
        ));
        let tracker = Arc::new(Tracker {
            source,
            updates,
            task,
        });
        *cached = Arc::downgrade(&tracker);
        LatencyMonitor(tracker)
    }
    /// Configured inactivity interval used for transport keepalives.
    pub fn keepalive_interval(&self) -> Duration {
        self.inner.keepalive_interval
    }
}

pub(crate) type Cache = Mutex<Weak<Tracker>>;

async fn sample_loop<F, Fut>(
    mut probe: F,
    mut closed: watch::Receiver<bool>,
    updates: watch::Sender<Option<LatencySample>>,
    interval: Duration,
    timeout: Duration,
) where
    F: FnMut() -> Fut,
    Fut: Future<Output = bool>,
{
    let mut ticks = tokio::time::interval(interval);
    ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            biased;
            _ = closed.wait_for(|closed| *closed) => break,
            _ = ticks.tick() => {}
        }
        let start = Instant::now();
        let reply = probe();
        tokio::pin!(reply);
        let answered = tokio::select! {
            biased;
            _ = closed.wait_for(|closed| *closed) => break,
            answered = &mut reply => Some(answered),
            _ = tokio::time::sleep(timeout) => None,
        };
        let elapsed = start.elapsed();
        // Elapsed also invalidates a response delivered after sleep/wake delayed the timer.
        updates.send_replace(answered.filter(|ok| *ok && elapsed <= timeout).map(|_| {
            LatencySample {
                round_trip: elapsed,
                measured_at: Instant::now(),
            }
        }));
        if answered.is_none() {
            // SSH global replies are ordered and have no request ID. Keep at most one probe
            // outstanding, discard its late reply, and do not build a queue on a silent peer.
            tokio::select! {
                biased;
                _ = closed.wait_for(|closed| *closed) => break,
                _ = &mut reply => {}
            }
            ticks.reset();
        }
    }
    updates.send_replace(None);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[tokio::test]
    async fn timeout_clears_sample_keeps_one_request_and_discards_late_reply() {
        let (closed, closed_rx) = watch::channel(false);
        let (updates, mut values) = watch::channel(None);
        let calls = Arc::new(AtomicUsize::new(0));
        let release = Arc::new(tokio::sync::Notify::new());
        let task = tokio::spawn(sample_loop(
            {
                let calls = calls.clone();
                let release = release.clone();
                move || {
                    let number = calls.fetch_add(1, Ordering::SeqCst);
                    let release = release.clone();
                    async move {
                        if number == 1 {
                            release.notified().await;
                        }
                        true
                    }
                }
            },
            closed_rx,
            updates,
            Duration::from_millis(30),
            Duration::from_millis(20),
        ));
        tokio::time::timeout(Duration::from_secs(2), async {
            values.wait_for(Option::is_some).await.unwrap();
            values.wait_for(Option::is_none).await.unwrap();
            tokio::time::sleep(Duration::from_millis(100)).await;
            assert_eq!(
                calls.load(Ordering::SeqCst),
                2,
                "a silent peer never accumulates probes"
            );
            release.notify_one();
            values.wait_for(Option::is_some).await.unwrap();
            assert!(
                calls.load(Ordering::SeqCst) >= 3,
                "the late reply is not published as a new sample"
            );
            closed.send_replace(true);
            task.await.unwrap();
            assert!(values.borrow().is_none());
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn disconnect_and_failed_reply_never_become_zero_latency() {
        let (closed, closed_rx) = watch::channel(false);
        let (updates, mut values) = watch::channel(None);
        let task = tokio::spawn(sample_loop(
            || async { false },
            closed_rx,
            updates,
            Duration::from_millis(30),
            Duration::from_millis(20),
        ));
        tokio::time::timeout(Duration::from_secs(2), values.changed())
            .await
            .unwrap()
            .unwrap();
        assert!(values.borrow().is_none());
        closed.send_replace(true);
        task.await.unwrap();
    }
}
