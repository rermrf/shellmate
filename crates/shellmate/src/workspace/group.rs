//! The connection that SSH tabs share.
//!
//! Tabs opened with ⌘⇧T ride on the connection of the tab they were copied from, each on its own
//! shell channel. Such tabs form a [`ConnGroup`]: it owns everything that belongs to the
//! connection rather than to one tab: the reconnect loop ([`Reconnect`]), the running connection
//! attempt with its dialogs, the countdown timer and the secrets that authenticated. One loop per
//! connection means a lost connection with five tabs reconnects (and asks, if it must) once.
//!
//! SSH shell channels normally hold the connection open, with a [`WeakConnection`]
//! in the group. A Mosh group instead retains an auxiliary connection for the
//! SSH panels; its terminal PTY stays independent of that connection's lifetime.

use std::collections::HashSet;
use std::sync::Arc;

use gpui::{Entity, Task};
use shellmate_core::{Host, HostId};
use shellmate_forward::{ForwardRule, Forwarder};
use shellmate_monitor::{ActionId, Monitor};
use shellmate_sftp::link::SftpLink;
use shellmate_sftp::transfer::ItemId;
use shellmate_ssh::{Connection, WeakConnection};
use tokio::task::AbortHandle;

use crate::connect::{AuthMemory, Endpoint};
use crate::files::transfers::TransferList;
use crate::reconnect::{Phase, Reconnect};

/// What makes two connections interchangeable: the saved host and the route to it as resolved
/// (jump hosts included). A host edited after a tab was opened has a different key, so copying
/// that tab connects afresh instead of reusing a connection made with the old settings.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct PoolKey {
    host: HostId,
    route: Vec<Endpoint>,
    proxy: Result<shellmate_core::ProxyConfig, String>,
    command_alias: Option<String>,
}

impl PoolKey {
    /// The saved host the connection is for.
    pub fn host(&self) -> &HostId {
        &self.host
    }

    /// Resolve inheritance before comparing a prospective connection to an existing one.
    pub fn with_default_proxy(mut self, default: Result<shellmate_core::ProxyConfig, String>) -> Self {
        if self.proxy == Ok(shellmate_core::ProxyConfig::Inherit) { self.proxy = default; }
        if !matches!(&self.proxy, Ok(shellmate_core::ProxyConfig::Command { .. })) {
            self.command_alias = None;
        }
        self
    }

    /// The key of the resolved `chain` (jump hosts first, the target last).
    pub fn of(chain: &[Host], default_user: &str) -> Self {
        let proxy = shellmate_core::ProxyConfig::for_route(chain);
        let command_alias = match &proxy {
            Ok(shellmate_core::ProxyConfig::Inherit | shellmate_core::ProxyConfig::Command { .. }) => chain.first().map(|h| h.name.clone()),
            _ => None,
        };
        Self {
            host: chain.last().map(|host| host.id.clone()).unwrap_or_else(HostId::generate),
            route: chain.iter().map(|host| Endpoint::of(host, default_user)).collect(),
            proxy,
            command_alias,
        }
    }
}

/// Aborts a task on the SSH runtime when dropped: closing a tab that is still connecting must
/// stop the connection from going on in the background.
pub struct AbortOnDrop(Option<AbortHandle>);

impl AbortOnDrop {
    pub fn new(handle: AbortHandle) -> Self {
        Self(Some(handle))
    }
}

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        if let Some(handle) = self.0.take() {
            handle.abort();
        }
    }
}

/// A connection attempt in flight: the SSH task and the UI tasks following it. Dropping it
/// cancels all of them.
pub struct Attempt {
    _abort: AbortOnDrop,
    _tasks: Vec<Task<()>>,
}

impl Attempt {
    pub fn new(abort: AbortHandle, tasks: Vec<Task<()>>) -> Self {
        Self { _abort: AbortOnDrop::new(abort), _tasks: tasks }
    }
}

/// Which questions about names that exist are on screen or were put aside.
#[derive(Default)]
pub struct ClashState {
    /// The item whose dialog is open.
    pub open: Option<ItemId>,
    /// Items whose dialog was closed with Esc: they keep waiting (their queue row has 处理) and are
    /// not asked about again by themselves.
    pub dismissed: HashSet<ItemId>,
}

/// The port forwarding of a connection: the engine, and the rules of the host while this
/// connection is the one that carries them (see `Workspace::forward_owner`).
pub struct GroupForward {
    /// Runs the rules on the SSH runtime; it only holds the connection weakly.
    pub forwarder: Forwarder,
    /// The rules of the host, in order (what the panel shows). Only meaningful for the owner.
    pub rules: Vec<ForwardRule>,
    /// The rules were read from the host library (or are the ones kept in memory).
    pub loaded: bool,
    /// The enabled rules were started (when the connection first came up).
    pub started: bool,
    /// The UI task following the engine's events; it ends with the group.
    pub _task: Option<Task<()>>,
}

impl Drop for GroupForward {
    /// A connection nobody is on any more takes its forwards with it: listeners close and forwarded
    /// connections are aborted, so nothing keeps the SSH connection open.
    fn drop(&mut self) {
        self.forwarder.shutdown();
    }
}

/// What is done when an action of the monitor reports back.
#[derive(Clone, Debug)]
pub struct PendingAction {
    pub session_id: usize,
    /// What the toast says after the command line when it worked (`已发送`).
    pub done: &'static str,
    /// What to ask the monitor about again at once when the action is over (the list it changed).
    pub topic: Option<shellmate_monitor::Topic>,
}

/// The monitor of a connection: the engine, the actions it is running, and the task that follows what it says.
pub struct GroupMonitor {
    /// Probes the server and follows the collector while a tab of the connection shows the monitor page.
    pub monitor: Monitor,
    /// Actions that were started and have not reported yet.
    pub pending: std::collections::HashMap<ActionId, PendingAction>,
    pub(super) containers: super::monitor::container_actions::ContainerJobs,
    /// The UI task following the engine's events; it ends with the group.
    pub _task: Option<Task<()>>,
}

impl Drop for GroupMonitor {
    /// A connection nobody is on any more stops its collector, so that nothing keeps the SSH connection open.
    fn drop(&mut self) {
        self.monitor.shutdown();
    }
}

/// The connection that carries the rules of `host`: of the connections to it that have a forwarder,
/// the oldest (lowest number). The others show the same rules and take them over when it goes.
pub fn forward_owner<'a>(groups: impl IntoIterator<Item = &'a ConnGroup>, host: &HostId) -> Option<usize> {
    groups.into_iter().filter(|group| group.forward.is_some() && group.key.host() == host).map(|group| group.id).min()
}

/// Tracks prompts that block the group and distinguishes failures already waiting for input.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Prompt {
    None,
    Waiting,
    ChangedKey,
    RetryAuth,
}

/// One connection and the tabs on it.
pub struct ConnGroup {
    pub id: usize,
    pub key: PoolKey,
    /// The reconnect loop.
    pub machine: Reconnect,
    /// The live connection, if any (see the module docs).
    pub connection: Option<WeakConnection>,
    /// Shared transport RTT and its cross-window update task.
    pub(super) latency: Option<super::latency::GroupLatency>,
    /// Mosh has no SSH shell channel to retain the connection for its panels.
    pub auxiliary: Option<Connection>,
    /// How many shell channels were opened on the current connection (the next one is `+ 1`).
    pub channels: u32,
    /// What authenticated on this connection, for the next attempt.
    pub memory: Arc<AuthMemory>,
    /// Why the last attempt failed, for the progress line before the next one.
    pub last_failure: Option<String>,
    /// The last attempt ended because the user cancelled authentication.
    pub declined: bool,
    /// The running attempt was started by the user (Enter, a click), not by the countdown.
    pub manual: bool,
    /// A dialog of the running attempt may be open.
    pub(super) prompt: Prompt,
    /// The running attempt.
    pub attempt: Option<Attempt>,
    /// The countdown before the next attempt.
    pub timer: Option<Task<()>>,
    /// The SFTP session and transfer queue of the connection, shared by its tabs (`None` only if the
    /// SSH runtime could not be started). Dropping the group shuts it down, which lets the
    /// connection close with its last tab.
    pub link: Option<SftpLink>,
    /// The UI tasks that follow the link; they end with the group.
    pub link_tasks: Vec<Task<()>>,
    pub preload_after: Option<(std::time::Instant, bool)>,
    pub preload: Option<(usize, Task<()>)>,
    /// What the connection's transfer queue holds, as every one of its panels shows it.
    pub transfers: Option<Entity<TransferList>>,
    /// The dialog about names that exist.
    pub clash: ClashState,
    /// The port forwarding of the connection (`None` only if the SSH runtime could not be started).
    pub forward: Option<GroupForward>,
    /// The monitor of the connection (`None` only if the SSH runtime could not be started).
    pub monitor: Option<GroupMonitor>,
}

impl ConnGroup {
    pub fn new(id: usize, key: PoolKey, machine: Reconnect, memory: Arc<AuthMemory>) -> Self {
        Self {
            id,
            key,
            machine,
            connection: None,
            latency: None,
            auxiliary: None,
            channels: 0,
            memory,
            last_failure: None,
            declined: false,
            manual: false,
            prompt: Prompt::None,
            attempt: None,
            timer: None,
            link: None,
            link_tasks: Vec::new(),
            preload_after: None,
            preload: None,
            transfers: None,
            clash: ClashState::default(),
            forward: None,
            monitor: None,
        }
    }

    /// The connection if it is up, for a new tab to open a channel on. Not while the group is
    /// reconnecting: a connection from before the loss is not to be trusted.
    pub fn live_connection(&self) -> Option<Connection> {
        if self.machine.phase() != Phase::Idle {
            return None;
        }
        self.connection.as_ref()?.upgrade()
    }

    /// Whether a dialog of this group may be open.
    #[cfg(test)]
    pub fn has_open_prompt(&self) -> bool {
        (self.prompt != Prompt::None && self.attempt.is_some()) || self.clash.open.is_some()
    }

    /// Stops whatever is running: the attempt (and with it its questions) and the countdown.
    pub fn stop(&mut self) {
        self.attempt = None;
        self.timer = None;
        self.prompt = Prompt::None;
        self.manual = false;
    }

    /// Claims the next channel number on the current connection.
    pub fn next_channel(&mut self) -> u32 {
        self.channels += 1;
        self.channels
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    fn host(name: &str) -> Host {
        Host::new(name, format!("{name}.example.com"))
    }

    #[test]
    fn the_key_is_the_host_and_its_resolved_route() {
        let (bastion, db) = (host("bastion"), host("db"));
        let direct = PoolKey::of(std::slice::from_ref(&db), "me");
        assert_eq!(direct, PoolKey::of(std::slice::from_ref(&db), "me"), "the same host and route");
        assert_ne!(direct, PoolKey::of(&[bastion.clone(), db.clone()], "me"), "a jump host changes the route");
        assert_ne!(direct, PoolKey::of(std::slice::from_ref(&host("web")), "me"), "another host");

        let mut moved = db.clone();
        moved.addr = "db2.example.com".into();
        assert_ne!(direct, PoolKey::of(std::slice::from_ref(&moved), "me"), "the same host edited to another address");
        let mut other_port = db.clone();
        other_port.port = 2222;
        assert_ne!(direct, PoolKey::of(&[other_port], "me"));
    }

    #[test]
    fn network_proxy_changes_prevent_reusing_the_old_connection() {
        use shellmate_core::ProxyConfig;
        let mut target=host("db");let jump=host("jump");
        let key=|target:&Host,default|PoolKey::of(&[jump.clone(),target.clone()],"me").with_default_proxy(Ok(default));
        let direct=key(&target,ProxyConfig::Direct);
        assert_ne!(direct,key(&target,ProxyConfig::System));
        target.proxy=ProxyConfig::Direct;
        assert_eq!(direct,key(&target,ProxyConfig::System),"explicit direct ignores the default");
        target.proxy=ProxyConfig::System;
        assert_ne!(direct,key(&target,ProxyConfig::Direct),"target override is part of the route");
    }
    #[test]
    fn the_login_name_counts_and_the_default_user_is_resolved() {
        let mut db = host("db");
        let default = PoolKey::of(std::slice::from_ref(&db), "me");
        db.user = Some("me".into());
        assert_eq!(
            default,
            PoolKey::of(std::slice::from_ref(&db), "me"),
            "no user and the local user are the same login"
        );
        db.user = Some("root".into());
        assert_ne!(default, PoolKey::of(std::slice::from_ref(&db), "me"));
    }

    #[test]
    fn command_and_first_hop_alias_are_part_of_the_pool_key() {
        use shellmate_core::ProxyConfig;
        let mut jump = host("gateway");
        let target = host("db");
        let key = |jump: &Host| PoolKey::of(&[jump.clone(), target.clone()], "me").with_default_proxy(Ok(ProxyConfig::Direct));
        let direct = key(&jump);
        jump.proxy = ProxyConfig::Command { command: "proxy %n".into() };
        let command = key(&jump);
        assert_ne!(direct, command);
        jump.name = "other-gateway".into();
        assert_ne!(command, key(&jump));
        jump.name = "gateway".into();
        jump.proxy = ProxyConfig::Command { command: "other-proxy %n".into() };
        assert_ne!(command, key(&jump));
    }

    #[tokio::test]
    async fn dropping_a_guard_aborts_the_task() {
        let task = tokio::spawn(async { std::future::pending::<()>().await });
        let guard = AbortOnDrop::new(task.abort_handle());
        tokio::time::sleep(Duration::from_millis(10)).await;
        assert!(!task.is_finished(), "still waiting, e.g. for the user to answer a dialog");
        drop(guard);
        assert!(task.await.unwrap_err().is_cancelled());
    }

    #[tokio::test]
    async fn dropping_a_group_with_a_running_attempt_aborts_it() {
        let task = tokio::spawn(async { std::future::pending::<()>().await });
        let mut group = ConnGroup::new(1, PoolKey::of(&[host("db")], "me"), Reconnect::initial(), AuthMemory::new());
        group.attempt = Some(Attempt::new(task.abort_handle(), Vec::new()));
        group.prompt = Prompt::Waiting;
        assert!(group.has_open_prompt());
        drop(group);
        assert!(task.await.unwrap_err().is_cancelled(), "closing the last tab cancels the connection task");
    }

    #[tokio::test]
    async fn dropping_a_group_shuts_its_sftp_link_down() {
        let (link, changes, _events) = SftpLink::new(tokio::runtime::Handle::current());
        let mut group = ConnGroup::new(1, PoolKey::of(&[host("db")], "me"), Reconnect::connected(), AuthMemory::new());
        group.link = Some(link);
        assert!(!changes.is_closed(), "the link is alive while the group is");
        drop(group);
        // Closing the last tab drops the group; with the link gone nothing holds the SFTP session
        // (and through it the connection) open any more.
        assert!(changes.recv().await.is_err(), "nobody is left to report changes");
    }

    fn with_forwarding(id: usize, host: &Host) -> ConnGroup {
        let (events, _changes) = async_channel::unbounded();
        let forwarder = Forwarder::new(tokio::runtime::Handle::current(), events);
        let mut group = ConnGroup::new(
            id,
            PoolKey::of(std::slice::from_ref(host), "me"),
            Reconnect::connected(),
            AuthMemory::new(),
        );
        group.forward = Some(GroupForward { forwarder, rules: Vec::new(), loaded: false, started: false, _task: None });
        group
    }

    fn taken(port: u16) -> bool {
        let bound = std::net::TcpListener::bind(("127.0.0.1", port));
        matches!(bound, Err(err) if err.kind() == std::io::ErrorKind::AddrInUse)
    }

    #[tokio::test]
    async fn dropping_a_group_closes_the_ports_of_its_forwards() {
        use shellmate_forward::{ForwardKind, RuleId, RuleState};

        let db = host("db");
        let group = with_forwarding(1, &db);
        let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let rule = ForwardRule::parse(
            RuleId::generate(),
            "proxy",
            ForwardKind::Dynamic,
            &format!("127.0.0.1:{port}"),
            "",
            true,
        )
        .unwrap();
        let forwarder = group.forward.as_ref().unwrap().forwarder.clone();
        assert_eq!(forwarder.start(rule), RuleState::WaitingReconnect, "no connection was announced to the engine");
        assert!(taken(port), "the rule holds its port");

        // The last tab closes: the group goes, and nothing keeps the port (or, through the forwarded
        // connections, the SSH connection) any longer, even though the forwarder is still referenced here.
        drop(group);
        for _ in 0..100 {
            if !taken(port) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(!taken(port), "the port is free again");
        assert_eq!(forwarder.running_rules(), 0);
    }

    #[tokio::test]
    async fn the_oldest_connection_to_a_host_carries_its_rules_and_the_next_takes_over() {
        let (db, web) = (host("db"), host("web"));
        let (first, second, other) = (with_forwarding(3, &db), with_forwarding(5, &db), with_forwarding(1, &web));
        let mut without =
            ConnGroup::new(2, PoolKey::of(std::slice::from_ref(&db), "me"), Reconnect::connected(), AuthMemory::new());
        without.forward = None;
        let mut groups = vec![second, other, without, first];
        assert_eq!(forward_owner(&groups, &db.id), Some(3), "the lowest number among those with a forwarder");
        assert_eq!(forward_owner(&groups, &web.id), Some(1), "each host has its own");
        assert_eq!(forward_owner(&groups, &host("nobody").id), None);

        groups.retain(|group| group.id != 3);
        assert_eq!(forward_owner(&groups, &db.id), Some(5), "when the owner goes the next one carries the rules");
        groups.retain(|group| group.key.host() != &db.id);
        assert_eq!(forward_owner(&groups, &db.id), None);
    }

    #[tokio::test]
    async fn stopping_a_group_cancels_the_attempt_and_forgets_the_prompt() {
        let task = tokio::spawn(async { std::future::pending::<()>().await });
        let mut group = ConnGroup::new(1, PoolKey::of(&[host("db")], "me"), Reconnect::initial(), AuthMemory::new());
        group.attempt = Some(Attempt::new(task.abort_handle(), Vec::new()));
        group.prompt = Prompt::Waiting;
        group.stop();
        assert!(!group.has_open_prompt());
        assert!(task.await.unwrap_err().is_cancelled());
    }

    #[test]
    fn channel_numbers_count_up_per_connection() {
        let mut group = ConnGroup::new(1, PoolKey::of(&[host("db")], "me"), Reconnect::connected(), AuthMemory::new());
        assert_eq!((group.next_channel(), group.next_channel(), group.next_channel()), (1, 2, 3));
    }

    #[test]
    fn a_group_without_a_connection_has_none_to_share() {
        let group = ConnGroup::new(1, PoolKey::of(&[host("db")], "me"), Reconnect::connected(), AuthMemory::new());
        assert!(group.live_connection().is_none());
    }
}
