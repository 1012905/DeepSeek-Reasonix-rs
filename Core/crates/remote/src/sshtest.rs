//! An in-process SSH server, so this crate's transport is exercised against a
//! real handshake instead of a recording fake. Port of Go's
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::AuthOptions;
    use crate::connector::RusshConnector;
    use crate::dial::{DEFAULT_DIAL_TIMEOUT, EstablishedChain, dial_ssh};
    use crate::error::{AuthError, DialError, ExecError, HostKeyError, SubsystemError};
    use crate::exec::{Cancel, ScriptRequest, SshRunner};
    use crate::host::ResolvedHost;
    use crate::knownhosts::{HostKeyPolicy, HostKeyPrompt, HostKeyQuestion};
    use base64::Engine as _;
    use base64::engine::general_purpose::STANDARD as BASE64;
    use russh::keys::PublicKeyOrCertificate;
    use std::path::Path;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    const DIAL_TIMEOUT: std::time::Duration = DEFAULT_DIAL_TIMEOUT;
    const USER: &str = "me";

    fn decider(accept: bool) -> Arc<Decider> {
        Arc::new(Decider {
            accept,
            asked: Mutex::new(Vec::new()),
        })
    }

    /// A policy that reads no developer file: the system list names a path that
    /// does not exist and the managed append lands in the test's own directory.
    fn policy(dir: &Path, prompt: Arc<Decider>) -> HostKeyPolicy {
        HostKeyPolicy::new()
            .with_system_known_hosts(vec![dir.join("absent-known_hosts")])
            .with_managed_path(Some(dir.join("managed-known_hosts")))
            .with_prompt(prompt)
    }

    /// One known_hosts record for this server's address, holding the key built
    /// from `seed` — which lets a test store a key the server does not have.
    fn record(server: &Server, seed: u8) -> String {
        let key = test_key(seed);
        let public = key.public_key();
        let blob = public
            .to_bytes()
            .expect("a host key always encodes to its wire form");
        // x/crypto's Normalize brackets every port but 22, so this is both the
        // record OpenSSH writes and the one `append_managed` writes here.
        format!(
            "[{}]:{} {} {}\n",
            server.addr().ip(),
            server.addr().port(),
            public.algorithm().as_str(),
            BASE64.encode(blob)
        )
    }

    /// A recorded answer to a host-key prompt.
    struct Decider {
        accept: bool,
        asked: Mutex<Vec<String>>,
    }

    impl HostKeyPrompt for Decider {
        fn prompt(&self, question: &HostKeyQuestion) -> Result<bool, String> {
            self.asked
                .lock()
                .expect("prompt log")
                .push(question.address.clone());
            Ok(self.accept)
        }
    }

    fn host(server: &Server) -> ResolvedHost {
        ResolvedHost {
            name: "test".to_string(),
            host_name: server.addr().ip().to_string(),
            port: server.addr().port(),
            user: "me".to_string(),
            identity_file: String::new(),
            identity_files: Vec::new(),
            identity_file_none: true,
            identities_only: false,
            passphrase_env: String::new(),
            password_env: String::new(),
            proxy_jump: Vec::new(),
            workspace: String::new(),
            serve_install: String::new(),
            forwards: Vec::new(),
        }
    }

    /// The same host authenticated by an identity file instead of a secret.
    fn key_host(server: &Server, path: &Path) -> ResolvedHost {
        let identity = path.display().to_string();
        ResolvedHost {
            identity_file: identity.clone(),
            identity_files: vec![identity],
            identity_file_none: false,
            ..host(server)
        }
    }

    /// Writes an unencrypted identity file, which is what the auth plan reads.
    fn write_identity(dir: &Path, seed: u8) -> (std::path::PathBuf, PublicKey) {
        let key = test_key(seed);
        let public = key.public_key().clone();
        let path = dir.join(format!("id-{seed}"));
        key.write_openssh_file(&path, russh::keys::ssh_key::LineEnding::LF)
            .expect("an unencrypted key writes");
        (path, public)
    }

    fn password(secret: &'static str) -> AuthOptions {
        AuthOptions::default()
            .with_disable_agent(true)
            .with_password(Arc::new(move || Ok(secret.to_string())))
    }

    async fn dial(
        server: &Server,
        auth: &AuthOptions,
        host_keys: &HostKeyPolicy,
    ) -> EstablishedChain {
        dial_ssh(
            &RusshConnector,
            &host(server),
            &[],
            auth,
            host_keys,
            DIAL_TIMEOUT,
        )
        .await
        .expect("dial the test server")
    }

    /// The client half of a `-R`: every connection the far side accepts on the
    /// forwarded port is dialled onward to `target`, which is what a real
    /// loopback forward does.
    struct Forwarded {
        target: String,
    }

    impl russh::client::Handler for Forwarded {
        type Error = russh::Error;

        async fn check_server_key(
            &mut self,
            _key: &PublicKeyOrCertificate,
        ) -> Result<bool, Self::Error> {
            Ok(true)
        }

        async fn server_channel_open_forwarded_tcpip(
            &mut self,
            channel: russh::Channel<russh::client::Msg>,
            _connected_address: &str,
            _connected_port: u32,
            _originator_address: &str,
            _originator_port: u32,
            reply: russh::client::ChannelOpenHandle,
            _session: &mut russh::client::Session,
        ) -> Result<(), Self::Error> {
            let target = self.target.clone();
            tokio::spawn(async move {
                reply.accept().await;
                if let Ok(socket) = TcpStream::connect(target).await {
                    let mut channel = channel.into_stream();
                    let mut socket = socket;
                    let _ = tokio::io::copy_bidirectional(&mut channel, &mut socket).await;
                }
            });
            Ok(())
        }
    }

    /// Answers one socket with exactly the bytes it was promised, standing in for
    /// the far-side service a forward exists to reach.
    async fn echo_once(listener: TcpListener, want: usize) {
        let (mut socket, _) = listener.accept().await.expect("echo accept");
        let mut buf = vec![0u8; want];
        if socket.read_exact(&mut buf).await.is_ok() {
            let _ = socket.write_all(&buf).await;
        }
        let _ = socket.shutdown().await;
    }

    #[tokio::test]
    async fn a_password_dial_finishes_a_real_handshake_and_keeps_the_key() {
        let server = Server::start(Options::password("hunter2")).await;
        let dir = tempfile::tempdir().expect("temp dir");
        let prompt = decider(true);
        let chain = dial(
            &server,
            &password("hunter2"),
            &policy(dir.path(), prompt.clone()),
        )
        .await;
        assert!(chain.hops().is_empty());
        assert_eq!(
            server.auth_log(),
            vec![(AuthAttempt::None, false), (AuthAttempt::Password, true)]
        );
        assert_eq!(prompt.asked.lock().expect("prompt log").len(), 1);
        let stored = std::fs::read_to_string(dir.path().join("managed-known_hosts"))
            .expect("the accepted key was appended");
        assert!(stored.contains("ssh-ed25519"), "{stored}");
        chain.close().await;
        server.close().await;
    }

    #[tokio::test]
    async fn a_refused_host_key_prompt_ends_the_dial_before_auth() {
        let server = Server::start(Options::password("hunter2")).await;
        let dir = tempfile::tempdir().expect("temp dir");
        let prompt = decider(false);
        let error = dial_ssh(
            &RusshConnector,
            &host(&server),
            &[],
            &password("hunter2"),
            &policy(dir.path(), prompt.clone()),
            DIAL_TIMEOUT,
        )
        .await
        .expect_err("a refused key must not dial");
        assert!(
            matches!(error, DialError::HostKey(HostKeyError::Rejected(_))),
            "{error:?}"
        );
        assert!(server.auth_log().is_empty(), "auth ran after a refusal");
        server.close().await;
    }

    #[tokio::test]
    async fn a_stored_key_that_disagrees_is_a_mismatch_no_prompt_can_pass() {
        let server = Server::start(Options {
            password: Some("hunter2".to_string()),
            ..Options::host_key_seed(7)
        })
        .await;
        let dir = tempfile::tempdir().expect("temp dir");
        let system = dir.path().join("system-known_hosts");
        std::fs::write(&system, record(&server, 9).as_bytes()).expect("write record");
        let prompt = decider(true);
        let host_keys = HostKeyPolicy::new()
            .with_system_known_hosts(vec![system])
            .with_managed_path(Some(dir.path().join("managed-known_hosts")))
            .with_prompt(prompt.clone());
        let error = dial_ssh(
            &RusshConnector,
            &host(&server),
            &[],
            &password("hunter2"),
            &host_keys,
            DIAL_TIMEOUT,
        )
        .await
        .expect_err("a mismatching key must not dial");
        assert!(
            matches!(error, DialError::HostKey(HostKeyError::Mismatch(_))),
            "{error:?}"
        );
        assert!(
            prompt.asked.lock().expect("prompt log").is_empty(),
            "a mismatch is not a prompt"
        );
        server.close().await;
    }

    #[tokio::test]
    async fn a_wrong_password_is_reported_as_an_exhausted_method_set() {
        let server = Server::start(Options::password("hunter2")).await;
        let dir = tempfile::tempdir().expect("temp dir");
        let error = dial_ssh(
            &RusshConnector,
            &host(&server),
            &[],
            &password("wrong"),
            &policy(dir.path(), decider(true)),
            DIAL_TIMEOUT,
        )
        .await
        .expect_err("a wrong password must not dial");
        assert!(
            matches!(
                error,
                DialError::Auth {
                    source: AuthError::AllRejected { .. },
                    ..
                }
            ),
            "{error:?}"
        );
        assert_eq!(
            server.auth_log(),
            vec![(AuthAttempt::None, false), (AuthAttempt::Password, false)]
        );
        server.close().await;
    }

    #[tokio::test]
    async fn an_identity_file_authenticates_by_publickey() {
        let dir = tempfile::tempdir().expect("temp dir");
        let (path, public) = write_identity(dir.path(), CLIENT_KEY_SEED);
        let server = Server::start(Options {
            authorized_key: Some(public),
            ..Options::open()
        })
        .await;
        let chain = dial_ssh(
            &RusshConnector,
            &key_host(&server, &path),
            &[],
            &AuthOptions::default().with_disable_agent(true),
            &policy(dir.path(), decider(true)),
            DIAL_TIMEOUT,
        )
        .await
        .expect("publickey dial");
        assert_eq!(
            server.auth_log(),
            vec![(AuthAttempt::None, false), (AuthAttempt::PublicKey, true)]
        );
        chain.close().await;
        server.close().await;
    }

    #[tokio::test]
    async fn a_jump_host_never_sees_the_targets_password() {
        let dir = tempfile::tempdir().expect("temp dir");
        let (path, public) = write_identity(dir.path(), CLIENT_KEY_SEED);
        let jump = Server::start(Options {
            authorized_key: Some(public),
            ..Options::open()
        })
        .await;
        let end = Server::start(Options::password("target-only")).await;
        let chain = dial_ssh(
            &RusshConnector,
            &host(&end),
            std::slice::from_ref(&key_host(&jump, &path)),
            &password("target-only"),
            &policy(dir.path(), decider(true)),
            DIAL_TIMEOUT,
        )
        .await
        .expect("two-hop dial");
        assert_eq!(chain.hops().len(), 1);
        // The hop authenticated by key; the target's secret never crossed it.
        assert_eq!(
            jump.auth_log(),
            vec![(AuthAttempt::None, false), (AuthAttempt::PublicKey, true)]
        );
        assert_eq!(
            end.auth_log(),
            vec![(AuthAttempt::None, false), (AuthAttempt::Password, true)]
        );
        chain.close().await;
        end.close().await;
        jump.close().await;
    }

    #[tokio::test]
    async fn a_credential_free_dial_authenticates_through_the_none_probe() {
        // Go's client sends `none` first on every dial (client_auth.go:72-79,
        // :170-183) and a server with no credential accepts it, which is Go's
        // `sshtest.go:95` NoClientAuth host: reachable through the connector,
        // not only through a raw harness client.
        let server = Server::start(Options::open()).await;
        let dir = tempfile::tempdir().expect("temp dir");
        let chain = dial_ssh(
            &RusshConnector,
            &host(&server),
            &[],
            &AuthOptions::default().with_disable_agent(true),
            &policy(dir.path(), decider(true)),
            DIAL_TIMEOUT,
        )
        .await
        .expect("a server that accepts none is a working configuration");
        assert_eq!(server.auth_log(), vec![(AuthAttempt::None, true)]);
        chain.close().await;
        server.close().await;
    }

    #[tokio::test]
    async fn a_refused_none_probe_reports_the_servers_own_methods() {
        // An empty plan against a server that refuses none still ends on the
        // typed refusal, and the identity carries the list the server sent
        // rather than a placeholder sentence.
        let server = Server::start(Options {
            authorized_key: Some(test_key(CLIENT_KEY_SEED).public_key().clone()),
            ..Options::open()
        })
        .await;
        let dir = tempfile::tempdir().expect("temp dir");
        let error = dial_ssh(
            &RusshConnector,
            &host(&server),
            &[],
            &AuthOptions::default().with_disable_agent(true),
            &policy(dir.path(), decider(true)),
            DIAL_TIMEOUT,
        )
        .await
        .expect_err("a refused probe and no credential must not dial");
        let DialError::Auth {
            source: AuthError::AllRejected { remaining, .. },
            ..
        } = error
        else {
            panic!("expected AllRejected, got {error:?}");
        };
        assert!(
            remaining.iter().any(|method| method == "publickey"),
            "the server's method list must travel in the identity: {remaining:?}"
        );
        assert_eq!(server.auth_log(), vec![(AuthAttempt::None, false)]);
        server.close().await;
    }

    #[tokio::test]
    async fn a_direct_tcpip_channel_carries_bytes_both_ways() {
        let echo = TcpListener::bind("127.0.0.1:0").await.expect("echo bind");
        let echo_address = echo.local_addr().expect("echo address");
        let echoed = tokio::spawn(echo_once(echo, 4));
        let server = Server::start(Options::password("pw")).await;
        let dir = tempfile::tempdir().expect("temp dir");
        let chain = dial(&server, &password("pw"), &policy(dir.path(), decider(true))).await;
        let mut stream = chain
            .target
            .open_stream(&echo_address.to_string())
            .await
            .expect("direct-tcpip channel");
        stream.write_all(b"ping").await.expect("write ping");
        let mut back = [0u8; 4];
        stream.read_exact(&mut back).await.expect("read pong");
        assert_eq!(&back, b"ping");
        drop(stream);
        chain.close().await;
        echoed.await.expect("echo task");
        server.close().await;
    }

    /// Go reaches an exec channel through `Client.SSH`; the seam's answer is the
    /// handle it lends, so a script runs on the dialled session and not on a
    /// second connection the test opened itself.
    #[tokio::test]
    async fn a_script_runs_on_the_handle_the_session_lends() {
        let server = Server::start(Options {
            exec: Some(Arc::new(|command: &str| {
                if command.contains("loud") {
                    return ("out".to_string(), "err".to_string(), 3);
                }
                (command.to_string(), String::new(), 0)
            })),
            ..Options::password("pw")
        })
        .await;
        let dir = tempfile::tempdir().expect("temp dir");
        let chain = dial(&server, &password("pw"), &policy(dir.path(), decider(true))).await;
        let handle = chain
            .target
            .ssh()
            .expect("a russh session lends its own handle");
        let cancel = Cancel::new();
        let result = SshRunner::new(handle)
            .run(ScriptRequest {
                op: "probe",
                stdin: None,
                body: "echo loud",
                args: &[],
                cancel: &cancel,
            })
            .await
            .expect("the script runs");
        assert_eq!(result.stdout, b"out");
        assert_eq!(result.stderr, b"err");
        assert_eq!(result.exit_code, 3);
        assert_eq!(
            server.exec_log(),
            vec!["/bin/sh -c 'echo loud' sh".to_string()]
        );
        chain.close().await;
        server.close().await;
    }

    #[tokio::test]
    async fn a_cancelled_script_names_the_cancellation() {
        let server = Server::start(Options::password("pw")).await;
        let dir = tempfile::tempdir().expect("temp dir");
        let chain = dial(&server, &password("pw"), &policy(dir.path(), decider(true))).await;
        let handle = chain.target.ssh().expect("the session lends its handle");
        let cancel = Cancel::new();
        cancel.cancel();
        let error = SshRunner::new(handle)
            .run(ScriptRequest {
                op: "install",
                stdin: None,
                body: "true",
                args: &[],
                cancel: &cancel,
            })
            .await
            .expect_err("a cancelled script says so");
        assert!(
            matches!(error, ExecError::Cancelled { ref op } if op == "install"),
            "{error:?}"
        );
        chain.close().await;
        server.close().await;
    }

    /// Go's `sftpfs.New` asks for the subsystem by hand so a refusal is the typed
    /// `ErrSubsystemRefused` rather than the library's unnamed error string, and
    /// `Client.Volume` selects the exec arm on that answer. The codec itself is not
    /// ported (ADR 0007), so the claim is proven by a byte round-trip.
    #[tokio::test]
    async fn a_claimed_subsystem_carries_bytes_over_the_session_seam() {
        let root = tempfile::tempdir().expect("sftp root");
        let server = Server::start(Options {
            sftp_root: Some(root.path().to_path_buf()),
            ..Options::password("pw")
        })
        .await;
        let dir = tempfile::tempdir().expect("temp dir");
        let chain = dial(&server, &password("pw"), &policy(dir.path(), decider(true))).await;
        let mut pipe = chain
            .target
            .subsystem(SFTP_SUBSYSTEM)
            .await
            .expect("the server claims sftp");
        pipe.write_all(b"sftp-init").await.expect("write claim");
        let mut back = [0u8; 9];
        pipe.read_exact(&mut back).await.expect("read answer");
        assert_eq!(&back, b"sftp-init");
        drop(pipe);
        chain.close().await;
        server.close().await;
    }

    /// A refusal is the server's answer to one request: the session stays usable,
    /// so the caller can take the exec arm the refusal selects.
    #[tokio::test]
    async fn a_refused_subsystem_is_typed_and_the_session_still_lends_its_handle() {
        let server = Server::start(Options::password("pw")).await;
        let dir = tempfile::tempdir().expect("temp dir");
        let chain = dial(&server, &password("pw"), &policy(dir.path(), decider(true))).await;
        // A boxed stream carries no `Debug`, so the answer is read apart.
        match chain.target.subsystem(SFTP_SUBSYSTEM).await {
            Err(error) => assert!(
                matches!(error, SubsystemError::Refused { ref name } if name == SFTP_SUBSYSTEM),
                "{error:?}"
            ),
            Ok(_) => panic!("this server serves no sftp"),
        }
        let handle = chain
            .target
            .ssh()
            .expect("a refusal says nothing about the session");
        let cancel = Cancel::new();
        let result = SshRunner::new(handle)
            .run(ScriptRequest {
                op: "fallback",
                stdin: None,
                body: "echo on",
                args: &[],
                cancel: &cancel,
            })
            .await
            .expect("the exec arm runs after the refusal");
        assert_eq!(result.exit_code, 0);
        // The second attempt answers the same way: the transport is alive and the
        // server still refuses, which is the pair `Volume` selects the arm on.
        match chain.target.subsystem(SFTP_SUBSYSTEM).await {
            Err(error) => assert!(matches!(error, SubsystemError::Refused { .. }), "{error:?}"),
            Ok(_) => panic!("an unrooted server must keep refusing sftp"),
        }
        chain.close().await;
        server.close().await;
    }

    #[tokio::test]
    async fn a_remote_forward_hands_back_a_port_the_far_side_can_dial() {
        let echo = TcpListener::bind("127.0.0.1:0").await.expect("echo bind");
        let echo_address = echo.local_addr().expect("echo address");
        let echoed = tokio::spawn(echo_once(echo, 3));
        let server = Server::start(Options::open()).await;
        let mut handle = russh::client::connect(
            Arc::new(russh::client::Config::default()),
            host(&server).addr(),
            Forwarded {
                target: echo_address.to_string(),
            },
        )
        .await
        .expect("handshake with a forwarding client");
        handle.authenticate_none(USER).await.expect("none auth");
        let bound = handle
            .tcpip_forward("127.0.0.1", 0)
            .await
            .expect("tcpip-forward");
        assert_eq!(server.bound_forwards(), vec![bound]);
        let mut socket = TcpStream::connect(("127.0.0.1", u16::try_from(bound).expect("port")))
            .await
            .expect("dial the forwarded port");
        socket.write_all(b"pon").await.expect("write");
        let mut back = [0u8; 3];
        socket.read_exact(&mut back).await.expect("read");
        assert_eq!(&back, b"pon");
        handle
            .cancel_tcpip_forward("127.0.0.1", bound)
            .await
            .expect("the cancel is acknowledged");
        assert!(server.bound_forwards().is_empty());
        drop(socket);
        drop(handle);
        echoed.await.expect("echo task");
        server.close().await;
    }
}
