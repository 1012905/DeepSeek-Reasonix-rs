//! Port-forward rules bound to one live SSH session: the declared set, its
//! lifecycle across reconnects, and the typed reasons a forward cannot start.
//! Maps to Go's `internal/platform/remote/forward`.
//!
//! A `-L` listener survives a reconnect so a forwarded serve URL keeps its
//! port; a `-R` listener dies with the connection and is re-registered, at the
//! same port when the spec asked for an ephemeral one.

use std::collections::BTreeMap;
use std::fmt;
use std::future::Future;
use std::net::IpAddr;
use std::pin::Pin;
use std::sync::Arc;

use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt as _, copy};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

use crate::dial::{ByteStream, CloseFuture, EstablishedSession};

/// The direction of one forward. Go declares exactly these two: `forward.go`
/// has no dynamic (`-D`) arm, so neither does this enum.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Direction {
    #[default]
    Local,
    Remote,
}

impl Direction {
    pub fn as_str(self) -> &'static str {
        match self {
            Direction::Local => "local",
            Direction::Remote => "remote",
        }
    }

    fn short(self) -> &'static str {
        match self {
            Direction::Local => "L",
            Direction::Remote => "R",
        }
    }
}

impl fmt::Display for Direction {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Which half of a spec an address error names.
pub const BIND: &str = "bind";
pub const TARGET: &str = "target";

/// Why a forward could not be declared, started, or found. Go's three sentinels
/// — `ErrBindBusy`, `ErrDuplicateForward`, `ErrNotAttached` — are the arms a
/// caller must keep apart after registration; the rest are the refusals Go
/// builds with `fmt.Errorf` and this crate is not allowed to leave as text.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ForwardError {
    #[error("remote: forward direction must be local (-L) or remote (-R), got {value:?}")]
    InvalidDirection { value: String },
    #[error("remote: forward: empty spec")]
    EmptySpec,
    #[error("remote: forward: cannot parse spec {value:?}")]
    UnparsableSpec { value: String },
    #[error("remote: forward: empty target host in {value:?}")]
    EmptyTargetHost { value: String },
    #[error("remote: forward: invalid {part} address {value:?}: host is required")]
    HostRequired { part: &'static str, value: String },
    #[error("remote: forward: invalid {part} address {value:?}: not a host:port pair")]
    AddressShape { part: &'static str, value: String },
    #[error("remote: forward: invalid {part} address {value:?}: port must be between 1 and 65535")]
    Port { part: &'static str, value: String },
    #[error("remote: forward: duplicate name {name}")]
    Duplicate { name: String },
    #[error("remote: forward: no such forward {name}")]
    Unknown { name: String },
    #[error("remote: forward: not attached to a connection")]
    NotAttached,
    #[error("remote: forward: bind {addr} is already in use")]
    BindBusy { addr: String },
    #[error("remote: forward: bind {addr} failed: {message}")]
    Bind { addr: String, message: String },
    #[error("remote: forward: no channel to {target}: {message}")]
    TargetDial { target: String, message: String },
    #[error("remote: forward: the far side will not listen on {addr}: {message}")]
    RemoteBind { addr: String, message: String },
    #[error(
        "remote: forward: remote bind {addr} needs the connection's inbound channel inbox, which this session does not have"
    )]
    RemoteUnsupported { addr: String },
}

/// One forward rule: where its listener binds and what it reaches. Which side is
/// local and which is remote is decided by `direction`, never by the strings.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Spec {
    /// Stable id, derived from the addresses when empty.
    pub name: String,
    pub direction: Direction,
    /// `host:port`; port 0 asks for an ephemeral one.
    pub bind: String,
    /// `host:port` on the other side; port 0 is never dialable.
    pub target: String,
}

impl Spec {
    /// Rejects a malformed bind or target before a listener is registered. A
    /// bind port of 0 is an ephemeral request; a target port of 0 is not.
    pub fn validate(&self) -> Result<(), ForwardError> {
        read_address(&self.bind, BIND, true)?;
        read_address(&self.target, TARGET, false)?;
        Ok(())
    }

    /// The registration key: the given name, else `L:bind->target`.
    pub fn default_name(&self) -> String {
        if !self.name.is_empty() {
            return self.name.clone();
        }
        format!("{}:{}->{}", self.direction.short(), self.bind, self.target)
    }

    /// Whether the bind is reachable from off this machine, which a caller
    /// surfaces as a warning rather than a refusal.
    pub fn non_loopback_bind(&self) -> bool {
        read_address(&self.bind, BIND, true)
            .map(|address| non_loopback_host(&address.host))
            .unwrap_or(false)
    }

    /// Whether the bind asks for a port nobody reserved yet.
    pub fn binds_ephemeral(&self) -> bool {
        read_address(&self.bind, BIND, true).is_ok_and(|address| address.port == 0)
    }
}

fn non_loopback_host(host: &str) -> bool {
    if host.is_empty() || host == "*" {
        return true;
    }
    match host.parse::<IpAddr>() {
        Ok(ip) => !ip.is_loopback(),
        Err(_) => host != "localhost",
    }
}

struct Address {
    host: String,
    port: u16,
}

/// Go's `net.SplitHostPort` plus its range rule: an IPv6 literal needs
/// brackets, and an unbracketed address carries exactly one colon.
fn read_address(
    value: &str,
    part: &'static str,
    allow_zero: bool,
) -> Result<Address, ForwardError> {
    let text = value.trim();
    let malformed = || ForwardError::AddressShape {
        part,
        value: value.to_string(),
    };
    let (host, port_text) = if let Some(rest) = text.strip_prefix('[') {
        let Some(end) = rest.find(']') else {
            return Err(malformed());
        };
        match rest[end + 1..].strip_prefix(':') {
            Some(port) => (rest[..end].to_string(), port.to_string()),
            None => return Err(malformed()),
        }
    } else {
        let Some(split) = text.rfind(':') else {
            return Err(malformed());
        };
        let host = &text[..split];
        // A second unbracketed colon is a bare IPv6 literal, which has no port.
        if host.contains(':') {
            return Err(malformed());
        }
        (host.to_string(), text[split + 1..].to_string())
    };
    if host.is_empty() && !allow_zero {
        return Err(ForwardError::HostRequired {
            part,
            value: value.to_string(),
        });
    }
    let Ok(port) = port_text.parse::<u16>() else {
        return Err(ForwardError::Port {
            part,
            value: value.to_string(),
        });
    };
    if port == 0 && !allow_zero {
        return Err(ForwardError::Port {
            part,
            value: value.to_string(),
        });
    }
    Ok(Address { host, port })
}

/// Maps `local`/`-L`/`l` and `remote`/`-R`/`r`, case-insensitively. Anything
/// else — a dynamic forward included — is a typed refusal.
pub fn parse_direction(text: &str) -> Result<Direction, ForwardError> {
    match text.trim().to_ascii_lowercase().as_str() {
        "local" | "-l" | "l" => Ok(Direction::Local),
        "remote" | "-r" | "r" => Ok(Direction::Remote),
        _ => Err(ForwardError::InvalidDirection {
            value: text.to_string(),
        }),
    }
}

/// Parses the OpenSSH shorthands Go accepts: `8080`, `8080:host:80`, and
/// `bindHost:bindPort:host:port`. A bare port and an unqualified bind both
/// default to loopback.
pub fn parse_shorthand(direction: Direction, text: &str) -> Result<Spec, ForwardError> {
    let text = text.trim();
    if text.is_empty() {
        return Err(ForwardError::EmptySpec);
    }
    let parts: Vec<&str> = text.split(':').collect();
    let bad_port = |part: &'static str| ForwardError::Port {
        part,
        value: text.to_string(),
    };
    let (bind_host, bind_port, target_host, target_port) = match parts.len() {
        1 => {
            let port = parts[0].trim().parse::<u16>().map_err(|_| bad_port(BIND))?;
            if port == 0 {
                return Err(bad_port(TARGET));
            }
            ("127.0.0.1", port, "127.0.0.1", port)
        }
        3 => {
            let bind_port = parts[0].trim().parse::<u16>().map_err(|_| bad_port(BIND))?;
            let target_port = parts[2]
                .trim()
                .parse::<u16>()
                .map_err(|_| bad_port(TARGET))?;
            if target_port == 0 {
                return Err(bad_port(TARGET));
            }
            if parts[1].is_empty() {
                return Err(ForwardError::EmptyTargetHost {
                    value: text.to_string(),
                });
            }
            ("127.0.0.1", bind_port, parts[1], target_port)
        }
        4 => {
            let bind_port = parts[1].trim().parse::<u16>().map_err(|_| bad_port(BIND))?;
            let target_port = parts[3]
                .trim()
                .parse::<u16>()
                .map_err(|_| bad_port(TARGET))?;
            if target_port == 0 {
                return Err(bad_port(TARGET));
            }
            if parts[2].is_empty() {
                return Err(ForwardError::EmptyTargetHost {
                    value: text.to_string(),
                });
            }
            let bind_host = if parts[0].is_empty() {
                "127.0.0.1"
            } else {
                parts[0]
            };
            (bind_host, bind_port, parts[2], target_port)
        }
        _ => {
            return Err(ForwardError::UnparsableSpec {
                value: text.to_string(),
            });
        }
    };
    let spec = Spec {
        name: String::new(),
        direction,
        bind: join_host_port(bind_host, bind_port),
        target: join_host_port(target_host, target_port),
    };
    spec.validate()?;
    Ok(spec)
}

fn join_host_port(host: &str, port: u16) -> String {
    if host.contains(':') {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    }
}

/// Reports a forward's transition, handed to the hook `Set::new` was given. Go
/// routes these into the connection supervisor, which turns a failed attach into
/// a degraded status rather than a dropped connection.
#[derive(Debug, Clone)]
pub struct Event {
    pub spec: Spec,
    pub up: bool,
    /// The address actually bound, which resolves a `:0` request.
    pub bound: String,
    pub error: Option<ForwardError>,
}

/// A snapshot of one registered forward.
#[derive(Debug, Clone)]
pub struct Entry {
    pub spec: Spec,
    pub up: bool,
    pub bound: String,
    pub last_error: Option<ForwardError>,
}

pub type TargetFuture<'a> =
    Pin<Box<dyn Future<Output = Result<Box<dyn ByteStream>, ForwardError>> + Send + 'a>>;
pub type ListenFuture<'a> =
    Pin<Box<dyn Future<Output = Result<Arc<dyn RemoteListener>, ForwardError>> + Send + 'a>>;
pub type AcceptFuture<'a> = Pin<Box<dyn Future<Output = Option<Box<dyn ByteStream>>> + Send + 'a>>;

/// What a Set needs from a live connection: a channel to a forward's target, and
/// a far-side listener for a `-R` rule.
pub trait ForwardConnection: Send + Sync {
    /// Go's `ssh.Client.Dial`, which is russh's `channel_open_direct_tcpip`.
    fn dial_target(&self, target: &str) -> TargetFuture<'_>;

    /// Go's `ssh.Client.Listen`. A `-R` listener exists only where the
    /// connection routes inbound forwarded-tcpip channels; a session that
    /// cannot refuses typed via `RemoteUnsupported`.
    fn listen_remote(&self, bind: &str) -> ListenFuture<'_>;
}

/// A listener the far side opened: where it bound, the connections arriving on
/// it, and the un-listen. This is the `net.Listener` Go gets from
/// `ssh.Client.Listen`, and the seam a connector's channel inbox will back.
pub trait RemoteListener: Send + Sync {
    fn addr(&self) -> String;

    /// `None` once the far side has stopped sending connections, which every
    /// implementation answers after `close`.
    fn accept(&self) -> AcceptFuture<'_>;

    fn close(&self) -> CloseFuture<'_>;
}

/// Where a live session parks inbound forwarded-tcpip channels until the `-R`
/// listener that claimed the bind takes them. russh hands the client handler
/// every server-opened channel at once, so one shared table does the dispatch
/// Go gets from a per-listener channel on `ssh.Client`.
#[derive(Default)]
pub struct ChannelInbox {
    entries: std::sync::Mutex<BTreeMap<String, mpsc::UnboundedSender<Box<dyn ByteStream>>>>,
}

impl ChannelInbox {
    pub fn new() -> Self {
        Self::default()
    }

    /// Claim `key` for a listener. `None` if a listener already holds it, so a
    /// double bind never silently re-routes the first one's channels.
    pub fn register(&self, key: &str) -> Option<InboundQueue> {
        let (sender, receiver) = mpsc::unbounded_channel();
        let mut entries = self.entries.lock().unwrap_or_else(|p| p.into_inner());
        if entries.contains_key(key) {
            return None;
        }
        entries.insert(key.to_string(), sender);
        Some(InboundQueue {
            receiver: tokio::sync::Mutex::new(receiver),
        })
    }

    /// Release `key`; queued streams stay acceptable, then the queue ends.
    pub fn forget(&self, key: &str) {
        let mut entries = self.entries.lock().unwrap_or_else(|p| p.into_inner());
        entries.remove(key);
    }

    /// Park one channel on its listener. `false` when nothing waits on `key`,
    /// which is the fail-closed answer: an unrouted channel is rejected, never
    /// absorbed.
    pub fn route(&self, key: &str, stream: Box<dyn ByteStream>) -> bool {
        let mut entries = self.entries.lock().unwrap_or_else(|p| p.into_inner());
        let Some(sender) = entries.get(key) else {
            return false;
        };
        if sender.send(stream).is_err() {
            entries.remove(key);
            return false;
        }
        true
    }

    /// Drop every queue, which ends each listener's `accept` after its backlog.
    pub fn close_all(&self) {
        let mut entries = self.entries.lock().unwrap_or_else(|p| p.into_inner());
        entries.clear();
    }
}

/// One listener's half of a `ChannelInbox`: the receiving end of its bind's
/// queue, kept out of the routing table so a `forget` or session close ends it.
pub struct InboundQueue {
    receiver: tokio::sync::Mutex<mpsc::UnboundedReceiver<Box<dyn ByteStream>>>,
}

impl InboundQueue {
    pub async fn next(&self) -> Option<Box<dyn ByteStream>> {
        self.receiver.lock().await.recv().await
    }
}

/// One authenticated session seen as a forward carrier. The `-L` half rides the
/// session's existing direct-tcpip seam; the `-R` half reaches the session's own
/// channel inbox, and a session without one refuses typed.
pub struct SessionConnection {
    session: Arc<dyn EstablishedSession>,
}

impl SessionConnection {
    pub fn new(session: Arc<dyn EstablishedSession>) -> Self {
        Self { session }
    }
}

impl ForwardConnection for SessionConnection {
    fn dial_target(&self, target: &str) -> TargetFuture<'_> {
        let target = target.to_string();
        Box::pin(async move {
            self.session
                .open_stream(&target)
                .await
                .map_err(|error| ForwardError::TargetDial {
                    target: target.to_string(),
                    message: error.to_string(),
                })
        })
    }

    fn listen_remote(&self, bind: &str) -> ListenFuture<'_> {
        let session = Arc::clone(&self.session);
        let bind = bind.to_string();
        Box::pin(async move { session.listen_remote(&bind).await })
    }
}

/// One live local listener and the task feeding it. The task owns the socket, so
/// aborting it is what closes the port.
struct LocalBind {
    addr: String,
    accept: JoinHandle<()>,
}

/// One live far-side listener and the loop taking its connections.
struct RemoteBind {
    listener: Arc<dyn RemoteListener>,
    accept: JoinHandle<()>,
}

/// What one successful start opened.
enum Started {
    Local(LocalBind),
    Remote(RemoteBind),
}

impl Started {
    fn bound(&self) -> String {
        match self {
            Started::Local(bind) => bind.addr.clone(),
            Started::Remote(bind) => bind.listener.addr(),
        }
    }
}

struct Runner {
    spec: Spec,
    /// `-L`: bound once and left open across a detach so the port stays reserved.
    local: Option<LocalBind>,
    /// `-R`: created per connection and closed on a detach.
    remote: Option<RemoteBind>,
    /// Where an ephemeral `-R` last landed. Kept through a detach because
    /// whatever was told that address outlives the disconnect that moved it.
    bound: String,
    up: bool,
    last_error: Option<ForwardError>,
}

impl Runner {
    fn new(spec: Spec) -> Self {
        Self {
            spec,
            local: None,
            remote: None,
            bound: String::new(),
            up: false,
            last_error: None,
        }
    }

    fn install(&mut self, started: Started) {
        self.bound = started.bound();
        match started {
            Started::Local(bind) => self.local = Some(bind),
            Started::Remote(bind) => self.remote = Some(bind),
        }
        self.up = true;
        self.last_error = None;
    }

    fn bound_addr(&self) -> String {
        if let Some(local) = &self.local {
            local.addr.clone()
        } else if let Some(remote) = &self.remote {
            remote.listener.addr()
        } else {
            String::new()
        }
    }
}

struct Inner {
    connection: Option<Arc<dyn ForwardConnection>>,
    runs: BTreeMap<String, Runner>,
}

impl Inner {
    /// The far-side address to request: the port an ephemeral forward was last
    /// given, else what the spec says.
    fn wanted_remote_bind(&self, name: &str, spec: &Spec) -> String {
        match self.runs.get(name) {
            Some(runner) if spec.binds_ephemeral() && !runner.bound.is_empty() => {
                runner.bound.clone()
            }
            _ => spec.bind.clone(),
        }
    }
}

struct State {
    on_event: Option<Box<dyn Fn(Event) + Send + Sync>>,
    inner: tokio::sync::Mutex<Inner>,
}

/// The port-forward registry for one connection; clones share one registry.
/// Every mutating method holds the lock across its own bookkeeping, as Go's
/// `Set` does, so an add and a re-attach cannot both open a listener for one
/// name. Nothing under a bind re-enters the lock, so holding it across a bind
/// cannot deadlock.
#[derive(Clone)]
pub struct Set {
    state: Arc<State>,
}

impl fmt::Debug for Set {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Set")
            .field("hook", &self.state.on_event.is_some())
            .finish_non_exhaustive()
    }
}

impl Default for Set {
    fn default() -> Self {
        Self::new(None)
    }
}

impl Set {
    /// An empty registry; the hook may be absent, as in Go's `NewSet(nil)`.
    pub fn new(on_event: Option<Box<dyn Fn(Event) + Send + Sync>>) -> Self {
        Self {
            state: Arc::new(State {
                on_event,
                inner: tokio::sync::Mutex::new(Inner {
                    connection: None,
                    runs: BTreeMap::new(),
                }),
            }),
        }
    }

    /// Registers `spec` and starts it when the Set is attached, answering the
    /// bound address so a `:0` request learns the port it got.
    pub async fn add(&self, spec: Spec) -> Result<String, ForwardError> {
        spec.validate()?;
        let name = spec.default_name();
        let mut inner = self.state.inner.lock().await;
        if inner.runs.contains_key(&name) {
            return Err(ForwardError::Duplicate { name });
        }
        inner.runs.insert(name.clone(), Runner::new(spec.clone()));
        let Some(connection) = inner.connection.clone() else {
            // Registered only: it starts when a connection is attached.
            return Ok(String::new());
        };
        let started = match self.open(&connection, &mut inner, &name, &spec).await {
            Ok(started) => started,
            Err(error) => {
                // A first bind that cannot start leaves no registration behind,
                // so the next attempt is an add rather than a duplicate.
                inner.runs.remove(&name);
                drop(inner);
                self.emit(Event {
                    spec,
                    up: false,
                    bound: String::new(),
                    error: Some(error.clone()),
                });
                return Err(error);
            }
        };
        let bound = started.bound();
        inner
            .runs
            .get_mut(&name)
            .expect("registered above")
            .install(started);
        drop(inner);
        self.emit(Event {
            spec,
            up: true,
            bound: bound.clone(),
            error: None,
        });
        Ok(bound)
    }

    /// Swaps the named registration, but only once the replacement has started,
    /// so a failed rebind leaves the live forward untouched. This is what a
    /// remote serve moving to a new workspace or port needs.
    pub async fn replace(&self, spec: Spec) -> Result<String, ForwardError> {
        spec.validate()?;
        let name = spec.default_name();
        let mut inner = self.state.inner.lock().await;
        let Some(connection) = inner.connection.clone() else {
            return Err(ForwardError::NotAttached);
        };
        let started = self.open(&connection, &mut inner, &name, &spec).await?;
        let bound = started.bound();
        let retired = {
            let mut replacement = Runner::new(spec.clone());
            replacement.install(started);
            inner.runs.insert(name.clone(), replacement).map(|old| {
                let Runner {
                    spec: old_spec,
                    local,
                    remote,
                    ..
                } = old;
                // The replacement's Up event is the authoritative one, so the
                // retiring runner must not announce a Down for the same name.
                (old_spec, local, remote)
            })
        };
        drop(inner);
        if let Some((old_spec, local, remote)) = retired {
            retire(&self.state, old_spec, local, remote, false).await;
        }
        self.emit(Event {
            spec,
            up: true,
            bound: bound.clone(),
            error: None,
        });
        Ok(bound)
    }

    /// Stops and deregisters the named forward.
    pub async fn remove(&self, name: &str) -> Result<(), ForwardError> {
        let runner = {
            let mut inner = self.state.inner.lock().await;
            inner
                .runs
                .remove(name)
                .ok_or_else(|| ForwardError::Unknown {
                    name: name.to_string(),
                })?
        };
        let Runner {
            spec,
            local,
            remote,
            up,
            ..
        } = runner;
        retire(&self.state, spec, local, remote, up).await;
        Ok(())
    }

    /// Snapshots every registered forward.
    pub async fn list(&self) -> Vec<Entry> {
        let inner = self.state.inner.lock().await;
        inner
            .runs
            .values()
            .map(|runner| Entry {
                spec: runner.spec.clone(),
                up: runner.up,
                bound: runner.bound_addr(),
                last_error: runner.last_error.clone(),
            })
            .collect()
    }

    /// Binds the registry to a (re)connected session and starts every forward.
    /// Per-forward failures are returned together and the forwards that did
    /// start stay up, so one refused rule cannot sink the rest.
    pub async fn attach(&self, connection: Arc<dyn ForwardConnection>) -> Vec<ForwardError> {
        let mut inner = self.state.inner.lock().await;
        inner.connection = Some(connection.clone());
        let pending: Vec<(String, Spec)> = inner
            .runs
            .iter()
            .filter(|(_, runner)| !runner.up)
            .map(|(name, runner)| (name.clone(), runner.spec.clone()))
            .collect();
        let mut failures = Vec::new();
        for (name, spec) in pending {
            // A local listener is still open from before the drop, so an attach
            // marks it up instead of binding a second one on the same port.
            if spec.direction == Direction::Local && inner.runs[&name].local.is_some() {
                if let Some(runner) = inner.runs.get_mut(&name) {
                    runner.up = true;
                    runner.last_error = None;
                }
                continue;
            }
            match self.open(&connection, &mut inner, &name, &spec).await {
                Ok(started) => inner
                    .runs
                    .get_mut(&name)
                    .expect("registered")
                    .install(started),
                Err(error) => {
                    if let Some(runner) = inner.runs.get_mut(&name) {
                        runner.last_error = Some(error.clone());
                    }
                    failures.push((spec.clone(), error));
                }
            }
        }
        drop(inner);
        for (spec, error) in &failures {
            self.emit(Event {
                spec: spec.clone(),
                up: false,
                bound: String::new(),
                error: Some(error.clone()),
            });
        }
        failures.into_iter().map(|(_, error)| error).collect()
    }

    /// Drops the current connection. Local listeners stay open and refuse data
    /// until the next attach; remote listeners are closed.
    pub async fn detach(&self) {
        let (closed, downs) = {
            let mut inner = self.state.inner.lock().await;
            inner.connection = None;
            let mut closed = Vec::new();
            let mut downs = Vec::new();
            for runner in inner.runs.values_mut() {
                // The retained address is deliberately left alone: a re-attach
                // asks the far side for the port an ephemeral forward was given.
                if let Some(remote) = runner.remote.take() {
                    closed.push(remote);
                }
                if runner.up {
                    runner.up = false;
                    downs.push(runner.spec.clone());
                }
            }
            (closed, downs)
        };
        for bind in closed {
            bind.listener.close().await;
            let _ = bind.accept.await;
        }
        for spec in downs {
            self.emit(Event {
                spec,
                up: false,
                bound: String::new(),
                error: None,
            });
        }
    }

    /// Stops every forward and releases every listener.
    pub async fn close(&self) {
        let runners = {
            let mut inner = self.state.inner.lock().await;
            inner.connection = None;
            std::mem::take(&mut inner.runs)
        };
        for (_, runner) in runners {
            let Runner {
                spec,
                local,
                remote,
                up,
                ..
            } = runner;
            retire(&self.state, spec, local, remote, up).await;
        }
    }

    /// Opens whatever one spec needs, reading the retained far-side port from
    /// the already-held registry state.
    async fn open(
        &self,
        connection: &Arc<dyn ForwardConnection>,
        inner: &mut Inner,
        name: &str,
        spec: &Spec,
    ) -> Result<Started, ForwardError> {
        if spec.direction == Direction::Local {
            return bind_local(Arc::clone(&self.state), Arc::clone(connection), spec).await;
        }
        let wanted = inner.wanted_remote_bind(name, spec);
        listen_remote(Arc::clone(connection), &wanted, spec).await
    }

    fn emit(&self, event: Event) {
        if let Some(on_event) = &self.state.on_event {
            on_event(event);
        }
    }
}

/// Copies both ways, half-closing the destination when its source ends and
/// dropping both when either side is finished. Go's `forward.pipe` is the same
/// shape, and `ByteStream` is what makes the shutdown best-effort on both ends.
async fn pipe<A, B>(near: A, far: B)
where
    A: ByteStream,
    B: ByteStream,
{
    let (mut read_near, mut write_near) = tokio::io::split(near);
    let (mut read_far, mut write_far) = tokio::io::split(far);
    let _ = tokio::join!(
        copy_half(&mut write_far, &mut read_near),
        copy_half(&mut write_near, &mut read_far),
    );
}

async fn copy_half<W, R>(dst: &mut W, src: &mut R)
where
    W: AsyncWrite + Unpin,
    R: AsyncRead + Unpin,
{
    if copy(src, dst).await.is_ok() {
        let _ = dst.shutdown().await;
    }
}

/// Stops one forward's tasks and announces the transition when it was up.
async fn retire(
    state: &Arc<State>,
    spec: Spec,
    local: Option<LocalBind>,
    remote: Option<RemoteBind>,
    announce: bool,
) {
    if let Some(bind) = remote {
        bind.listener.close().await;
        let _ = bind.accept.await;
    }
    if let Some(bind) = local {
        bind.accept.abort();
    }
    if announce && let Some(on_event) = &state.on_event {
        on_event(Event {
            spec,
            up: false,
            bound: String::new(),
            error: None,
        });
    }
}

/// Binds the local listener for a `-L` rule and starts its accept loop.
async fn bind_local(
    state: Arc<State>,
    connection: Arc<dyn ForwardConnection>,
    spec: &Spec,
) -> Result<Started, ForwardError> {
    let listener = TcpListener::bind(&spec.bind).await.map_err(|error| {
        // russh and the OS both report a busy port through the portable kind,
        // so no per-OS errno table is needed as Go's addrinuse pair requires.
        if error.kind() == std::io::ErrorKind::AddrInUse {
            return ForwardError::BindBusy {
                addr: spec.bind.clone(),
            };
        }
        ForwardError::Bind {
            addr: spec.bind.clone(),
            message: error.to_string(),
        }
    })?;
    let addr = listener
        .local_addr()
        .map_err(|error| ForwardError::Bind {
            addr: spec.bind.clone(),
            message: error.to_string(),
        })?
        .to_string();
    let accept = tokio::spawn(accept_local(
        state,
        connection,
        listener,
        spec.target.clone(),
    ));
    Ok(Started::Local(LocalBind { addr, accept }))
}

/// Accepts on the persistent local listener, taking whatever connection is
/// current at dial time; a detached Set refuses what arrives while down.
async fn accept_local(
    state: Arc<State>,
    connection: Arc<dyn ForwardConnection>,
    listener: TcpListener,
    target: String,
) {
    loop {
        let Ok((socket, _)) = listener.accept().await else {
            return;
        };
        let detached = state.inner.lock().await.connection.is_none();
        if detached {
            drop(socket);
            continue;
        }
        match connection.dial_target(&target).await {
            Ok(far) => {
                tokio::spawn(pipe(socket, far));
            }
            // Go closes both ends and keeps listening; the forward stays up
            // because one refused target is not a dead rule.
            Err(_) => drop(socket),
        }
    }
}

/// Asks the far side to listen, then hands each arriving connection to the
/// local target.
async fn listen_remote(
    connection: Arc<dyn ForwardConnection>,
    wanted: &str,
    spec: &Spec,
) -> Result<Started, ForwardError> {
    let listener = connection
        .listen_remote(wanted)
        .await
        .map_err(|error| match error {
            ForwardError::RemoteUnsupported { .. } => error,
            other => ForwardError::RemoteBind {
                addr: wanted.to_string(),
                message: other.to_string(),
            },
        })?;
    let accept = tokio::spawn(accept_remote(Arc::clone(&listener), spec.target.clone()));
    Ok(Started::Remote(RemoteBind { listener, accept }))
}

async fn accept_remote(listener: Arc<dyn RemoteListener>, target: String) {
    loop {
        let Some(far) = listener.accept().await else {
            return;
        };
        let Ok(socket) = TcpStream::connect(&target).await else {
            drop(far);
            continue;
        };
        tokio::spawn(pipe(socket, far));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dial::OpenStreamFuture;
    use crate::error::DialError;
    use std::collections::VecDeque;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicBool, Ordering};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    fn rule(direction: Direction, bind: &str, target: &str) -> Spec {
        Spec {
            name: String::new(),
            direction,
            bind: bind.to_string(),
            target: target.to_string(),
        }
    }

    fn named(name: &str, direction: Direction, bind: &str, target: &str) -> Spec {
        Spec {
            name: name.to_string(),
            direction,
            bind: bind.to_string(),
            target: target.to_string(),
        }
    }

    #[test]
    fn the_shorthand_arms_match_the_reference() {
        for (text, bind, target) in [
            ("8080", "127.0.0.1:8080", "127.0.0.1:8080"),
            ("8080:example.com:80", "127.0.0.1:8080", "example.com:80"),
            ("127.0.0.1:8080:db:5432", "127.0.0.1:8080", "db:5432"),
            ("0.0.0.0:9000:svc:9000", "0.0.0.0:9000", "svc:9000"),
            (":8080:svc:80", "127.0.0.1:8080", "svc:80"),
        ] {
            let parsed = parse_shorthand(Direction::Local, text)
                .unwrap_or_else(|error| panic!("{text}: {error}"));
            assert_eq!(parsed.bind, bind, "{text} bind");
            assert_eq!(parsed.target, target, "{text} target");
        }
        for text in ["8080:svc:", "8080::80", "0", "8080:svc:0", "", "a:b:c:d:e"] {
            let error = parse_shorthand(Direction::Local, text).unwrap_err();
            match text {
                "8080::80" | "a:b:c:d:e" => assert!(
                    matches!(
                        error,
                        ForwardError::EmptyTargetHost { .. } | ForwardError::UnparsableSpec { .. }
                    ),
                    "{text}: {error}"
                ),
                "" => assert_eq!(error, ForwardError::EmptySpec),
                _ => assert!(
                    matches!(error, ForwardError::Port { .. }),
                    "{text}: {error}"
                ),
            }
        }
        assert_eq!(
            parse_shorthand(Direction::Remote, "8080:svc:0"),
            Err(ForwardError::Port {
                part: TARGET,
                value: "8080:svc:0".to_string()
            })
        );
    }

    #[test]
    fn validation_keeps_the_three_address_refusals_apart() {
        assert!(
            rule(Direction::Local, "127.0.0.1:0", "svc:80")
                .validate()
                .is_ok()
        );
        for (bind, target) in [
            ("127.0.0.1", "svc:80"),
            ("127.0.0.1:8000", "svc"),
            ("::1:8000", "svc:80"),
            ("[::1]80", "svc:80"),
        ] {
            let error = rule(Direction::Local, bind, target).validate().unwrap_err();
            assert!(
                matches!(error, ForwardError::AddressShape { .. }),
                "{bind} -> {target} should be a shape failure, got {error}"
            );
        }
        assert_eq!(
            rule(Direction::Local, "127.0.0.1:8000", "svc:0")
                .validate()
                .unwrap_err(),
            ForwardError::Port {
                part: TARGET,
                value: "svc:0".to_string()
            }
        );
        assert_eq!(
            rule(Direction::Local, "127.0.0.1:8000", ":80")
                .validate()
                .unwrap_err(),
            ForwardError::HostRequired {
                part: TARGET,
                value: ":80".to_string()
            }
        );
        // A bracketed IPv6 literal is a pair; the same text without brackets is
        // a host with no port, which is Go's SplitHostPort reading too.
        assert!(
            rule(Direction::Local, "[::1]:8000", "svc:80")
                .validate()
                .is_ok()
        );
    }

    #[test]
    fn a_direction_is_two_values_and_no_more() {
        for text in ["local", "-L", "l", "LOCAL"] {
            assert_eq!(parse_direction(text).unwrap(), Direction::Local);
        }
        for text in ["remote", "-R", "r", " Remote "] {
            assert_eq!(parse_direction(text).unwrap(), Direction::Remote);
        }
        // A dynamic forward has no counterpart in the reference, so it is a
        // refusal rather than a third arm of this enum.
        assert_eq!(
            parse_direction("dynamic").unwrap_err(),
            ForwardError::InvalidDirection {
                value: "dynamic".to_string()
            }
        );
    }

    #[test]
    fn the_name_and_the_warning_read_the_bind() {
        assert_eq!(
            rule(Direction::Local, "127.0.0.1:8080", "svc:80").default_name(),
            "L:127.0.0.1:8080->svc:80"
        );
        assert_eq!(
            rule(Direction::Remote, "127.0.0.1:80", "svc:80").default_name(),
            "R:127.0.0.1:80->svc:80"
        );
        assert_eq!(
            named("web", Direction::Remote, "x:1", "y:2").default_name(),
            "web"
        );
        assert!(!rule(Direction::Local, "8080", "svc:80").non_loopback_bind());
        assert!(!rule(Direction::Local, "127.0.0.1:8080", "svc:80").non_loopback_bind());
        assert!(!rule(Direction::Local, "[::1]:8080", "svc:80").non_loopback_bind());
        assert!(rule(Direction::Local, "0.0.0.0:8080", "svc:80").non_loopback_bind());
        assert!(rule(Direction::Local, "[::]:8080", "svc:80").non_loopback_bind());
        assert!(
            !rule(Direction::Local, "localhost:8080", "svc:80").non_loopback_bind(),
            "the reference treats localhost as loopback by name"
        );
        assert!(rule(Direction::Local, "127.0.0.1:0", "svc:80").binds_ephemeral());
        assert!(!rule(Direction::Local, "127.0.0.1:80", "svc:80").binds_ephemeral());
    }

    /// A far side that scripts its own listener and records every address it was
    /// asked for, so a `-R` rule's whole lifecycle is observable without a server.
    struct FakeFar {
        asked: Mutex<Vec<String>>,
        bound: String,
        incoming: Arc<FakeIncoming>,
        refuse_listen: bool,
        refuse_dial: bool,
    }

    struct FakeIncoming {
        queue: Mutex<VecDeque<Box<dyn ByteStream>>>,
        closed: AtomicBool,
    }

    impl FakeIncoming {
        fn new() -> Arc<Self> {
            Arc::new(Self {
                queue: Mutex::new(VecDeque::new()),
                closed: AtomicBool::new(false),
            })
        }

        fn push(&self, stream: Box<dyn ByteStream>) {
            self.queue.lock().unwrap().push_back(stream);
        }

        async fn next(&self) -> Option<Box<dyn ByteStream>> {
            loop {
                if let Some(stream) = self.queue.lock().unwrap().pop_front() {
                    return Some(stream);
                }
                if self.closed.load(Ordering::SeqCst) {
                    return None;
                }
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
        }
    }

    struct FakeListener {
        addr: String,
        incoming: Arc<FakeIncoming>,
    }

    impl RemoteListener for FakeListener {
        fn addr(&self) -> String {
            self.addr.clone()
        }

        fn accept(&self) -> AcceptFuture<'_> {
            let incoming = Arc::clone(&self.incoming);
            Box::pin(async move { incoming.next().await })
        }

        fn close(&self) -> CloseFuture<'_> {
            self.incoming.close();
            Box::pin(async {})
        }
    }

    impl FakeIncoming {
        fn close(&self) {
            self.closed.store(true, Ordering::SeqCst);
        }
    }

    impl FakeFar {
        /// Dials targets over real TCP and refuses no listen.
        fn direct() -> Self {
            Self {
                asked: Mutex::new(Vec::new()),
                bound: String::new(),
                incoming: FakeIncoming::new(),
                refuse_listen: false,
                refuse_dial: false,
            }
        }

        /// Answers any listen with `bound`, as a server granting an ephemeral port.
        fn listening(bound: &str) -> Self {
            Self {
                bound: bound.to_string(),
                ..Self::direct()
            }
        }

        fn refusing_listen() -> Self {
            Self {
                refuse_listen: true,
                ..Self::direct()
            }
        }

        fn refusing_dial() -> Self {
            Self {
                refuse_dial: true,
                ..Self::direct()
            }
        }
    }

    impl ForwardConnection for FakeFar {
        fn dial_target(&self, target: &str) -> TargetFuture<'_> {
            let target = target.to_string();
            if self.refuse_dial {
                return Box::pin(async move {
                    Err(ForwardError::TargetDial {
                        target,
                        message: "no route to the far side".to_string(),
                    })
                });
            }
            Box::pin(async move {
                TcpStream::connect(&target)
                    .await
                    .map(|stream| Box::new(stream) as Box<dyn ByteStream>)
                    .map_err(|error| ForwardError::TargetDial {
                        target,
                        message: error.to_string(),
                    })
            })
        }

        fn listen_remote(&self, bind: &str) -> ListenFuture<'_> {
            let bind = bind.to_string();
            self.asked.lock().unwrap().push(bind.clone());
            if self.refuse_listen {
                return Box::pin(async move {
                    Err(ForwardError::RemoteBind {
                        addr: bind,
                        message: "administratively prohibited".to_string(),
                    })
                });
            }
            let addr = if self.bound.is_empty() {
                bind.to_string()
            } else {
                self.bound.clone()
            };
            let incoming = Arc::clone(&self.incoming);
            Box::pin(async move {
                Ok(Arc::new(FakeListener { addr, incoming }) as Arc<dyn RemoteListener>)
            })
        }
    }

    /// An authenticated session with no inbound channel inbox, which is what every
    /// connector in this crate is today.
    struct BareSession;

    impl EstablishedSession for BareSession {
        fn open_stream<'a>(&'a self, address: &'a str) -> OpenStreamFuture<'a> {
            Box::pin(async move {
                Err(DialError::Connect {
                    host: address.to_string(),
                    message: "no session was established".to_string(),
                })
            })
        }

        fn close(&self) -> CloseFuture<'_> {
            Box::pin(async {})
        }
    }

    fn connection(far: Arc<FakeFar>) -> Arc<dyn ForwardConnection> {
        far as Arc<dyn ForwardConnection>
    }

    fn session_connection() -> Arc<dyn ForwardConnection> {
        Arc::new(SessionConnection::new(Arc::new(BareSession))) as Arc<dyn ForwardConnection>
    }

    #[tokio::test]
    async fn a_registration_without_a_connection_starts_on_attach() {
        let set = Set::default();
        let bind = rule(Direction::Local, "127.0.0.1:0", "svc:80");
        let name = bind.default_name();
        assert_eq!(set.add(bind).await.unwrap(), "");
        let entries = set.list().await;
        assert_eq!(entries.len(), 1);
        assert!(
            !entries[0].up,
            "nothing is listening until a connection lands"
        );
        assert_eq!(
            set.replace(named("serve", Direction::Local, "127.0.0.1:0", "new:80"))
                .await
                .unwrap_err(),
            ForwardError::NotAttached,
            "a detached Set cannot prove a replacement binds"
        );
        assert_eq!(
            set.add(rule(Direction::Local, "127.0.0.1:0", "svc:80"))
                .await
                .unwrap_err(),
            ForwardError::Duplicate { name },
            "the key is the derived name, not the written one"
        );
    }

    #[tokio::test]
    async fn a_local_forward_carries_bytes_and_keeps_its_port_across_a_reattach() {
        let echo = echo_server().await;
        let set = Set::default();
        set.attach(connection(Arc::new(FakeFar::direct()))).await;
        let bound = set
            .add(rule(Direction::Local, "127.0.0.1:0", &echo))
            .await
            .unwrap();
        assert!(!bound.is_empty());
        assert_eq!(echoed(&bound, b"ping").await.as_deref(), Some(&b"ping"[..]));

        // The connection drops and another arrives: the port is unchanged, and
        // traffic flows again — which is why the listener outlives the session.
        set.detach().await;
        let entries = set.list().await;
        assert!(!entries[0].up);
        assert_eq!(entries[0].bound, bound);
        assert_eq!(
            echoed(&bound, b"held").await,
            None,
            "a detached listener refuses data instead of queueing it"
        );

        let failures = set.attach(connection(Arc::new(FakeFar::direct()))).await;
        assert!(failures.is_empty());
        let entries = set.list().await;
        assert!(entries[0].up);
        assert_eq!(entries[0].bound, bound, "the same listener was reused");
        assert_eq!(echoed(&bound, b"pong").await.as_deref(), Some(&b"pong"[..]));

        set.close().await;
        assert!(set.list().await.is_empty());
        assert_eq!(echoed(&bound, b"gone").await, None);
    }

    #[tokio::test]
    async fn a_busy_bind_is_typed_and_leaves_nothing_registered() {
        let occupied = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = occupied.local_addr().unwrap().to_string();
        let set = Set::default();
        set.attach(connection(Arc::new(FakeFar::direct()))).await;
        assert_eq!(
            set.add(rule(Direction::Local, &addr, "svc:80"))
                .await
                .unwrap_err(),
            ForwardError::BindBusy { addr: addr.clone() }
        );
        assert!(set.list().await.is_empty(), "a failed add deregisters");
        drop(occupied);
        assert!(
            set.add(rule(Direction::Local, &addr, "svc:80"))
                .await
                .is_ok()
        );
        set.close().await;
    }

    #[tokio::test]
    async fn a_refused_target_leaves_the_rule_up_and_the_port_open() {
        let set = Set::default();
        set.attach(connection(Arc::new(FakeFar::refusing_dial())))
            .await;
        let bound = set
            .add(rule(Direction::Local, "127.0.0.1:0", "svc:80"))
            .await
            .unwrap();
        let entries = set.list().await;
        assert!(entries[0].up, "one refused dial is not a dead rule");
        assert!(entries[0].last_error.is_none());
        assert_eq!(echoed(&bound, b"x").await, None);
        set.close().await;
    }

    #[tokio::test]
    async fn a_remote_forward_keeps_the_port_it_was_given_through_a_reconnect() {
        let first = Arc::new(FakeFar::listening("127.0.0.1:45113"));
        let set = Set::default();
        set.attach(connection(Arc::clone(&first))).await;
        let bound = set
            .add(rule(Direction::Remote, "127.0.0.1:0", "127.0.0.1:9"))
            .await
            .unwrap();
        assert_eq!(bound, "127.0.0.1:45113");
        assert_eq!(
            *first.asked.lock().unwrap(),
            vec!["127.0.0.1:0".to_string()]
        );

        set.detach().await;
        assert!(
            first.incoming.closed.load(Ordering::SeqCst),
            "a far-side listener dies with the connection"
        );
        let second = Arc::new(FakeFar::listening("127.0.0.1:45113"));
        set.attach(connection(Arc::clone(&second))).await;
        // The re-attach asks for the address it already published rather than a
        // fresh one: whatever was told where to find the forward outlives the drop.
        assert_eq!(
            *second.asked.lock().unwrap(),
            vec!["127.0.0.1:45113".to_string()]
        );
        assert_eq!(set.list().await[0].bound, "127.0.0.1:45113");
        set.close().await;
        assert!(set.list().await.is_empty());
    }

    #[tokio::test]
    async fn a_remote_incoming_connection_reaches_the_local_target() {
        let echo = echo_server().await;
        let far = Arc::new(FakeFar::listening("127.0.0.1:0"));
        let incoming = Arc::clone(&far.incoming);
        let set = Set::default();
        set.attach(connection(Arc::clone(&far))).await;
        set.add(rule(Direction::Remote, "127.0.0.1:0", &echo))
            .await
            .unwrap();
        let (near, mut pushed) = tokio::io::duplex(64);
        incoming.push(Box::new(near));
        pushed.write_all(b"rrrr").await.unwrap();
        let _ = pushed.shutdown().await;
        let mut got = Vec::new();
        let read = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            pushed.read_to_end(&mut got),
        )
        .await
        .expect("the echo returns");
        assert!(read.is_ok());
        assert_eq!(got, b"rrrr");
        set.close().await;
    }

    /// A session whose `-R` half is backed by a shared inbox — the shape of the
    /// russh connector: claim the bind, drain the queue, forget on close.
    struct InboxSession {
        inbox: Arc<ChannelInbox>,
        cancelled: Arc<Mutex<Vec<String>>>,
    }

    struct InboxListener {
        key: String,
        queue: InboundQueue,
        inbox: Arc<ChannelInbox>,
        cancelled: Arc<Mutex<Vec<String>>>,
    }

    impl EstablishedSession for InboxSession {
        fn open_stream<'a>(&'a self, address: &'a str) -> OpenStreamFuture<'a> {
            Box::pin(async move {
                Err(DialError::Connect {
                    host: address.to_string(),
                    message: "unused by the remote leg".to_string(),
                })
            })
        }

        fn close(&self) -> CloseFuture<'_> {
            let inbox = Arc::clone(&self.inbox);
            Box::pin(async move { inbox.close_all() })
        }

        fn listen_remote<'a>(&'a self, bind: &'a str) -> ListenFuture<'a> {
            let inbox = Arc::clone(&self.inbox);
            let cancelled = Arc::clone(&self.cancelled);
            let bind = bind.to_string();
            Box::pin(async move {
                let queue = inbox
                    .register(&bind)
                    .ok_or_else(|| ForwardError::RemoteBind {
                        addr: bind.clone(),
                        message: "the far side already has a listener on this bind".to_string(),
                    })?;
                Ok(Arc::new(InboxListener {
                    key: bind,
                    queue,
                    inbox,
                    cancelled,
                }) as Arc<dyn RemoteListener>)
            })
        }
    }

    impl RemoteListener for InboxListener {
        fn addr(&self) -> String {
            self.key.clone()
        }

        fn accept(&self) -> AcceptFuture<'_> {
            Box::pin(self.queue.next())
        }

        fn close(&self) -> CloseFuture<'_> {
            let key = self.key.clone();
            let inbox = Arc::clone(&self.inbox);
            let cancelled = Arc::clone(&self.cancelled);
            Box::pin(async move {
                inbox.forget(&key);
                cancelled.lock().unwrap().push(key);
            })
        }
    }

    #[tokio::test]
    async fn the_inbox_routes_only_a_claimed_bind_and_in_order() {
        let inbox = ChannelInbox::new();
        let queue = inbox
            .register("127.0.0.1:8080")
            .expect("the first claim wins the bind");
        assert!(
            inbox.register("127.0.0.1:8080").is_none(),
            "a second claim never steals the live queue"
        );
        let (first, mut peer) = tokio::io::duplex(16);
        assert!(inbox.route("127.0.0.1:8080", Box::new(first)));
        let (second, _) = tokio::io::duplex(16);
        assert!(inbox.route("127.0.0.1:8080", Box::new(second)));
        let (stray, _) = tokio::io::duplex(16);
        assert!(
            !inbox.route("127.0.0.1:9090", Box::new(stray)),
            "an unclaimed bind refuses the channel instead of absorbing it"
        );
        peer.write_all(b"first").await.unwrap();
        let mut head = queue.next().await.expect("streams arrive in order");
        let mut got = [0u8; 5];
        let read = head.read(&mut got).await.unwrap();
        assert_eq!(&got[..read], b"first");
        assert!(queue.next().await.is_some(), "the second stream follows");
        let (live, _) = tokio::io::duplex(16);
        assert!(
            inbox.route("127.0.0.1:8080", Box::new(live)),
            "a drained queue is still open for the next connection"
        );
    }

    #[tokio::test]
    async fn forgetting_a_bind_ends_only_that_listener() {
        let inbox = ChannelInbox::new();
        let kept = inbox.register("127.0.0.1:8080").unwrap();
        let dropped = inbox.register("127.0.0.1:8081").unwrap();
        let (stream, _) = tokio::io::duplex(16);
        assert!(inbox.route("127.0.0.1:8081", Box::new(stream)));
        inbox.forget("127.0.0.1:8081");
        assert!(
            dropped.next().await.is_some(),
            "a backlog stays acceptable after the un-listen"
        );
        assert!(dropped.next().await.is_none(), "then the queue ends");
        let (late, _) = tokio::io::duplex(16);
        assert!(
            !inbox.route("127.0.0.1:8081", Box::new(late)),
            "routing to a released bind fails closed"
        );
        assert!(
            inbox.register("127.0.0.1:8081").is_some(),
            "the bind is claimable again"
        );
        let (other, _) = tokio::io::duplex(16);
        assert!(inbox.route("127.0.0.1:8080", Box::new(other)));
        assert!(
            kept.next().await.is_some(),
            "the sibling queue is untouched"
        );
    }

    #[tokio::test]
    async fn closing_the_session_ends_every_inbound_queue() {
        let inbox = ChannelInbox::new();
        let queue = inbox.register("127.0.0.1:8080").unwrap();
        let (stream, _) = tokio::io::duplex(16);
        assert!(inbox.route("127.0.0.1:8080", Box::new(stream)));
        inbox.close_all();
        assert!(
            queue.next().await.is_some(),
            "the backlog drains before the end"
        );
        assert!(queue.next().await.is_none());
        let (late, _) = tokio::io::duplex(16);
        assert!(!inbox.route("127.0.0.1:8080", Box::new(late)));
    }

    #[tokio::test]
    async fn a_session_inbox_hands_the_remote_forward_its_connections() {
        let echo = echo_server().await;
        let session = Arc::new(InboxSession {
            inbox: Arc::new(ChannelInbox::new()),
            cancelled: Arc::new(Mutex::new(Vec::new())),
        });
        let inbox = Arc::clone(&session.inbox);
        let cancelled = Arc::clone(&session.cancelled);
        let connection: Arc<dyn ForwardConnection> = Arc::new(SessionConnection::new(
            session as Arc<dyn EstablishedSession>,
        ));
        let set = Set::default();
        set.attach(connection).await;
        let bound = set
            .add(rule(Direction::Remote, "127.0.0.1:8080", &echo))
            .await
            .unwrap();
        assert_eq!(bound, "127.0.0.1:8080");
        assert!(set.list().await[0].up);
        let (near, mut pushed) = tokio::io::duplex(64);
        assert!(inbox.route("127.0.0.1:8080", Box::new(near)));
        pushed.write_all(b"inbox").await.unwrap();
        let _ = pushed.shutdown().await;
        let mut got = Vec::new();
        tokio::time::timeout(
            std::time::Duration::from_secs(5),
            pushed.read_to_end(&mut got),
        )
        .await
        .expect("the echo returns")
        .unwrap();
        assert_eq!(got, b"inbox");
        set.detach().await;
        assert_eq!(
            *cancelled.lock().unwrap(),
            vec!["127.0.0.1:8080".to_string()],
            "detach closes the far-side listener, which releases its queue"
        );
        assert!(
            !inbox.route("127.0.0.1:8080", {
                let (dangling, _) = tokio::io::duplex(16);
                Box::new(dangling)
            }),
            "a detached inbox accepts nothing more"
        );
        set.close().await;
    }

    #[tokio::test]
    async fn a_refused_listen_fails_only_its_own_rule() {
        let set = Set::default();
        set.attach(connection(Arc::new(FakeFar::refusing_listen())))
            .await;
        let error = set
            .add(rule(Direction::Remote, "0.0.0.0:80", "svc:80"))
            .await
            .unwrap_err();
        assert!(
            matches!(error, ForwardError::RemoteBind { .. }),
            "the server's refusal keeps its own identity: {error}"
        );
        assert!(set.list().await.is_empty());
        assert!(
            set.add(rule(Direction::Local, "127.0.0.1:0", "svc:80"))
                .await
                .is_ok(),
            "a refused remote rule does not disturb the local ones"
        );
        set.close().await;
    }

    #[tokio::test]
    async fn a_session_without_an_inbound_inbox_refuses_the_remote_leg() {
        let set = Set::default();
        set.attach(session_connection()).await;
        assert_eq!(
            set.add(rule(Direction::Remote, "127.0.0.1:80", "svc:80"))
                .await
                .unwrap_err(),
            ForwardError::RemoteUnsupported {
                addr: "127.0.0.1:80".to_string()
            },
            "the unported half answers its own identity, never a bind failure"
        );
        assert!(set.list().await.is_empty());
    }

    #[tokio::test]
    async fn a_replacement_is_proven_before_the_live_rule_gives_way() {
        let far = Arc::new(FakeFar::listening("127.0.0.1:45999"));
        let set = Set::default();
        set.attach(connection(Arc::clone(&far))).await;
        let live = named("serve", Direction::Remote, "127.0.0.1:0", "svc:80");
        set.add(live.clone()).await.unwrap();
        let moved = named("serve", Direction::Remote, "127.0.0.1:0", "other:8080");
        assert_eq!(set.replace(moved.clone()).await.unwrap(), "127.0.0.1:45999");
        let entries = set.list().await;
        assert_eq!(entries.len(), 1, "one registration under the swapped name");
        assert_eq!(entries[0].spec.target, "other:8080");
        assert!(entries[0].up);

        // A replacement that cannot start leaves the live rule exactly as it was.
        let refusing = Set::default();
        refusing
            .attach(connection(Arc::new(FakeFar::refusing_listen())))
            .await;
        refusing.add(live.clone()).await.unwrap_err();
        assert!(
            refusing
                .replace(moved)
                .await
                .unwrap_err()
                .to_string()
                .contains("administratively prohibited"),
            "the server's own reason travels with the typed refusal"
        );
        assert!(refusing.list().await.is_empty());
        assert_eq!(set.list().await[0].spec.target, "other:8080");
        set.close().await;
        refusing.close().await;
    }

    #[tokio::test]
    async fn events_and_absent_names_carry_their_own_identities() {
        let seen = Arc::new(Mutex::new(Vec::<(String, bool)>::new()));
        let sink = Arc::clone(&seen);
        let set = Set::new(Some(Box::new(move |event: Event| {
            sink.lock()
                .unwrap()
                .push((event.spec.default_name(), event.up));
        })));
        assert_eq!(
            set.remove("nope").await.unwrap_err(),
            ForwardError::Unknown {
                name: "nope".to_string()
            }
        );
        set.attach(connection(Arc::new(FakeFar::direct()))).await;
        let bind = rule(Direction::Local, "127.0.0.1:0", "svc:80");
        let name = bind.default_name();
        set.add(bind).await.unwrap();
        set.remove(&name).await.unwrap();
        assert_eq!(
            seen.lock().unwrap().clone(),
            vec![(name.clone(), true), (name, false)],
            "one Up when it bound, one Down when it was removed"
        );
    }

    async fn echo_server() -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 64];
                    if let Ok(read) = socket.read(&mut buf).await {
                        let _ = socket.write_all(&buf[..read]).await;
                        let _ = socket.shutdown().await;
                    }
                });
            }
        });
        addr
    }

    /// What the forward echoed, or `None` when the far end refused or closed it —
    /// which is how a detached `-L` listener is shown to refuse rather than queue.
    async fn echoed(addr: &str, payload: &[u8]) -> Option<Vec<u8>> {
        let socket = TcpStream::connect(addr).await.ok()?;
        let (mut read, write) = socket.into_split();
        let payload = payload.to_vec();
        let writer = async move {
            let mut writer = write;
            writer.write_all(&payload).await.ok()?;
            let _ = writer.shutdown().await;
            Some(())
        };
        let reader = async {
            let mut got = Vec::new();
            read.read_to_end(&mut got).await.ok()?;
            Some(got)
        };
        let (_, echoed) = tokio::join!(writer, reader);
        echoed.filter(|bytes| !bytes.is_empty())
    }
}
