//! Description of what to connect to and how.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use shellmate_core::{AuthMethod, FingerprintState, Host, Protocol};

use crate::error::SshError;
use crate::interact::{HostKeyInfo, HostKeyVerifier, Prompter};
use crate::known_hosts::KnownHosts;
use shellmate_core::Secret;

/// One SSH server and how to authenticate to it.
#[derive(Clone, Debug)]
pub struct SshHost {
    /// Host name or IP address.
    pub host: String,
    /// TCP port.
    pub port: u16,
    /// Login name.
    pub user: String,
    /// Authentication methods in the order they are tried; the first is the configured
    /// one, the rest are fallbacks (a failing fallback never replaces the configured
    /// method's error, and cancelling a fallback prompt just stops trying). The
    /// server's supported methods are respected: methods it does not offer are skipped.
    pub auth: Vec<AuthMethod>,
    /// Private key file for [`AuthMethod::PrivateKey`]. Without it the
    /// default keys of the SSH directory (`id_ed25519`, `id_ecdsa`, `id_rsa`) are tried.
    pub identity_file: Option<PathBuf>,
    /// Password already known (for example from the keychain). Used for the
    /// first password attempt; later attempts ask the [`Prompter`].
    pub password: Option<Secret>,
    /// Passphrase of the private key already known; used for the first attempt.
    pub passphrase: Option<Secret>,
    /// OpenSSH-style `ProxyCommand` template, if configured.
    pub proxy_command: Option<String>,
}

impl SshHost {
    /// A host authenticating with the single method `auth`.
    pub fn new(host: impl Into<String>, port: u16, user: impl Into<String>, auth: AuthMethod) -> Self {
        Self {
            host: host.into(),
            port,
            user: user.into(),
            auth: vec![auth],
            identity_file: None,
            password: None,
            passphrase: None,
            proxy_command: None,
        }
    }

    /// Sets the private key file.
    pub fn with_identity_file(mut self, path: impl Into<PathBuf>) -> Self {
        self.identity_file = Some(path.into());
        self
    }

    /// Sets a known password.
    pub fn with_password(mut self, password: Secret) -> Self {
        self.password = Some(password);
        self
    }

    /// Sets a known key passphrase.
    pub fn with_passphrase(mut self, passphrase: Secret) -> Self {
        self.passphrase = Some(passphrase);
        self
    }

    /// Sets an OpenSSH-style `ProxyCommand` template.
    pub fn with_proxy_command(mut self, command: impl Into<String>) -> Self {
        self.proxy_command = Some(command.into());
        self
    }

    /// Also tries `method` if the previous ones fail.
    pub fn with_fallback(mut self, method: AuthMethod) -> Self {
        if !self.auth.contains(&method) {
            self.auth.push(method);
        }
        self
    }
}

/// Secrets known for one host, e.g. read from the keychain.
#[derive(Clone, Debug, Default)]
pub struct HostSecrets {
    /// Saved login password.
    pub password: Option<Secret>,
    /// Saved passphrase of the host's private key.
    pub passphrase: Option<Secret>,
}

impl SshHost {
    /// Connection settings of a saved host. `default_user` is used when the
    /// host has no user (OpenSSH uses the local user name then).
    pub fn from_host(host: &Host, default_user: &str, secrets: HostSecrets) -> Result<Self, SshError> {
        if !matches!(host.protocol, Protocol::Ssh | Protocol::Mosh) {
            return Err(SshError::Unsupported(format!(
                "主机「{}」使用 {} 协议，目前只能连接 SSH 主机",
                host.name,
                host.protocol.label()
            )));
        }
        Ok(Self {
            host: host.addr.clone(),
            port: host.port,
            user: host.user.clone().unwrap_or_else(|| default_user.to_string()),
            auth: auth_chain(host.auth),
            identity_file: host.identity_file.clone(),
            password: secrets.password,
            passphrase: secrets.passphrase,
            proxy_command: host.proxy_command.clone(),
        })
    }
}

/// The methods to try for a host configured with `configured`, in OpenSSH's default order:
/// the configured one, the other public-key source (ssh-agent and the default key files
/// stand in for each other), then keyboard-interactive and password. Methods the server
/// does not offer are skipped at connect time, and a failure is always reported for the
/// configured method.
fn auth_chain(configured: AuthMethod) -> Vec<AuthMethod> {
    let other_key_source = match configured {
        AuthMethod::Agent => Some(AuthMethod::PrivateKey),
        AuthMethod::PrivateKey => Some(AuthMethod::Agent),
        AuthMethod::Password | AuthMethod::KeyboardInteractive => None,
    };
    let mut chain = vec![configured];
    chain.extend(other_key_source);
    for method in [AuthMethod::KeyboardInteractive, AuthMethod::Password] {
        if !chain.contains(&method) {
            chain.push(method);
        }
    }
    chain
}

/// The path to a server: optional jump hosts (ProxyJump) and the target.
#[derive(Clone, Debug)]
pub struct Route {
    /// Proxy for the first hop of this entire route.
    pub proxy: shellmate_core::ProxyConfig,
    /// Jump hosts in connection order. Every hop is verified and authenticated.
    pub via: Vec<SshHost>,
    /// The server the session finally runs on.
    pub target: SshHost,
}

impl Route {
    /// Connects to `target` directly.
    pub fn direct(target: SshHost) -> Self {
        Self { via: Vec::new(), target, proxy: shellmate_core::ProxyConfig::Direct }
    }

    /// Builds the route from a resolved connection chain (jump hosts first, the
    /// target last), as returned by the host store's `resolve_route`.
    /// `secrets` is asked once per host for its saved password / passphrase.
    pub fn from_hosts(
        hosts: &[Host],
        default_user: &str,
        mut secrets: impl FnMut(&Host) -> HostSecrets,
    ) -> Result<Self, SshError> {
        let (target, via) = hosts.split_last().ok_or_else(|| SshError::Unsupported("没有可连接的主机".into()))?;
        let mut convert = |host: &Host| SshHost::from_host(host, default_user, secrets(host));
        let via = via.iter().map(&mut convert).collect::<Result<Vec<_>, _>>()?;
        Ok(Self { via, target: convert(target)?, proxy: if target.protocol == Protocol::Ssh {target.proxy.clone()} else {shellmate_core::ProxyConfig::Direct} })
    }

    /// Goes through `jump` first (appended after earlier jump hosts).
    pub fn via(mut self, jump: SshHost) -> Self {
        self.via.push(jump);
        self
    }
}

/// Progress of [`Connection::connect`](crate::Connection::connect), one event
/// per step and per hop, for the "connecting..." lines of the UI.
#[derive(Clone, Debug, PartialEq, Eq)]
#[allow(missing_docs)] // the fields of the struct variants are named after what they hold
pub enum ConnectEvent {
    /// Selected network proxy (address only; no credentials).
    ProxySelected { description: String },
    /// Launching a local `ProxyCommand` transport.
    ProxyCommand { command: String },
    /// Opening the transport to a hop; `via` is the previous hop, if any.
    Connecting { host: String, port: u16, via: Option<String> },
    /// The hop's host key was accepted. `saved` is false if `known_hosts`
    /// could not be written (the connection continues anyway).
    HostKeyVerified { host: String, port: u16, key: HostKeyInfo, state: FingerprintState, saved: bool },
    /// The hop authenticated us. `method` is `None` if the server needed no credentials;
    /// `key_file` is the private key file that did it (key authentication only).
    Authenticated { host: String, port: u16, user: String, method: Option<AuthMethod>, key_file: Option<PathBuf> },
}

/// Callback receiving [`ConnectEvent`]s; may be called from any runtime thread.
pub type EventCallback = Arc<dyn Fn(ConnectEvent) + Send + Sync>;

/// Environment and callbacks of a connection attempt.
#[derive(Clone)]
pub struct ConnectOptions {
    /// App default used for inherited route policies.
    pub default_proxy: shellmate_core::ProxyConfig,
    /// Asked about new and changed host keys.
    pub verifier: Arc<dyn HostKeyVerifier>,
    /// Asked for passwords, passphrases and keyboard-interactive answers.
    pub prompter: Arc<dyn Prompter>,
    /// `known_hosts` file; default `~/.ssh/known_hosts`.
    pub known_hosts: PathBuf,
    /// Directory searched for default private keys; default `~/.ssh`.
    pub ssh_dir: PathBuf,
    /// ssh-agent socket; `None` reads `SSH_AUTH_SOCK` when the agent is needed.
    pub agent_socket: Option<PathBuf>,
    /// Limit for establishing each TCP connection (the handshake, which may
    /// wait for the user, is not covered).
    pub connect_timeout: Duration,
    /// Budget for the non-interactive part of a whole attempt (TCP connect, handshake,
    /// authentication, every jump hop, opening the shell); waiting for the user does not count.
    pub connect_watchdog: Duration,
    /// Keepalive probe interval once connected.
    pub keepalive_interval: Duration,
    /// Unanswered probes before the connection is declared dead.
    pub keepalive_max: usize,
    /// Progress callback.
    pub on_event: Option<EventCallback>,
}

impl ConnectOptions {
    /// Options using the user's real `~/.ssh` and `SSH_AUTH_SOCK`, keepalive
    /// 30 s × 3 and a 15 s TCP connect timeout.
    pub fn new(verifier: Arc<dyn HostKeyVerifier>, prompter: Arc<dyn Prompter>) -> Self {
        let ssh_dir = std::env::home_dir().unwrap_or_default().join(".ssh");
        Self {
            verifier,
            prompter,
            known_hosts: KnownHosts::default_path(),
            ssh_dir,
            agent_socket: None,
            default_proxy: shellmate_core::ProxyConfig::Direct,
            connect_timeout: Duration::from_secs(15),
            connect_watchdog: Duration::from_secs(20),
            keepalive_interval: Duration::from_secs(30),
            keepalive_max: 3,
            on_event: None,
        }
    }

    /// Uses another `known_hosts` file.
    pub fn with_known_hosts(mut self, path: impl Into<PathBuf>) -> Self {
        self.known_hosts = path.into();
        self
    }

    /// Searches another directory for default private keys.
    pub fn with_ssh_dir(mut self, dir: impl Into<PathBuf>) -> Self {
        self.ssh_dir = dir.into();
        self
    }

    /// Talks to the ssh-agent at `socket` instead of `SSH_AUTH_SOCK`.
    pub fn with_agent_socket(mut self, socket: impl Into<PathBuf>) -> Self {
        self.agent_socket = Some(socket.into());
        self
    }

    /// Sets the watchdog budget (20 s by default).
    pub fn with_connect_watchdog(mut self, limit: Duration) -> Self {
        self.connect_watchdog = limit;
        self
    }

    /// Receives progress events.
    pub fn with_event_handler(mut self, handler: impl Fn(ConnectEvent) + Send + Sync + 'static) -> Self {
        self.on_event = Some(Arc::new(handler));
        self
    }

    pub(crate) fn emit(&self, event: ConnectEvent) {
        if let Some(callback) = &self.on_event {
            callback(event);
        }
    }
}

impl std::fmt::Debug for ConnectOptions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ConnectOptions")
            .field("known_hosts", &self.known_hosts)
            .field("ssh_dir", &self.ssh_dir)
            .field("agent_socket", &self.agent_socket)
            .field("connect_timeout", &self.connect_timeout)
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    fn host(name: &str, port: u16, user: Option<&str>, auth: AuthMethod) -> Host {
        let mut host = Host::new(name, format!("{name}.example.com"));
        host.port = port;
        host.user = user.map(String::from);
        host.auth = auth;
        host
    }

    #[test]
    fn route_follows_the_chain_order_and_maps_every_field() {
        let mut target = host("db", 22, Some("dba"), AuthMethod::PrivateKey);
        target.identity_file = Some(PathBuf::from("/keys/db"));
        let chain = [
            host("outer", 2222, None, AuthMethod::Agent),
            host("inner", 22, Some("ops"), AuthMethod::Password),
            target,
        ];

        let mut asked = Vec::new();
        let route = Route::from_hosts(&chain, "me", |h| {
            asked.push(h.name.clone());
            HostSecrets {
                password: (h.name == "inner").then(|| Secret::new("pw")),
                passphrase: (h.name == "db").then(|| Secret::new("phrase")),
            }
        })
        .unwrap();

        assert_eq!(asked, ["outer", "inner", "db"], "secrets are requested once per host, in connection order");
        assert_eq!(route.via.len(), 2);
        let (outer, inner, db) = (&route.via[0], &route.via[1], &route.target);
        assert_eq!((outer.host.as_str(), outer.port, outer.user.as_str()), ("outer.example.com", 2222, "me"));
        assert_eq!(outer.auth[0], AuthMethod::Agent);
        assert_eq!((inner.user.as_str(), inner.auth[0]), ("ops", AuthMethod::Password));
        assert_eq!(inner.password.as_ref().map(Secret::expose), Some("pw"));
        assert!(outer.password.is_none() && inner.passphrase.is_none());
        assert_eq!((db.user.as_str(), db.identity_file.as_deref()), ("dba", Some(std::path::Path::new("/keys/db"))));
        assert_eq!(db.passphrase.as_ref().map(Secret::expose), Some("phrase"));
    }

    #[test]
    fn fallbacks_follow_openssh_order() {
        use AuthMethod::*;
        assert_eq!(auth_chain(Agent), [Agent, PrivateKey, KeyboardInteractive, Password]);
        assert_eq!(auth_chain(PrivateKey), [PrivateKey, Agent, KeyboardInteractive, Password]);
        assert_eq!(auth_chain(Password), [Password, KeyboardInteractive], "no key sources for a password host");
        assert_eq!(auth_chain(KeyboardInteractive), [KeyboardInteractive, Password]);
    }

    #[test]
    fn single_host_is_a_direct_route() {
        let route = Route::from_hosts(&[host("web", 22, Some("deploy"), AuthMethod::Password)], "me", |_| {
            HostSecrets::default()
        })
        .unwrap();
        assert!(route.via.is_empty());
        assert_eq!(route.target.host, "web.example.com");
    }

    #[test]
    fn empty_chain_is_an_error() {
        let err = Route::from_hosts(&[], "me", |_| HostSecrets::default()).unwrap_err();
        assert!(matches!(err, SshError::Unsupported(_)), "{err}");
    }

    #[test]
    fn ssh_and_mosh_hosts_use_ssh_but_serial_does_not() {
        let mut serial = host("esp", 0, None, AuthMethod::PrivateKey);
        serial.protocol = Protocol::Serial;
        let mut mosh = host("dev", 22, None, AuthMethod::Agent);
        mosh.protocol = Protocol::Mosh;

        let err = Route::from_hosts(&[serial], "me", |_| HostSecrets::default()).unwrap_err();
        assert_eq!(err.to_string(), "无法连接：主机「esp」使用 串口 协议，目前只能连接 SSH 主机");
        assert!(Route::from_hosts(&[mosh], "me", |_|HostSecrets::default()).is_ok());
    }
}
