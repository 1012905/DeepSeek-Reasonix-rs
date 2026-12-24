//! The SSH transport dialled against the in-process server `reasonix-testkit`
//! owns, so the handshake, the host-key trust path, the jump chain, `exec`,
//! both forward arms and the subsystem refusal are proven end to end instead
//! of against a recording fake. Mirrors the Go `internal/platform/remote`
//! tests that import `platform/remote/sshtest`.

use std::path::Path;
use std::sync::{Arc, Mutex};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use reasonix_remote::auth::AuthOptions;
use reasonix_remote::connector::RusshConnector;
use reasonix_remote::dial::{DEFAULT_DIAL_TIMEOUT, EstablishedChain, dial_ssh};
use reasonix_remote::error::{AuthError, DialError, ExecError, HostKeyError, SubsystemError};
use reasonix_remote::exec::{Cancel, ScriptRequest, SshRunner};
use reasonix_remote::forward::{Direction, SessionConnection, Set, Spec};
use reasonix_remote::host::ResolvedHost;
use reasonix_remote::knownhosts::{HostKeyPolicy, HostKeyPrompt, HostKeyQuestion};
use reasonix_testkit::sshtest::{
    AuthAttempt, CLIENT_KEY_SEED, Options, SFTP_SUBSYSTEM, Server, test_key,
};
use russh::keys::{PublicKey, PublicKeyOrCertificate};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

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

async fn dial(server: &Server, auth: &AuthOptions, host_keys: &HostKeyPolicy) -> EstablishedChain {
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

/// The inbound `-R` half on the real connector: `Set` gets a live listener from
/// the session, bytes dialled to the granted port round-trip to the local
/// target, and a detach cancels the far-side bind.
#[tokio::test]
async fn a_forwarded_tcpip_channel_from_the_connector_reaches_the_local_target() {
    let echo = TcpListener::bind("127.0.0.1:0").await.expect("echo bind");
    let echo_address = echo.local_addr().expect("echo address");
    let echoed = tokio::spawn(echo_once(echo, 4));
    let server = Server::start(Options::password("pw")).await;
    let dir = tempfile::tempdir().expect("temp dir");
    let chain = dial(&server, &password("pw"), &policy(dir.path(), decider(true))).await;
    let set = Set::default();
    set.attach(Arc::new(SessionConnection::new(chain.target.clone())))
        .await;
    let bound = set
        .add(Spec {
            name: String::new(),
            direction: Direction::Remote,
            bind: "127.0.0.1:0".to_string(),
            target: echo_address.to_string(),
        })
        .await
        .expect("the far side grants an ephemeral bind");
    assert!(
        set.list().await[0].up,
        "the `-R` rule is live on the real wire"
    );
    let port = bound
        .rsplit(':')
        .next()
        .and_then(|text| text.parse::<u16>().ok())
        .expect("the listener answers host:port");
    assert_eq!(server.bound_forwards(), vec![u32::from(port)]);
    let mut socket = TcpStream::connect(("127.0.0.1", port))
        .await
        .expect("dial the forwarded port");
    socket.write_all(b"pon!").await.expect("write");
    let mut back = [0u8; 4];
    tokio::time::timeout(
        std::time::Duration::from_secs(10),
        socket.read_exact(&mut back),
    )
    .await
    .expect("the echo returns through the session inbox")
    .expect("read the echoed bytes");
    assert_eq!(&back, b"pon!");
    set.detach().await;
    assert!(
        server.bound_forwards().is_empty(),
        "detach cancels the far-side bind, not just the local loop"
    );
    set.close().await;
    drop(socket);
    chain.close().await;
    echoed.await.expect("echo task");
    server.close().await;
}

struct DroppingPublickey {
    attempts: Arc<Mutex<Vec<(AuthAttempt, bool)>>>,
}

impl russh::server::Handler for DroppingPublickey {
    type Error = russh::Error;

    async fn auth_none(&mut self, _user: &str) -> Result<russh::server::Auth, Self::Error> {
        self.attempts
            .lock()
            .unwrap()
            .push((AuthAttempt::None, false));
        Ok(russh::server::Auth::Reject {
            proceed_with_methods: Some(russh::MethodSet::from(
                &[russh::MethodKind::PublicKey, russh::MethodKind::Password][..],
            )),
            partial_success: false,
        })
    }

    async fn auth_publickey(
        &mut self,
        _user: &str,
        _key: russh::server::VerifiedPublicKey<'_>,
    ) -> Result<russh::server::Auth, Self::Error> {
        self.attempts
            .lock()
            .unwrap()
            .push((AuthAttempt::PublicKey, false));
        Ok(russh::server::Auth::Reject {
            proceed_with_methods: Some(russh::MethodSet::from(&[russh::MethodKind::Password][..])),
            partial_success: false,
        })
    }
}

/// The server explicitly removes publickey after the first signed attempt.
#[tokio::test]
async fn a_dropped_publickey_method_stops_the_remaining_identity_files() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let attempts = Arc::new(Mutex::new(Vec::new()));
    let recorded = Arc::clone(&attempts);
    let serving = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let config = Arc::new(russh::server::Config {
            keys: vec![test_key(99)],
            auth_rejection_time: std::time::Duration::ZERO,
            auth_rejection_time_initial: Some(std::time::Duration::ZERO),
            ..Default::default()
        });
        let (_, session) =
            russh::server::start_stream(config, stream, DroppingPublickey { attempts: recorded })
                .await
                .unwrap();
        let _ = session.await;
    });
    let dir = tempfile::tempdir().expect("temp dir");
    let (second, _) = write_identity(dir.path(), 2);
    let (third, _) = write_identity(dir.path(), 3);
    let target = ResolvedHost {
        identity_files: vec![second.display().to_string(), third.display().to_string()],
        identity_file_none: false,
        host_name: address.ip().to_string(),
        port: address.port(),
        user: USER.to_string(),
        ..Default::default()
    };
    let auth = AuthOptions::default().with_disable_agent(true);
    let error = dial_ssh(
        &RusshConnector,
        &target,
        &[],
        &auth,
        &policy(dir.path(), decider(true)),
        DIAL_TIMEOUT,
    )
    .await
    .expect_err("neither identity is authorized");
    let DialError::Auth {
        source: AuthError::AllRejected { remaining, .. },
        ..
    } = error
    else {
        panic!("expected AllRejected, got {error:?}");
    };
    assert_eq!(
        *attempts.lock().unwrap(),
        vec![(AuthAttempt::None, false), (AuthAttempt::PublicKey, false)],
        "the server's answer after the first file removed publickey; the second file never went on the wire"
    );
    assert!(
        !remaining.iter().any(|method| method == "publickey"),
        "the refusal identity carries the list that closed the door: {remaining:?}"
    );
    serving.await.unwrap();
}
