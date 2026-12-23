//! HOST-097 at its final boundary: the composition root builds the SSH dial
//! authority from the config it loaded, so a frontend inherits a reachable
//! transport rather than naming russh itself (ADR-0001 key choice 8). The first
//! test drives the real `host::prepare` and reads the seam off the boot it
//! returns; nothing there assigns the seam by hand. The rest drive a dial through
//! a recording transport, which is the only way the hop order, the credential
//! binding and the refusal identity answer with no SSH server on the line.

use std::ffi::OsString;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use reasonix_assembly::remote_dial::{RemoteDial, RemoteRefusal};
use reasonix_remote::auth::AuthOptions;
use reasonix_remote::dial::{
    CloseFuture, ConnectFuture, Connector, EstablishedSession, HopTransport, OpenStreamFuture,
};
use reasonix_remote::error::{
    AuthError, DialError, HostKeyError, HostKeyMismatch, HostKeyRejected, KnownHostLocation,
};
use reasonix_remote::host::ResolvedHost;
use reasonix_remote::knownhosts::HostKeyPolicy;
use reasonix_remote::sshconfig::load_user_ssh_config_from;
use reasonix_serve::boot::reasonix_config::CredentialResolver;
use reasonix_serve::boot::reasonix_config::remote::{RemoteBook, RemoteHostEntry};

/// The user config the boot reads: one plain machine, one chained machine, one
/// distribution row, and one row turned off.
const LAUNCH_CONFIG: &str = r#"
[[remote.hosts]]
name = "lab"
host = "127.0.0.1"
port = 2222
user = "boottest"
workspace = "/srv/work"
serve_install = "never"
password_env = "REASONIX_SSHWIRE_LAB_PASSWORD"

[[remote.hosts]]
name = "behind"
host = "127.0.0.1"
port = 2225
proxy_jump = "lab"

[[remote.hosts]]
name = "gpu"
kind = "wsl"
distro = "Ubuntu"

[[remote.hosts]]
name = "off"
host = "127.0.0.1"
disabled = true
"#;

/// The home root is process-wide, so the fixture puts back what it found.
struct Home {
    _dir: tempfile::TempDir,
    previous: Option<OsString>,
}

impl Drop for Home {
    fn drop(&mut self) {
        match self.previous.take() {
            Some(value) => unsafe { std::env::set_var("REASONIX_RS_HOME", value) },
            None => unsafe { std::env::remove_var("REASONIX_RS_HOME") },
        }
    }
}

/// Boots the composition root against a scratch home, which is where the seam
/// has to come from for the claim to be worth anything.
#[tokio::test]
async fn the_launch_builds_an_ssh_dial_authority_from_its_config() {
    let dir = tempfile::tempdir().expect("scratch");
    let home = dir.path().join("home");
    let cwd = dir.path().join("cwd");
    std::fs::create_dir_all(&home).expect("home");
    std::fs::create_dir_all(&cwd).expect("cwd");
    std::fs::write(home.join("config.toml"), LAUNCH_CONFIG).expect("config");
    let previous = std::env::var_os("REASONIX_RS_HOME");
    unsafe { std::env::set_var("REASONIX_RS_HOME", &home) };
    let _home = Home {
        _dir: dir,
        previous,
    };

    let boot = reasonix_assembly::host::prepare(reasonix_assembly::host::HostBootOptions {
        page: None,
        token: String::new(),
        token_mode: false,
        listen_addr: None,
        app_exe: std::path::PathBuf::new(),
        on_phase: Arc::new(|_phase| {}),
        on_log: Arc::new(|_line| {}),
        cwd: cwd.clone(),
        supervised: false,
        version: env!("CARGO_PKG_VERSION").to_owned(),
        install: None,
        studio_crash_dir: None,
        grants: reasonix_assembly::host::HostGrants::NONE,
    })
    .await
    .expect("the host boots");

    let plan = boot
        .remote
        .plan("lab")
        .expect("the book row reaches the seam through the real load");
    assert_eq!(plan.name, "lab");
    assert_eq!(plan.address, "127.0.0.1:2222");
    assert_eq!(plan.label, "boottest@127.0.0.1:2222");
    assert_eq!(plan.workspace, "/srv/work");
    assert_eq!(plan.serve_install, "never");
    assert!(plan.hops.is_empty(), "a plain machine has no hops");

    let chained = boot.remote.plan("behind").expect("the chain resolves");
    assert_eq!(
        chained.hops,
        vec!["boottest@127.0.0.1:2222".to_owned()],
        "the jump hop is named in dial order"
    );

    let adhoc = boot
        .remote
        .plan("worker@127.0.0.1:2224")
        .expect("an ad-hoc target resolves");
    assert_eq!(adhoc.user, "worker");
    assert_eq!(adhoc.address, "127.0.0.1:2224");

    let wsl = boot
        .remote
        .plan("gpu")
        .expect_err("a distribution is not a machine to dial over ssh");
    assert_eq!(wsl.code(), "remote.kind_unsupported");
    assert_eq!(wsl.host(), "gpu");

    // Refused before the transport is asked, which is the reference's arm: the
    // row stays in the book and nothing is spent on it.
    let off = boot
        .remote
        .connect("off")
        .await
        .expect_err("a disabled row is not dialled");
    assert_eq!(off.code(), "remote.disabled");
}

/// One call the transport was asked to make: where, how it was reached, and what
/// its own credential source answered.
type Call = (String, String, String);

struct Transport {
    calls: Mutex<Vec<Call>>,
    closed: Arc<AtomicUsize>,
    /// The 1-based call that fails, and with what: a hop failure and a target
    /// failure are different classes of answer.
    fail: Option<(usize, DialError)>,
}

impl Transport {
    fn new(fail: Option<(usize, DialError)>) -> Arc<Self> {
        Arc::new(Self {
            calls: Mutex::new(Vec::new()),
            closed: Arc::new(AtomicUsize::new(0)),
            fail,
        })
    }

    fn calls(&self) -> Vec<Call> {
        self.calls.lock().expect("calls").clone()
    }

    fn closed(&self) -> usize {
        self.closed.load(Ordering::SeqCst)
    }
}

impl Connector for Transport {
    fn connect<'a>(
        &'a self,
        transport: HopTransport<'a>,
        host: &'a ResolvedHost,
        auth: &'a AuthOptions,
        _host_keys: &'a HostKeyPolicy,
        _timeout: Duration,
    ) -> ConnectFuture<'a> {
        let via = match transport {
            HopTransport::Direct { address } => format!("direct:{address}"),
            HopTransport::Through(_, address) => format!("through:{address}"),
        };
        let credential = match auth.resolve_password(&host.label()) {
            Ok(value) => value,
            Err(error) => error.to_string(),
        };
        let index = {
            let mut calls = self.calls.lock().expect("calls");
            calls.push((host.label(), credential, via));
            calls.len()
        };
        let fail = match &self.fail {
            Some((at, error)) if *at == index => Some(error.clone()),
            _ => None,
        };
        let closed = self.closed.clone();
        Box::pin(async move {
            match fail {
                Some(error) => Err(error),
                None => Ok(Arc::new(Session { closed }) as Arc<dyn EstablishedSession>),
            }
        })
    }
}

struct Session {
    closed: Arc<AtomicUsize>,
}

impl EstablishedSession for Session {
    fn open_stream<'a>(&'a self, _address: &'a str) -> OpenStreamFuture<'a> {
        Box::pin(async {
            Err(DialError::Connect {
                host: String::new(),
                message: "no stream is opened by this transport".to_owned(),
            })
        })
    }

    fn close<'a>(&'a self) -> CloseFuture<'a> {
        let closed = self.closed.clone();
        Box::pin(async move {
            closed.fetch_add(1, Ordering::SeqCst);
        })
    }
}

/// A machine written down as an ssh_config alias, reached through a jump hop,
/// with its secret named rather than held.
fn book() -> RemoteBook {
    RemoteBook {
        hosts: vec![
            RemoteHostEntry {
                name: "jump".to_owned(),
                host: "192.0.2.9".to_owned(),
                user: "relay".to_owned(),
                ..RemoteHostEntry::default()
            },
            RemoteHostEntry {
                name: "box".to_owned(),
                host: "box".to_owned(),
                use_ssh_config: true,
                proxy_jump: "jump".to_owned(),
                password_env: "REASONIX_SSHWIRE_BOX_PASSWORD".to_owned(),
                ..RemoteHostEntry::default()
            },
        ],
        ..RemoteBook::default()
    }
}

/// The seam over a scratch home: ssh_config, credential store, and the transport
/// under test, with no user file or network in the way. The source keeps no
/// `ssh -G` resolver, so the answer is the file written here rather than
/// whatever OpenSSH this machine has.
fn seam(home: &std::path::Path, transport: Arc<Transport>) -> RemoteDial {
    std::fs::create_dir_all(home.join(".ssh")).expect("ssh dir");
    std::fs::write(
        home.join(".ssh").join("config"),
        "Host box\n    HostName 10.0.0.7\n    User root\n",
    )
    .expect("ssh config");
    let store = home.join("credentials.env");
    std::fs::write(&store, "REASONIX_SSHWIRE_BOX_PASSWORD=pw-from-store\n").expect("store");
    RemoteDial::new(
        book(),
        load_user_ssh_config_from(home).with_resolver(None),
        CredentialResolver::new(Some(store), home, None),
        HostKeyPolicy::new(),
        transport,
    )
}

#[tokio::test]
async fn a_dial_walks_the_chain_and_binds_the_named_credential() {
    let dir = tempfile::tempdir().expect("scratch");
    let transport = Transport::new(None);
    let dial = seam(dir.path(), transport.clone());

    assert!(
        dial.candidates().contains(&"box".to_owned()),
        "the machine's own aliases surface: {:?}",
        dial.candidates()
    );

    let link = dial.connect("box").await.expect("the stub answers");
    assert_eq!(link.hops(), 1, "one hop carries the target");
    assert_eq!(link.plan().name, "box");
    assert_eq!(link.plan().label, "root@10.0.0.7");
    assert_eq!(link.plan().hops, vec!["relay@192.0.2.9".to_owned()]);

    let calls = transport.calls();
    assert_eq!(calls.len(), 2, "one call per hop, then the target");
    assert_eq!(calls[0].0, "relay@192.0.2.9");
    assert_eq!(calls[0].2, "direct:192.0.2.9:22");
    assert!(
        calls[0].1.contains("no prompt available"),
        "a hop is never handed the target's secret: {:?}",
        calls[0].1
    );
    assert_eq!(calls[1].0, "root@10.0.0.7");
    assert_eq!(calls[1].2, "through:10.0.0.7:22");
    assert_eq!(
        calls[1].1, "pw-from-store",
        "the named secret came from the store"
    );

    link.close().await;
    assert_eq!(transport.closed(), 2, "closing the link closes every hop");
}

#[tokio::test]
async fn a_failed_dial_keeps_the_references_refusal_code() {
    let dir = tempfile::tempdir().expect("scratch");

    // The target's key contradicts the record on file: the code is the
    // reference's, and the record itself survives so a security-details view
    // can name the file and line.
    let changed = Transport::new(Some((
        2,
        DialError::HostKey(HostKeyError::Mismatch(HostKeyMismatch {
            host: "10.0.0.7:22".to_owned(),
            presented_fingerprint: "SHA256:presented".to_owned(),
            locations: vec![KnownHostLocation {
                filename: "/home/user/.ssh/known_hosts".to_owned(),
                line: 12,
            }],
        })),
    )));
    let dial = seam(dir.path(), changed.clone());
    let refusal = dial
        .connect("box")
        .await
        .expect_err("a contradicted key stops the dial");
    assert_eq!(
        refusal,
        RemoteRefusal::HostKeyChanged {
            name: "10.0.0.7:22".to_owned(),
            fingerprint: "SHA256:presented".to_owned(),
            records: vec![("/home/user/.ssh/known_hosts".to_owned(), 12usize)],
        },
        "the record that contradicts the key survives the seam"
    );
    assert_eq!(refusal.code(), "remote.host_key_changed");
    assert_eq!(changed.calls().len(), 2, "the walk reached the target");

    // A hop that will not answer carries the hop's own class up as a jump, and
    // the machine the caller asked about stays the subject of the refusal.
    let declined = Transport::new(Some((
        1,
        DialError::HostKey(HostKeyError::Rejected(HostKeyRejected {
            host: "192.0.2.9:22".to_owned(),
            detail: None,
        })),
    )));
    let dial = seam(dir.path(), declined);
    let refusal = dial
        .connect("box")
        .await
        .expect_err("a declined key is its own answer");
    assert_eq!(refusal.code(), "remote.host_key_rejected");
    assert_eq!(
        refusal,
        RemoteRefusal::Jump {
            name: "box".to_owned(),
            index: 1,
            hop: "relay@192.0.2.9".to_owned(),
            source: Box::new(RemoteRefusal::HostKeyRejected {
                name: "192.0.2.9:22".to_owned(),
                detail: String::new(),
            }),
        }
    );

    let exhausted = Transport::new(Some((
        2,
        DialError::Auth {
            host: "root@10.0.0.7".to_owned(),
            source: AuthError::AllRejected {
                host: "10.0.0.7".to_owned(),
                remaining: vec!["publickey".to_owned()],
            },
        },
    )));
    let dial = seam(dir.path(), exhausted);
    let refusal = dial
        .connect("box")
        .await
        .expect_err("an exhausted authentication is typed");
    assert_eq!(refusal.code(), "remote.auth_failed");
    assert_eq!(refusal.host(), "root@10.0.0.7");

    let silent = Transport::new(Some((
        2,
        DialError::Timeout {
            host: "root@10.0.0.7".to_owned(),
        },
    )));
    let dial = seam(dir.path(), silent);
    let refusal = dial
        .connect("box")
        .await
        .expect_err("a machine that never answers is refused");
    assert_eq!(refusal.code(), "remote.unreachable");
    assert_eq!(refusal.host(), "root@10.0.0.7");
}
