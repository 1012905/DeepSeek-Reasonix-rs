//! An in-process SSH server, so a consumer crate's transport is exercised
//! against a real handshake instead of a recording fake. Port of Go's
//! `internal/platform/remote/sshtest`: publickey, password and none auth,
//! scripted `exec`, `direct-tcpip`, `tcpip-forward` with its cancel, and a
//! subsystem arm that answers only what the server was told to serve.
//!
//! Every key is synthetic and derived from a fixed seed, so a test can name the
//! host key it expects without a keygen dependency.
//!
//! `Server::start` spawns its accept loop on the surrounding tokio runtime, so a
//! caller must hold one for the whole life of the server.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use russh::keys::ssh_key::private::{Ed25519Keypair, KeypairData};
use russh::keys::{PrivateKey, PublicKey};
use russh::server::{Auth, ChannelOpenHandle, Config, Handle, Msg, Session};
use russh::{Channel, ChannelId, ChannelOpenFailure};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::oneshot;
use tokio::task::{AbortHandle, JoinHandle};

/// The host key's seed. Distinct from every client seed so no test can
/// authenticate as the machine it is dialing.
const HOST_KEY_SEED: u8 = 1;
/// A client key seed, for a test that presents a publickey.
pub const CLIENT_KEY_SEED: u8 = 2;
/// The only subsystem name this server knows, matching Go's `name == "sftp"`.
pub const SFTP_SUBSYSTEM: &str = "sftp";

/// Builds a synthetic Ed25519 keypair from a one-byte seed.
pub fn test_key(seed: u8) -> PrivateKey {
    let keypair = Ed25519Keypair::from_seed(&[seed; 32]);
    PrivateKey::new(KeypairData::from(keypair), "reasonix-test-only")
        .expect("an ed25519 keypair always serializes")
}

/// What one `exec` request produced: stdout, stderr, exit status.
pub type ExecReply = (String, String, i32);
/// The script behind an `exec` request.
pub type ExecScript = Arc<dyn Fn(&str) -> ExecReply + Send + Sync>;

/// How the server answers. Each field is a separate capability, because a test
/// that wants a refused subsystem must still get working auth.
#[derive(Clone, Default)]
pub struct Options {
    /// Enables password auth accepting this password for any user.
    pub password: Option<String>,
    /// Enables publickey auth accepting exactly this key.
    pub authorized_key: Option<PublicKey>,
    /// Answers `exec`; `None` echoes the command line back with status 0.
    pub exec: Option<ExecScript>,
    /// Claims the `sftp` subsystem and roots it here. Go's `Options.SFTPRoot`:
    /// without it the server refuses `sftp`, which is how a test drives the
    /// exec-arm fallback.
    pub sftp_root: Option<PathBuf>,
    /// Host keys the server offers, in preference order; the first is
    /// `Server::host_key`. Go's `Options.HostKeys`.
    pub host_keys: Vec<Arc<PrivateKey>>,
}

impl Options {
    /// A server that accepts any client and echoes every command.
    pub fn open() -> Self {
        Self::default()
    }

    /// A server that accepts this password for any user.
    pub fn password(password: &str) -> Self {
        Self {
            password: Some(password.to_string()),
            ..Self::default()
        }
    }

    /// A server that offers one synthetic host key derived from a seed, so a
    /// test can dial a second identity at the same known_hosts record.
    pub fn host_key_seed(seed: u8) -> Self {
        Self {
            host_keys: vec![Arc::new(test_key(seed))],
            ..Self::default()
        }
    }
}

/// Which method a client tried, recorded so a test asserts the server saw the
/// attempt rather than only that the client failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthAttempt {
    None,
    Password,
    PublicKey,
}

/// The relay task owns the listener, so aborting it is what releases the port.
struct Forward {
    relay: JoinHandle<()>,
}

struct Shared {
    options: Options,
    exec_log: Mutex<Vec<String>>,
    auth_log: Mutex<Vec<(AuthAttempt, bool)>>,
    accepted: Mutex<Vec<AbortHandle>>,
    /// Keyed by the address a `-R` requested plus the port it was granted, which
    /// is the pair a later cancel names.
    forwards: Mutex<HashMap<(String, u32), Forward>>,
}

impl Shared {
    fn record_exec(&self, command: &str) {
        self.exec_log
            .lock()
            .expect("exec log")
            .push(command.to_string());
    }

    fn reply_for(&self, command: &str) -> ExecReply {
        match &self.options.exec {
            Some(script) => script(command),
            None => (command.to_string(), String::new(), 0),
        }
    }

    /// Only `sftp` is a subsystem this server knows, and only when a root was
    /// configured — Go's `name == "sftp" && s.enableSFT`.
    fn serves(&self, name: &str) -> bool {
        name == SFTP_SUBSYSTEM && self.options.sftp_root.is_some()
    }

    fn abort_accepted(&self) {
        let live: Vec<AbortHandle> = {
            let mut guard = self.accepted.lock().expect("accepted log");
            std::mem::take(&mut *guard)
        };
        for task in live {
            task.abort();
        }
    }

    fn release_forwards(&self) -> Vec<Forward> {
        let mut guard = self.forwards.lock().expect("forwards");
        guard.drain().map(|(_, forward)| forward).collect()
    }
}

/// A running test server. Dropping it does not stop it; call [`Server::close`].
pub struct Server {
    addr: SocketAddr,
    host_key: Arc<PrivateKey>,
    shared: Arc<Shared>,
    shutdown: Mutex<Option<oneshot::Sender<()>>>,
    accept: JoinHandle<()>,
}

impl Server {
    /// Binds 127.0.0.1:0 and serves until closed.
    pub async fn start(options: Options) -> Server {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("loopback bind");
        let addr = listener.local_addr().expect("bound address");
        let mut host_keys = options.host_keys.clone();
        if host_keys.is_empty() {
            host_keys.push(Arc::new(test_key(HOST_KEY_SEED)));
        }
        let host_key = Arc::clone(host_keys.first().expect("one host key"));
        let shared = Arc::new(Shared {
            options,
            exec_log: Mutex::new(Vec::new()),
            auth_log: Mutex::new(Vec::new()),
            accepted: Mutex::new(Vec::new()),
            forwards: Mutex::new(HashMap::new()),
        });
        let (sender, stop) = oneshot::channel();
        let accept = tokio::spawn(accept_loop(listener, stop, Arc::clone(&shared), host_keys));
        Server {
            addr,
            host_key,
            shared,
            shutdown: Mutex::new(Some(sender)),
            accept,
        }
    }

    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    /// The address string a `ResolvedHost` dials.
    pub fn address(&self) -> String {
        self.addr.to_string()
    }

    pub fn host_key(&self) -> Arc<PrivateKey> {
        Arc::clone(&self.host_key)
    }

    pub fn host_public_key(&self) -> PublicKey {
        self.host_key.public_key().clone()
    }

    /// Every command line the server was asked to run, in arrival order.
    pub fn exec_log(&self) -> Vec<String> {
        self.shared.exec_log.lock().expect("exec log").clone()
    }

    /// Every authentication attempt, with whether it was accepted.
    pub fn auth_log(&self) -> Vec<(AuthAttempt, bool)> {
        self.shared.auth_log.lock().expect("auth log").clone()
    }

    /// Ports this server still holds open on behalf of a `-R`.
    pub fn bound_forwards(&self) -> Vec<u32> {
        self.shared
            .forwards
            .lock()
            .expect("forwards")
            .keys()
            .map(|(_, port)| *port)
            .collect()
    }

    /// Closes every live client connection and leaves the server listening,
    /// which is how a test simulates a network drop.
    pub fn drop_connections(&self) {
        self.shared.abort_accepted();
    }

    /// Stops listening, closes every connection and releases every `-R` port.
    pub async fn close(self) {
        if let Some(sender) = self.shutdown.lock().expect("shutdown").take() {
            let _ = sender.send(());
        }
        self.accept.abort();
        self.shared.abort_accepted();
        for forward in self.shared.release_forwards() {
            forward.relay.abort();
        }
    }
}

async fn accept_loop(
    listener: TcpListener,
    mut stop: oneshot::Receiver<()>,
    shared: Arc<Shared>,
    host_keys: Vec<Arc<PrivateKey>>,
) {
    loop {
        let accepted = tokio::select! {
            _ = &mut stop => return,
            accepted = listener.accept() => accepted,
        };
        let (stream, _) = match accepted {
            Ok(accepted) => accepted,
            Err(_) => return,
        };
        let config = server_config(&host_keys);
        let handler = ServerHandler {
            shared: Arc::clone(&shared),
            channels: HashMap::new(),
            authenticated: false,
        };
        match russh::server::start_stream(config, stream, handler).await {
            Ok((_handle, session)) => {
                let task = tokio::spawn(session);
                shared
                    .accepted
                    .lock()
                    .expect("accepted log")
                    .push(task.abort_handle());
            }
            // A handshake that never completed is that one connection's problem:
            // dropping its stream must not stop the listener.
            Err(_) => continue,
        }
    }
}

fn server_config(host_keys: &[Arc<PrivateKey>]) -> Arc<Config> {
    Arc::new(Config {
        keys: host_keys.iter().map(|key| PrivateKey::clone(key)).collect(),
        // A rejection delay is real sshd behavior and no test wants to wait for
        // one; the default method list already carries none, password, publickey
        // and keyboard-interactive.
        auth_rejection_time: std::time::Duration::ZERO,
        auth_rejection_time_initial: Some(std::time::Duration::ZERO),
        inactivity_timeout: None,
        ..Config::default()
    })
}

/// One client connection. russh gives each connection its own handler, so the
/// channel table needs no lock.
struct ServerHandler {
    shared: Arc<Shared>,
    channels: HashMap<ChannelId, Channel<Msg>>,
    authenticated: bool,
}

impl russh::server::Handler for ServerHandler {
    type Error = russh::Error;

    fn auth_none(
        &mut self,
        _user: &str,
    ) -> impl std::future::Future<Output = Result<Auth, russh::Error>> + Send {
        let open =
            self.shared.options.password.is_none() && self.shared.options.authorized_key.is_none();
        self.record(AuthAttempt::None, open);
        async move { Ok(auth(open)) }
    }

    fn auth_password(
        &mut self,
        _user: &str,
        password: &str,
    ) -> impl std::future::Future<Output = Result<Auth, russh::Error>> + Send {
        let want = self.shared.options.password.clone();
        let accepted = want.as_deref() == Some(password);
        self.record(AuthAttempt::Password, accepted);
        async move { Ok(auth(accepted)) }
    }

    fn auth_publickey(
        &mut self,
        _user: &str,
        key: russh::server::VerifiedPublicKey<'_>,
    ) -> impl std::future::Future<Output = Result<Auth, russh::Error>> + Send {
        let presented = key.public_key.clone();
        // The wire carries no key comment, so equality is on the key data: Go
        // compares `key.Marshal()` for exactly this reason.
        let accepted = self
            .shared
            .options
            .authorized_key
            .as_ref()
            .is_some_and(|want| want.key_data() == presented.key_data());
        self.record(AuthAttempt::PublicKey, accepted);
        async move { Ok(auth(accepted)) }
    }

    fn channel_open_session(
        &mut self,
        channel: Channel<Msg>,
        reply: ChannelOpenHandle,
        _session: &mut Session,
    ) -> impl std::future::Future<Output = Result<(), russh::Error>> + Send {
        let id = channel.id();
        self.channels.insert(id, channel);
        async move {
            reply.accept().await;
            Ok(())
        }
    }

    fn exec_request(
        &mut self,
        channel: ChannelId,
        command: &[u8],
        session: &mut Session,
    ) -> impl std::future::Future<Output = Result<(), russh::Error>> + Send {
        let command = String::from_utf8_lossy(command).to_string();
        self.shared.record_exec(&command);
        let reply = self.shared.reply_for(&command);
        async move {
            // Go's session loop answers the exec request before running it, so a
            // client that asked for a reply is never left waiting on the output.
            let _ = session.channel_success(channel);
            write_exec(channel, reply, session);
            Ok(())
        }
    }

    // Go's session loop answers shell, pty-req and env with success; a client that
    // waits for that reply would otherwise hang on a request nobody serves.
    async fn shell_request(
        &mut self,
        channel: ChannelId,
        session: &mut Session,
    ) -> Result<(), russh::Error> {
        session.channel_success(channel)
    }

    async fn pty_request(
        &mut self,
        channel: ChannelId,
        _term: &str,
        _col_width: u32,
        _row_height: u32,
        _pix_width: u32,
        _pix_height: u32,
        _modes: &[(russh::Pty, u32)],
        session: &mut Session,
    ) -> Result<(), russh::Error> {
        session.channel_success(channel)
    }

    async fn env_request(
        &mut self,
        channel: ChannelId,
        _variable_name: &str,
        _variable_value: &str,
        session: &mut Session,
    ) -> Result<(), russh::Error> {
        session.channel_success(channel)
    }

    fn subsystem_request(
        &mut self,
        channel: ChannelId,
        name: &str,
        session: &mut Session,
    ) -> impl std::future::Future<Output = Result<(), russh::Error>> + Send {
        let served = self.shared.serves(name);
        let claimed = self.channels.remove(&channel);
        async move {
            if served {
                // A claimed subsystem answers the claim and carries whatever bytes
                // arrive back to the client; no SFTP codec is ported (ADR 0007).
                if let Some(channel) = claimed {
                    tokio::spawn(echo_channel(channel));
                }
                session.channel_success(channel)?;
            } else {
                // A refusal is the server's answer to that one request, so the
                // session channel stays open for the next one.
                if let Some(held) = claimed {
                    self.channels.insert(channel, held);
                }
                session.channel_failure(channel)?;
            }
            Ok(())
        }
    }

    fn channel_open_direct_tcpip(
        &mut self,
        channel: Channel<Msg>,
        host_to_connect: &str,
        port_to_connect: u32,
        _originator_address: &str,
        _originator_port: u32,
        reply: ChannelOpenHandle,
        _session: &mut Session,
    ) -> impl std::future::Future<Output = Result<(), russh::Error>> + Send {
        let address = host_to_connect.to_string();
        let port = u16::try_from(port_to_connect).unwrap_or(0);
        async move {
            match TcpStream::connect((address.as_str(), port)).await {
                Ok(socket) => {
                    reply.accept().await;
                    // The splice outlives this future, so it runs on its own task:
                    // awaiting it here would hold the session loop and stall every
                    // other channel on the connection.
                    tokio::spawn(splice(channel.into_stream(), socket));
                }
                Err(_) => reply.reject(ChannelOpenFailure::ConnectFailed).await,
            }
            Ok(())
        }
    }

    fn tcpip_forward(
        &mut self,
        address: &str,
        port: &mut u32,
        session: &mut Session,
    ) -> impl std::future::Future<Output = Result<bool, russh::Error>> + Send {
        let bind = format!("{address}:{}", *port);
        let key = address.to_string();
        let handle = session.handle();
        let shared = Arc::clone(&self.shared);
        async move {
            match grant_forward(bind, handle, shared, key).await {
                Some(bound) => {
                    // The granted port, not the requested one: a client asks for
                    // 0 and later cancels by the number it was given.
                    *port = bound;
                    Ok(true)
                }
                None => Ok(false),
            }
        }
    }

    fn cancel_tcpip_forward(
        &mut self,
        address: &str,
        port: u32,
        _session: &mut Session,
    ) -> impl std::future::Future<Output = Result<bool, russh::Error>> + Send {
        let released = self
            .shared
            .forwards
            .lock()
            .expect("forwards")
            .remove(&(address.to_string(), port));
        async move {
            if let Some(forward) = released {
                forward.relay.abort();
            }
            // sshd answers a cancel of a port it no longer holds, so this arm
            // reports the release rather than refusing a second time.
            Ok(true)
        }
    }

    fn channel_close(
        &mut self,
        channel: ChannelId,
        _session: &mut Session,
    ) -> impl std::future::Future<Output = Result<(), russh::Error>> + Send {
        self.channels.remove(&channel);
        async move { Ok(()) }
    }
}

impl ServerHandler {
    fn record(&mut self, kind: AuthAttempt, accepted: bool) {
        if self.authenticated {
            return;
        }
        if accepted {
            self.authenticated = true;
        }
        self.shared
            .auth_log
            .lock()
            .expect("auth log")
            .push((kind, accepted));
    }
}

fn auth(accepted: bool) -> Auth {
    if accepted {
        Auth::Accept
    } else {
        Auth::Reject {
            proceed_with_methods: None,
            partial_success: false,
        }
    }
}

/// Answers one exec the way a far-side shell does: the two streams apart, then
/// the status, then the close that ends the client's read.
fn write_exec(channel: ChannelId, reply: ExecReply, session: &mut Session) {
    let (stdout, stderr, code) = reply;
    if !stdout.is_empty() {
        let _ = session.data(channel, stdout.into_bytes());
    }
    if !stderr.is_empty() {
        // RFC 4254 §4.1.9: external-data code 1 is the command's stderr.
        let _ = session.extended_data(channel, 1, stderr.into_bytes());
    }
    let _ = session.exit_status_request(channel, u32::try_from(code).unwrap_or(0));
    let _ = session.eof(channel);
    let _ = session.close(channel);
}

/// Binds a `-R` listener and registers it, returning the granted port. A bind
/// that fails must answer false, which is what lets a test prove only its own
/// rule refused.
async fn grant_forward(
    bind: String,
    handle: Handle,
    shared: Arc<Shared>,
    key: String,
) -> Option<u32> {
    let listener = TcpListener::bind(&bind).await.ok()?;
    let bound = listener.local_addr().ok()?;
    let port = u32::from(bound.port());
    let relay = tokio::spawn(relay_forwards(listener, handle, bound));
    shared
        .forwards
        .lock()
        .expect("forwards")
        .insert((key, port), Forward { relay });
    Some(port)
}

async fn relay_forwards(listener: TcpListener, handle: Handle, bound: SocketAddr) {
    loop {
        let (socket, peer) = match listener.accept().await {
            Ok(accepted) => accepted,
            Err(_) => return,
        };
        let origin_port = u32::from(peer.port().max(1));
        let opened = handle
            .channel_open_forwarded_tcpip(
                bound.ip().to_string(),
                u32::from(bound.port()),
                "127.0.0.1",
                origin_port,
            )
            .await;
        match opened {
            Ok(channel) => {
                tokio::spawn(splice(channel.into_stream(), socket));
            }
            Err(_) => drop(socket),
        }
    }
}

/// Carries bytes between a channel and a socket until either side ends.
async fn splice<S>(mut channel: S, mut socket: TcpStream)
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    let _ = tokio::io::copy_bidirectional(&mut channel, &mut socket).await;
    let _ = channel.shutdown().await;
}

/// Carries a claimed subsystem's bytes back to the client until either side ends,
/// so an accepted subsystem neither stalls on an undrained window nor pretends to
/// speak a protocol: no SFTP codec is ported (ADR 0007).
async fn echo_channel(channel: Channel<Msg>) {
    let mut stream = channel.into_stream();
    let mut buf = [0u8; 512];
    loop {
        let Ok(want) = stream.read(&mut buf).await else {
            return;
        };
        if want == 0 || stream.write_all(&buf[..want]).await.is_err() {
            return;
        }
        let _ = stream.flush().await;
    }
}
