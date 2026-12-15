//! A connection to an SSH server, directly or through ProxyJump hops.

use std::borrow::Cow;
use std::net::SocketAddr;
use std::sync::{Arc, Weak};
use std::time::Duration;

use russh::client::{self, Handle};
use russh::keys::Algorithm;
use russh::{Disconnect, Preferred};
use shellmate_core::{AuthMethod, FingerprintState, PtyDims};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::runtime;

use crate::auth::{AuthContext, authenticate};
use crate::config::{ConnectEvent, ConnectOptions, Route, SshHost};
use crate::error::SshError;
use crate::handler::{ClientHandler, Shared};
use crate::interact::HostKeyInfo;
use crate::known_hosts::KnownHosts;
use crate::proxy::FirstHop;
use crate::proxy_command::{Process, RunningCommand};
use crate::shell::PendingShell;
use crate::watchdog::Watchdog;

/// What is known about one hop of an established connection.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HopInfo {
    /// Host name or address as configured.
    pub host: String,
    /// TCP port.
    pub port: u16,
    /// Login name.
    pub user: String,
    /// The host key the hop presented.
    pub host_key: HostKeyInfo,
    /// `Known` if `known_hosts` already vouched for it; `New` / `Changed` if the user had to confirm.
    pub host_key_state: FingerprintState,
    /// Method that authenticated us; `None` if the server wanted no credentials.
    pub auth: Option<AuthMethod>,
    /// The private key file that authenticated us (key authentication only).
    pub key_file: Option<std::path::PathBuf>,
}

pub(crate) struct Inner {
    /// The watchdog budget this connection was made with, used again for opening shells, subsystems
    /// and forwarding channels.
    pub(crate) watchdog_limit: Duration,
    pub handle: Handle<ClientHandler>,
    pub(crate) latency: crate::latency::Cache,
    pub(crate) keepalive_interval: Duration,
    pub shared: Arc<Shared>,
    pub runtime: runtime::Handle,
    shell_integration: tokio::sync::OnceCell<bool>,
    /// Every hop from the first jump host to this one.
    hops: Vec<HopInfo>,
    peer: Option<SocketAddr>,
    _command: Option<RunningCommand>,
    /// The previous hop; kept alive because this connection is tunnelled through it.
    _via: Option<Connection>,
}

/// An authenticated SSH connection that can host several shell channels.
///
/// Cloning is cheap and shares the connection; it closes when the last clone
/// and the last channel opened on it are dropped.
#[derive(Clone)]
pub struct Connection {
    pub(crate) inner: Arc<Inner>,
}

impl Connection {
    /// Whether two handles refer to the same authenticated transport generation.
    pub fn same_transport(&self,other:&Self)->bool{Arc::ptr_eq(&self.inner,&other.inner)}
    /// Connects along `route`: every jump host and the target get the same
    /// host key check and authentication. Must run inside the tokio runtime
    /// (see [`SshRuntime::connect`](crate::SshRuntime::connect)).
    ///
    /// The whole attempt has a time budget ([`ConnectOptions::connect_watchdog`]) that does not
    /// run while the user is being asked something; running out gives [`SshError::Timeout`].
    pub async fn connect(route: Route, options: ConnectOptions) -> Result<Connection, SshError> {
        let watchdog = Watchdog::new(options.connect_watchdog);
        watchdog.guard(Self::connect_hops(route, &options, &watchdog)).await
    }

    /// Verify and authenticate the route, then disconnect without opening any session channel.
    /// Used by the host editor's connection test; host-key decisions use the normal verifier.
    pub async fn test(route: Route, options: ConnectOptions) -> Result<Option<shellmate_core::AuthMethod>, SshError> {
        let connection = Self::connect(route, options).await?;
        let method = connection.target().auth;
        connection.disconnect().await;
        Ok(method)
    }

    /// Like [`connect`](Self::connect), and also opens a shell channel with a PTY of size `dims`,
    /// all within one watchdog budget.
    pub async fn connect_with_shell(
        route: Route,
        options: ConnectOptions,
        dims: PtyDims,
    ) -> Result<(Connection, PendingShell), SshError> {
        let watchdog = Watchdog::new(options.connect_watchdog);
        watchdog
            .guard(async {
                let connection = Self::connect_hops(route, &options, &watchdog).await?;
                let shell = PendingShell::open(connection.clone(), dims).await?;
                Ok((connection, shell))
            })
            .await
    }

    /// Connect and open the initial integrated shell within one watchdog budget.
    pub async fn connect_with_integrated_shell(route:Route,options:ConnectOptions,dims:PtyDims)->Result<(Connection,PendingShell),SshError>{
        let watchdog=Watchdog::new(options.connect_watchdog);
        watchdog.guard(async{
            let connection=Self::connect_hops(route,&options,&watchdog).await?;
            let shell=connection.open_integrated_shell(dims).await?;
            Ok((connection,shell))
        }).await
    }

    async fn connect_hops(route: Route, options: &ConnectOptions, watchdog: &Watchdog) -> Result<Connection, SshError> {
        let runtime = runtime::Handle::try_current().map_err(|_| SshError::Connect {
            host: route.target.host.clone(),
            port: route.target.port,
            reason: "SSH 运行时未启动".into(),
        })?;
        let Route { via, target, proxy } = route;
        let policy = proxy.effective(&options.default_proxy).map_err(SshError::Proxy)?;
        let first = via.first().unwrap_or(&target);
        let proxy = crate::proxy::resolve(policy, &first.host, first.port, options.connect_timeout).await?;
        let mut previous: Option<Connection> = None;
        let total = via.len() + 1;
        for (index, hop) in via.into_iter().chain(std::iter::once(target)).enumerate() {
            let is_jump = index + 1 < total;
            previous = Some(connect_hop(&hop, previous.take(), is_jump, options, &runtime, watchdog, &proxy).await?);
        }
        previous.ok_or(SshError::NoAuthMethod)
    }

    /// Hops from the first jump host to the target; the last entry is this connection.
    pub fn hops(&self) -> &[HopInfo] {
        &self.inner.hops
    }

    /// The server this connection ends at.
    pub fn target(&self) -> &HopInfo {
        self.inner.hops.last().expect("a connection has at least one hop")
    }

    /// Actual TCP peer of a direct connection (never re-resolves the hostname).
    /// A channel through a jump host has no directly reached TCP peer here.
    pub fn peer_addr(&self) -> Option<SocketAddr> {self.inner.peer}

    /// Whether the transport is gone.
    pub fn is_closed(&self) -> bool {
        self.inner.handle.is_closed()
    }

    /// Why the transport ended, if it did.
    pub fn disconnect_reason(&self) -> Option<String> {
        self.inner.shared.disconnect_reason()
    }

    /// Opens a session channel with a PTY (`xterm-256color`) and starts the
    /// user's shell. Output only flows once [`PendingShell::start`] is called,
    /// so the caller can attach a sink first.
    pub async fn open_shell(&self, dims: PtyDims) -> Result<PendingShell, SshError> {
        Watchdog::new(self.inner.watchdog_limit).guard(PendingShell::open(self.clone(), dims)).await
    }
    /// Open a zsh/bash session with temporary prompt markers when the server
    /// permits exec. Unsupported/restricted servers retain the ordinary shell.
    pub async fn open_integrated_shell(&self, dims:PtyDims)->Result<PendingShell,SshError>{
        if std::env::var_os("SHELLMATE_SHELL_INTEGRATION").is_some_and(|v|v=="0") {return self.open_shell(dims).await;}
        let supported=self.inner.shell_integration.get_or_init(||async{
            self.exec_with(shellmate_core::shell_integration::PROBE,crate::ExecOptions{timeout:Duration::from_secs(2),max_output:4096}).await
                .is_ok_and(|p|p.status.success()&&!p.truncated&&p.stdout_text().lines().any(|s|s=="SHELLMATE_SHELL_V1"))
        }).await;
        if *supported {
            let command=shellmate_core::shell_integration::remote_command();
            match self.open_pty_command(dims,&command).await {
                Ok(shell)=>return Ok(shell),
                Err(SshError::Channel(_))=>{},
                Err(error)=>return Err(error),
            }
        }
        self.open_shell(dims).await
    }
    /// Start a program on an independent PTY channel of this authenticated transport.
    pub async fn open_pty_command(&self,dims:PtyDims,command:&str)->Result<PendingShell,SshError>{
        Watchdog::new(self.inner.watchdog_limit).guard(PendingShell::open_command(self.clone(),dims,Some(command))).await
    }

    /// A handle that does not keep the connection open: it closes with its last channel (and
    /// the last [`Connection`] clone), like a pool entry.
    pub fn downgrade(&self) -> WeakConnection {
        WeakConnection(Arc::downgrade(&self.inner))
    }

    /// Sends a disconnect message and closes the transport.
    pub async fn disconnect(&self) {
        let _ = self.inner.handle.disconnect(Disconnect::ByApplication, "", "en").await;
    }

    /// Resolves once the transport is closed: at once when the session reports its end, and
    /// otherwise within a quarter of a second (the transport is also looked at from time to time).
    pub async fn closed(&self) {
        let mut ended = self.inner.shared.closed.watch();
        while !self.is_closed() {
            tokio::select! {
                // An error means the flag is gone with the connection, which is as good as closed.
                _ = ended.wait_for(|ended| *ended) => return,
                () = tokio::time::sleep(Duration::from_millis(250)) => {}
            }
        }
    }
}

/// A non-owning reference to a [`Connection`], for pools and bookkeeping.
#[derive(Clone, Debug)]
pub struct WeakConnection(Weak<Inner>);

impl WeakConnection {
    /// The connection, if it is still open for business (some channel or clone keeps it alive
    /// and the transport is up).
    pub fn upgrade(&self) -> Option<Connection> {
        self.0.upgrade().map(|inner| Connection { inner }).filter(|connection| !connection.is_closed())
    }
}

impl std::fmt::Debug for Connection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let target = self.target();
        write!(f, "Connection({}@{}:{})", target.user, target.host, target.port)
    }
}

/// Opens the transport to `host` (TCP, or a direct-tcpip channel of `via`),
/// then verifies its key and authenticates.
#[allow(clippy::too_many_arguments)]
async fn connect_hop(
    host: &SshHost,
    via: Option<Connection>,
    is_jump: bool,
    options: &ConnectOptions,
    runtime: &runtime::Handle,
    watchdog: &Watchdog,
    transport: &FirstHop,
) -> Result<Connection, SshError> {
    options.emit(ConnectEvent::Connecting {
        host: host.host.clone(),
        port: host.port,
        via: via.as_ref().map(|c| c.target().host.clone()),
    });

    match via {
        None => {
            let routes = match transport {
                FirstHop::Command(template) => {
                    options.emit(ConnectEvent::ProxySelected { description: "ProxyCommand".into() });
                    let (started, first_byte) = tokio::sync::oneshot::channel();
                    let (process, stream) = Process::start(template, host, started)
                        .map_err(|err| as_jump_error(err, host, is_jump))?;
                    let handshake = handshake(stream, host, None, options, runtime, watchdog, Peer::Command(Box::new(process)));
                    tokio::pin!(handshake);
                    // The helper may be waiting for a browser login. Resume the normal
                    // SSH budget as soon as any SSH bytes arrive on its stdout.
                    let pause = watchdog.pause();
                    let result = tokio::select! {
                        result = &mut handshake => result,
                        startup = tokio::time::timeout(options.proxy_command_timeout, first_byte) => {
                            drop(pause);
                            if startup.is_err() {
                                Err(SshError::ProxyUnavailable(format!("等待 ProxyCommand 建立通道超时（{} 秒）", options.proxy_command_timeout.as_secs())))
                            } else {
                                handshake.await
                            }
                        }
                    };
                    return result.map_err(|err| as_jump_error(err, host, is_jump));
                }
                FirstHop::Sockets(routes) => routes,
            };
            let (stream, peer) = crate::proxy::open_socket(routes, &host.host, host.port, options).await?;
            handshake(stream, host, None, options, runtime, watchdog, Peer::Socket(peer)).await.map_err(|err| as_jump_error(err, host, is_jump))
        }
        Some(jump) => {
            let opened =
                jump.inner.handle.channel_open_direct_tcpip(host.host.clone(), host.port.into(), "127.0.0.1", 0);
            let channel = match tokio::time::timeout(options.connect_timeout, opened).await {
                Err(_) => {
                    return Err(SshError::ConnectTimeout {
                        host: host.host.clone(),
                        port: host.port,
                        secs: options.connect_timeout.as_secs(),
                    });
                }
                Ok(Err(err)) => {
                    return Err(SshError::Connect {
                        host: host.host.clone(),
                        port: host.port,
                        reason: format!("经由 {} 转发失败：{err}", jump.target().host),
                    });
                }
                Ok(Ok(channel)) => channel,
            };
            handshake(channel.into_stream(), host, Some(jump), options, runtime, watchdog, Peer::Socket(None))
                .await
                .map_err(|err| as_jump_error(err, host, is_jump))
        }
    }
}

/// Failures after the transport is up name the jump host they happened on.
fn as_jump_error(err: SshError, host: &SshHost, is_jump: bool) -> SshError {
    if is_jump { SshError::Jump { host: host.host.clone(), port: host.port, source: Box::new(err) } } else { err }
}

enum Peer {
    Socket(Option<SocketAddr>),
    Command(Box<Process>),
}

/// SSH handshake, host key check and authentication over an open transport.
async fn handshake<S>(
    stream: S,
    host: &SshHost,
    via: Option<Connection>,
    options: &ConnectOptions,
    runtime: &runtime::Handle,
    watchdog: &Watchdog,
    mut peer: Peer,
) -> Result<Connection, SshError>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let shared = Arc::new(Shared::default());
    let known_hosts = KnownHosts::new(options.known_hosts.clone());
    let recorded = known_hosts.recorded_algorithms(&host.host, host.port).unwrap_or_default();
    let config = Arc::new(client::Config {
        keepalive_interval: Some(options.keepalive_interval),
        keepalive_max: options.keepalive_max,
        preferred: Preferred {
            key: Cow::Owned(prefer_recorded(&Preferred::DEFAULT.key, &recorded)),
            ..Preferred::default()
        },
        ..Default::default()
    });
    let handler = ClientHandler {
        host: host.host.clone(),
        port: host.port,
        known_hosts,
        verifier: options.verifier.clone(),
        options: options.clone(),
        shared: shared.clone(),
        watchdog: watchdog.clone(),
    };

    let mut handle = match client::connect_stream(config, stream, handler).await {
        Ok(handle) => handle,
        Err(err) => return Err(match &mut peer {
            Peer::Command(process) => process.handshake_error(err.into()).await,
            _ => err.into(),
        }),
    };
    let ctx = AuthContext {
        prompter: options.prompter.as_ref(),
        ssh_dir: &options.ssh_dir,
        agent_socket: options.agent_socket.as_deref(),
        watchdog,
    };
    let auth = authenticate(&mut handle, host, &ctx).await?;
    options.emit(ConnectEvent::Authenticated {
        host: host.host.clone(),
        port: host.port,
        user: host.user.clone(),
        method: auth.method,
        key_file: auth.key_file.clone(),
    });

    let record = shared.host_key().ok_or_else(|| SshError::Handshake("服务器没有提供主机密钥".into()))?;
    let mut hops = via.as_ref().map(|v| v.inner.hops.clone()).unwrap_or_default();
    hops.push(HopInfo {
        host: host.host.clone(),
        port: host.port,
        user: host.user.clone(),
        host_key: record.key,
        host_key_state: record.state,
        auth: auth.method,
        key_file: auth.key_file,
    });
    let (peer, command) = match peer {
        Peer::Socket(addr) => (addr, None),
        Peer::Command(process) => (None, Some(process.until_closed(shared.closed.watch()))),
    };
    Ok(Connection { inner: Arc::new(Inner { latency: Default::default(), keepalive_interval: options.keepalive_interval, shell_integration:Default::default(), watchdog_limit: options.connect_watchdog, handle, shared, runtime: runtime.clone(), hops, peer, _command: command, _via: via }) })
}

/// Moves the algorithms we already have a recorded key for to the front, so
/// the server presents a key `known_hosts` can check.
fn prefer_recorded(default: &[Algorithm], recorded: &[Algorithm]) -> Vec<Algorithm> {
    fn same_family(a: &Algorithm, b: &Algorithm) -> bool {
        match (a, b) {
            (Algorithm::Rsa { .. }, Algorithm::Rsa { .. }) => true,
            _ => a == b,
        }
    }
    let (mut front, back): (Vec<_>, Vec<_>) =
        default.iter().cloned().partition(|alg| recorded.iter().any(|known| same_family(alg, known)));
    front.extend(back);
    front
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recorded_algorithms_are_offered_first() {
        let default = Preferred::DEFAULT.key;
        let ecdsa = Algorithm::Ecdsa { curve: russh::keys::EcdsaCurve::NistP256 };

        let order = prefer_recorded(&default, std::slice::from_ref(&ecdsa));
        assert_eq!(order[0], ecdsa);
        assert_eq!(order.len(), default.len(), "nothing is dropped, only reordered");

        // All RSA signature variants belong to one recorded key type.
        let order = prefer_recorded(&default, &[Algorithm::Rsa { hash: None }]);
        assert!(order[..3].iter().all(|alg| matches!(alg, Algorithm::Rsa { .. })), "{order:?}");

        assert_eq!(prefer_recorded(&default, &[]), default.to_vec());
    }
}
