use super::*;
use std::{cell::RefCell, collections::VecDeque};

fn operation(timeout: Duration) -> Operation {
    Operation {
        cancelled: Arc::new(AtomicBool::new(false)),
        deadline: Instant::now() + timeout,
    }
}
fn sample_status(state: u32) -> SERVICE_STATUS_PROCESS {
    SERVICE_STATUS_PROCESS {
        dwCurrentState: state,
        dwWaitHint: 1000,
        dwCheckPoint: 1,
        ..Default::default()
    }
}
struct Fake {
    statuses: RefCell<VecDeque<u32>>,
    calls: RefCell<Vec<&'static str>>,
    cancel_on_stop: Option<Arc<AtomicBool>>,
    refuse_stop: bool,
}
impl Fake {
    fn new(states: &[u32]) -> Self {
        Self {
            statuses: RefCell::new(states.iter().copied().collect()),
            calls: RefCell::default(),
            cancel_on_stop: None,
            refuse_stop: false,
        }
    }
}
impl Control for Fake {
    fn status(&self) -> io::Result<SERVICE_STATUS_PROCESS> {
        self.calls.borrow_mut().push("status");
        Ok(sample_status(
            self.statuses
                .borrow_mut()
                .pop_front()
                .unwrap_or(SERVICE_STOP_PENDING),
        ))
    }
    fn start(&self) -> io::Result<()> {
        self.calls.borrow_mut().push("start");
        Ok(())
    }
    fn stop(&self) -> io::Result<()> {
        self.calls.borrow_mut().push("stop");
        if let Some(cancelled) = &self.cancel_on_stop {
            cancelled.store(true, Ordering::Release);
        }
        if self.refuse_stop {
            Err(io::Error::from_raw_os_error(ERROR_ACCESS_DENIED as i32))
        } else {
            Ok(())
        }
    }
}
#[test]
fn restart_waits_for_stop_and_never_starts_after_failure_timeout_or_cancellation() {
    let fake = Fake::new(&[
        SERVICE_STOP_PENDING,
        SERVICE_STOPPED,
        SERVICE_START_PENDING,
        SERVICE_RUNNING,
    ]);
    perform(
        &fake,
        ServiceAction::Restart,
        SERVICE_RUNNING,
        &operation(Duration::from_secs(3)),
    )
    .unwrap();
    assert_eq!(
        *fake.calls.borrow(),
        ["stop", "status", "status", "start", "status", "status"]
    );
    let mut fake = Fake::new(&[]);
    fake.refuse_stop = true;
    assert!(
        perform(
            &fake,
            ServiceAction::Restart,
            SERVICE_RUNNING,
            &operation(Duration::from_secs(1))
        )
        .is_err()
    );
    assert_eq!(*fake.calls.borrow(), ["stop"]);
    let op = operation(Duration::from_secs(1));
    let mut fake = Fake::new(&[SERVICE_STOPPED]);
    fake.cancel_on_stop = Some(op.cancelled.clone());
    assert!(perform(&fake, ServiceAction::Restart, SERVICE_RUNNING, &op).is_err());
    assert_eq!(*fake.calls.borrow(), ["stop"]);
    let fake = Fake::new(&[]);
    assert!(
        perform(
            &fake,
            ServiceAction::Restart,
            SERVICE_RUNNING,
            &operation(Duration::from_millis(20))
        )
        .is_err()
    );
    assert!(!fake.calls.borrow().contains(&"start"));
    let fake = Fake::new(&[SERVICE_STOPPED]);
    assert!(
        perform(
            &fake,
            ServiceAction::Start,
            SERVICE_STOPPED,
            &operation(Duration::from_secs(1))
        )
        .is_err()
    );
}
#[test]
fn native_inventory_and_bounded_strings() {
    let list = sample(None).unwrap();
    assert!(list.error.is_none());
    assert!(!list.services.is_empty());
    assert!(
        list.services
            .iter()
            .all(|s| s.windows.is_some() && s.launchd.is_none())
    );
    let mut buffer = Buffer::new(16);
    let text = buffer.ptr().cast();
    assert_eq!(buffer.text(text).unwrap(), "");
    assert!(buffer.text(std::ptr::dangling::<u16>()).is_err());
    // A lossy replacement could resolve a different service name or configuration.
    buffer.0[0] = 0xd800;
    assert!(buffer.text(text).is_err());
    buffer.0.fill(u64::MAX);
    assert!(buffer.text(buffer.0.as_ptr().cast()).is_err());
    assert!(wide("bad\0name").is_err());
}

#[test]
fn controls_cannot_overlap_for_the_same_service() {
    let first = Running::claim("ShellmateFixtureCase").unwrap();
    assert!(Running::claim("shellmatefixturecase").is_err());
    assert!(Running::claim("ShellmateOtherFixture").is_ok());
    drop(first);
    assert!(Running::claim("shellmatefixturecase").is_ok());
}
