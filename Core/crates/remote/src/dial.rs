//! The dial walk: one SSH session per hop, left to right through the jump
//! chain, each hop authenticated with credential-free auth so the target's
//! stored credentials never travel upstream. The transport seam lets tests
//! drive the walk without a server.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncWrite};

use crate::auth::AuthOptions;
use crate::connector::SessionHandle;
use crate::error::{DialError, SubsystemError};
use crate::forward::{ForwardError, ListenFuture};
use crate::host::ResolvedHost;
use crate::knownhosts::HostKeyPolicy;

pub const DEFAULT_DIAL_TIMEOUT: Duration = Duration::from_secs(15);

pub type OpenStreamFuture<'a> =
    Pin<Box<dyn Future<Output = Result<Box<dyn ByteStream>, DialError>> + Send + 'a>>;
pub type CloseFuture<'a> = Pin<Box<dyn Future<Output = ()> + Send + 'a>>;
pub type ConnectFuture<'a> =
    Pin<Box<dyn Future<Output = Result<Arc<dyn EstablishedSession>, DialError>> + Send + 'a>>;
pub type SubsystemFuture<'a> =
    Pin<Box<dyn Future<Output = Result<Box<dyn ByteStream>, SubsystemError>> + Send + 'a>>;
pub type KeepaliveFuture<'a> =
    Pin<Box<dyn Future<Output = Result<(), crate::error::KeepaliveMiss>> + Send + 'a>>;
pub type LostFuture<'a> = Pin<Box<dyn Future<Output = ()> + Send + 'a>>;

/// The byte stream a handshake runs over: a direct TCP connection or a
/// channel forwarded through the previous hop.
pub trait ByteStream: AsyncRead + AsyncWrite + Unpin + Send {}

impl<T> ByteStream for T where T: AsyncRead + AsyncWrite + Unpin + Send {}

/// How the connector reaches one hop: directly, or through the session of the
/// hop before it. OpenSSH semantics: the configured transport applies to the
/// first hop only; later hops ride the preceding SSH connection.
pub enum HopTransport<'a> {
    Direct { address: &'a str },
    Through(&'a dyn EstablishedSession, &'a str),
}

/// One authenticated SSH session. The dial walk only hands it forward and closes
/// it; the two arms below are what a file layer dials a session for, and they
/// belong to the seam so no caller has to name a transport to use one.
pub trait EstablishedSession: Send + Sync {
    fn open_stream<'a>(&'a self, address: &'a str) -> OpenStreamFuture<'a>;

    fn close<'a>(&'a self) -> CloseFuture<'a>;

    /// Ask the far side to listen on `bind` (`-R`) and hand its incoming
    /// channels to a listener. Sessions without an inbound channel inbox — every
    /// test double and any transport that cannot route one — keep the default
    /// refusal, so a `-R` rule fails typed rather than silently half-bound.
    fn listen_remote<'a>(&'a self, bind: &'a str) -> ListenFuture<'a> {
        let bind = bind.to_string();
        Box::pin(async move { Err(ForwardError::RemoteUnsupported { addr: bind }) })
    }

    /// The session's own handle, for a caller that must open channels the seam
    /// does not name — above all `exec::SshRunner`. Go's `Client.SSH`. This
    /// crate's volume and bootstrap layers may call it; a frontend may not. The
    /// borrow is the session's, so a channel opened through it ends when `close`
    /// runs, and `None` says there is no SSH transport behind this session.
    fn ssh(&self) -> Option<&SessionHandle> {
        None
    }

    /// One `keepalive@openssh.com` global request with `want_reply = true`, and
    /// the typed reason it did not come back answered. Go's `keepaliveOK`
    /// (client.go:530); the watch loop decides what a miss costs, never the
    /// wording. A session lending no handle says so rather than claiming the far
    /// side refused.
    fn keepalive<'a>(&'a self) -> KeepaliveFuture<'a> {
        Box::pin(async { Err(crate::error::KeepaliveMiss::NoHandle) })
    }

    /// Resolves when the transport ends of its own accord, which is Go's
    /// `cl.Wait()` returning (client.go:501-504). A session with no way to learn
    /// that never resolves, and its watch falls back on probe misses.
    fn lost(&self) -> LostFuture<'_> {
        Box::pin(std::future::pending())
    }

    /// One session channel with `name` claimed as a subsystem, as the same byte
    /// pipe `open_stream` yields, which keeps the SFTP codec behind the volume
    /// seam. Go's `sftpfs.New` asks by hand so a refusal keeps its identity: the
    /// volume arm selects SFTP or scripts on `SubsystemError::Refused` alone, and
    /// the pipe lives no longer than the session that answered.
    fn subsystem<'a>(&'a self, name: &'a str) -> SubsystemFuture<'a> {
        let name = name.to_string();
        Box::pin(async move { Err(SubsystemError::Unsupported { name }) })
    }
}

/// Establishes one authenticated session over a transport. Production
/// implementations speak SSH; tests record what they were handed.
pub trait Connector: Send + Sync {
    fn connect<'a>(
        &'a self,
        transport: HopTransport<'a>,
        host: &'a ResolvedHost,
        auth: &'a AuthOptions,
        host_keys: &'a HostKeyPolicy,
        timeout: Duration,
    ) -> ConnectFuture<'a>;
}

/// The walk's result: the target session plus every intermediary, so the
/// caller closes the intermediaries when the target connection ends.
pub struct EstablishedChain {
    pub target: Arc<dyn EstablishedSession>,
    hops: Vec<Arc<dyn EstablishedSession>>,
}

impl std::fmt::Debug for EstablishedChain {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EstablishedChain")
            .field("hops", &self.hops.len())
            .finish()
    }
}

impl EstablishedChain {
    pub fn hops(&self) -> &[Arc<dyn EstablishedSession>] {
        &self.hops
    }

    /// Closes the target first, then the hops in reverse order.
    pub async fn close(self) {
        self.target.close().await;
        for hop in self.hops.iter().rev() {
            hop.close().await;
        }
    }
}

/// Walks the jump chain left to right, then authenticates to the target. Each
/// jump host is authenticated with `AuthOptions::hop_auth_for`, whose guard
/// drops the target's password and passphrase resolvers; the target itself
/// authenticates with the full options.
pub async fn dial_ssh(
    connector: &dyn Connector,
    host: &ResolvedHost,
    jumps: &[ResolvedHost],
    auth: &AuthOptions,
    host_keys: &HostKeyPolicy,
    timeout: Duration,
) -> Result<EstablishedChain, DialError> {
    let timeout = if timeout.is_zero() {
        DEFAULT_DIAL_TIMEOUT
    } else {
        timeout
    };
    let mut prev: Option<Arc<dyn EstablishedSession>> = None;
    let mut hops = Vec::new();
    for (index, hop) in jumps.iter().enumerate() {
        let label = hop.label();
        let address = hop.addr();
        let transport = match &prev {
            Some(session) => HopTransport::Through(session.as_ref(), &address),
            None => HopTransport::Direct { address: &address },
        };
        // Each jump host authenticates with its own credential-free auth, so
        // the target's password_env is never sent upstream to a jump host.
        let hop_auth = auth.hop_auth_for();
        match connector
            .connect(transport, hop, &hop_auth, host_keys, timeout)
            .await
        {
            Ok(session) => {
                hops.push(session.clone());
                prev = Some(session);
            }
            Err(error) => {
                close_all(&hops).await;
                return Err(DialError::Jump {
                    index: index + 1,
                    label,
                    source: Box::new(error),
                });
            }
        }
    }
    let address = host.addr();
    let transport = match &prev {
        Some(session) => HopTransport::Through(session.as_ref(), &address),
        None => HopTransport::Direct { address: &address },
    };
    let target = match connector
        .connect(transport, host, auth, host_keys, timeout)
        .await
    {
        Ok(target) => target,
        Err(error) => {
            close_all(&hops).await;
            return Err(error);
        }
    };
    Ok(EstablishedChain { target, hops })
}

/// Closes established sessions in reverse order (Go's closeAll).
async fn close_all(hops: &[Arc<dyn EstablishedSession>]) {
    for hop in hops.iter().rev() {
        hop.close().await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::SecretKind;
    use crate::host::ResolvedHost;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// What one connect call saw and did, recorded for the invariant tests.
    #[derive(Debug, Clone)]
    struct ConnectRecord {
        label: String,
        address: String,
        through: bool,
        had_password_resolver: bool,
        had_passphrase_resolver: bool,
        had_secret_prompt: bool,
        /// The credential the password plan would have authenticated with,
        /// resolved the way the real connector would.
        password_used: Option<String>,
        password_prompt_host: Option<String>,
    }

    struct FakePrompt {
        calls: Mutex<Vec<(SecretKind, String)>>,
    }

    impl crate::auth::SecretPrompt for FakePrompt {
        fn prompt(
            &self,
            kind: SecretKind,
            host: &str,
            _identity_file: &str,
        ) -> Result<String, String> {
            self.calls.lock().unwrap().push((kind, host.to_string()));
            Ok(format!("typed-secret-for-{host}"))
        }
    }

    struct FakeSession {
        closed: Arc<AtomicUsize>,
    }

    impl EstablishedSession for FakeSession {
        fn open_stream<'a>(&'a self, address: &'a str) -> OpenStreamFuture<'a> {
            Box::pin(async move {
                Err(DialError::Connect {
                    host: address.to_string(),
                    message: "fake session forwards nothing".to_string(),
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

    /// The fake transport: records what each hop was asked to authenticate
    /// with, resolving password plans through the AuthOptions the walk gave
    /// it — exactly what a production connector does.
    struct RecordingConnector {
        records: Mutex<Vec<ConnectRecord>>,
        prompt: Arc<FakePrompt>,
        closed: Arc<AtomicUsize>,
    }

    impl Connector for RecordingConnector {
        fn connect<'a>(
            &'a self,
            transport: HopTransport<'a>,
            host: &'a ResolvedHost,
            auth: &'a AuthOptions,
            _host_keys: &'a HostKeyPolicy,
            _timeout: Duration,
        ) -> ConnectFuture<'a> {
            Box::pin(async move {
                let (address, through) = match transport {
                    HopTransport::Direct { address } => (address.to_string(), false),
                    HopTransport::Through(_, address) => (address.to_string(), true),
                };
                // Resolve a password plan the way the production connector
                // would: cache, then resolver, then the host-addressed prompt.
                let calls_before = self.prompt.calls.lock().unwrap().len();
                let password_used =
                    if auth.password_resolver().is_some() || auth.secret_prompt().is_some() {
                        let host_label = host.label();
                        Some(
                            auth.resolve_password(&host_label)
                                .expect("fake prompt answers"),
                        )
                    } else {
                        None
                    };
                let password_prompt_host = {
                    let calls = self.prompt.calls.lock().unwrap();
                    (calls.len() > calls_before).then(|| calls.last().unwrap().1.clone())
                };
                self.records.lock().unwrap().push(ConnectRecord {
                    label: host.label(),
                    address,
                    through,
                    had_password_resolver: auth.password_resolver().is_some(),
                    had_passphrase_resolver: auth.passphrase_resolver().is_some(),
                    had_secret_prompt: auth.secret_prompt().is_some(),
                    password_used,
                    password_prompt_host,
                });
                Ok(Arc::new(FakeSession {
                    closed: self.closed.clone(),
                }) as Arc<dyn EstablishedSession>)
            })
        }
    }

    fn host(name: &str, address: &str, port: u16) -> ResolvedHost {
        ResolvedHost {
            name: name.to_string(),
            host_name: address.to_string(),
            port,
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

    fn stored(value: &'static str) -> crate::auth::SecretResolver {
        Arc::new(move || Ok(value.to_string()))
    }

    #[tokio::test]
    async fn a_two_hop_chain_authenticates_hops_without_the_targets_credentials() {
        let prompt = Arc::new(FakePrompt {
            calls: Mutex::new(Vec::new()),
        });
        let closed = Arc::new(AtomicUsize::new(0));
        let connector = RecordingConnector {
            records: Mutex::new(Vec::new()),
            prompt: prompt.clone(),
            closed: closed.clone(),
        };
        let jumps = vec![
            host("jump1", "jump1.example", 22),
            host("jump2", "jump2.example", 2222),
        ];
        let target = host("target", "target.example", 22);
        let auth = AuthOptions::default()
            .with_password(stored("target-stored-secret"))
            .with_secret_prompt(prompt);
        let host_keys = HostKeyPolicy::new();
        let chain = dial_ssh(
            &connector,
            &target,
            &jumps,
            &auth,
            &host_keys,
            Duration::ZERO,
        )
        .await
        .unwrap();
        let records: Vec<ConnectRecord> = connector.records.lock().unwrap().clone();
        assert_eq!(records.len(), 3);
        // Hop one rides the direct transport; hop two rides hop one.
        assert!(!records[0].through && records[0].address == "jump1.example:22");
        assert!(records[1].through && records[1].address == "jump2.example:2222");
        assert!(records[2].through && records[2].address == "target.example:22");
        // The invariant: a jump host never receives the target's stored
        // credentials, and any password it authenticates with came from a
        // prompt addressed to that hop — asserted on what each hop
        // authenticated with, not on log lines.
        for record in &records[..2] {
            assert!(
                !record.had_password_resolver,
                "{} saw the target's password resolver",
                record.label
            );
            assert!(
                !record.had_passphrase_resolver,
                "{} saw the target's passphrase resolver",
                record.label
            );
            assert!(record.had_secret_prompt);
            let used = record.password_used.as_deref().unwrap();
            assert_eq!(used, format!("typed-secret-for-{}", record.label));
            assert_eq!(
                record.password_prompt_host.as_deref(),
                Some(record.label.as_str())
            );
        }
        assert_eq!(
            records[0].password_used.as_deref(),
            Some("typed-secret-for-me@jump1.example")
        );
        assert_eq!(
            records[1].password_used.as_deref(),
            Some("typed-secret-for-me@jump2.example:2222")
        );
        // The target authenticates with its stored credential.
        assert!(records[2].had_password_resolver);
        assert_eq!(
            records[2].password_used.as_deref(),
            Some("target-stored-secret")
        );
        // Closing closes the target first, then the hops in reverse.
        chain.close().await;
        assert_eq!(closed.load(Ordering::SeqCst), 3);
    }

    #[tokio::test]
    async fn a_jump_failure_names_its_hop_and_closes_the_earlier_hops() {
        struct FailingConnector {
            records: Mutex<Vec<String>>,
            closed: Arc<AtomicUsize>,
        }
        impl Connector for FailingConnector {
            fn connect<'a>(
                &'a self,
                _transport: HopTransport<'a>,
                host: &'a ResolvedHost,
                _auth: &'a AuthOptions,
                _host_keys: &'a HostKeyPolicy,
                _timeout: Duration,
            ) -> ConnectFuture<'a> {
                Box::pin(async move {
                    self.records.lock().unwrap().push(host.label());
                    if host.name == "jump2" {
                        return Err(DialError::Connect {
                            host: host.label(),
                            message: "refused".to_string(),
                        });
                    }
                    Ok(Arc::new(FakeSession {
                        closed: self.closed.clone(),
                    }) as Arc<dyn EstablishedSession>)
                })
            }
        }
        let closed = Arc::new(AtomicUsize::new(0));
        let connector = FailingConnector {
            records: Mutex::new(Vec::new()),
            closed: closed.clone(),
        };
        let jumps = vec![
            host("jump1", "jump1.example", 22),
            host("jump2", "jump2.example", 22),
        ];
        let target = host("target", "target.example", 22);
        let error = dial_ssh(
            &connector,
            &target,
            &jumps,
            &AuthOptions::default(),
            &HostKeyPolicy::new(),
            Duration::ZERO,
        )
        .await
        .unwrap_err();
        let DialError::Jump {
            index,
            label,
            source,
        } = error
        else {
            panic!("expected Jump, got {error:?}");
        };
        assert_eq!(index, 2);
        assert_eq!(label, "me@jump2.example");
        assert!(matches!(*source, DialError::Connect { .. }));
        // The walk stops at the failed hop and closes the hops it established.
        assert_eq!(connector.records.lock().unwrap().len(), 2);
        assert_eq!(closed.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn the_chain_without_jumps_connects_only_the_target() {
        let closed = Arc::new(AtomicUsize::new(0));
        let connector = RecordingConnector {
            records: Mutex::new(Vec::new()),
            prompt: Arc::new(FakePrompt {
                calls: Mutex::new(Vec::new()),
            }),
            closed: closed.clone(),
        };
        let target = host("target", "target.example", 22);
        let chain = dial_ssh(
            &connector,
            &target,
            &[],
            &AuthOptions::default(),
            &HostKeyPolicy::new(),
            Duration::ZERO,
        )
        .await
        .unwrap();
        assert!(chain.hops().is_empty());
        let records = connector.records.lock().unwrap().clone();
        assert_eq!(records.len(), 1);
        assert!(!records[0].through);
        chain.close().await;
        assert_eq!(closed.load(Ordering::SeqCst), 1);
    }

    /// A session with no SSH transport behind it answers the subsystem arms with
    /// the identity that says so, rather than with a refusal a caller would read
    /// as the server's answer and act on by falling back to scripts.
    #[tokio::test]
    async fn a_session_without_a_transport_lends_nothing() {
        let session = FakeSession {
            closed: Arc::new(AtomicUsize::new(0)),
        };
        assert!(session.ssh().is_none());
        // A boxed stream carries no `Debug`, so the answer is read apart.
        match session.subsystem("sftp").await {
            Err(error) => assert!(
                matches!(error, SubsystemError::Unsupported { ref name } if name == "sftp"),
                "{error:?}"
            ),
            Ok(_) => panic!("a fake session claims nothing"),
        }
    }
}
