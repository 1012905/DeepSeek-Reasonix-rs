//! The launch's SSH dial authority (HOST-097): the consumer ADR-0001 key choice
//! 8 declares. The composition root builds it once from the config that boot
//! loaded, so a frontend inherits the transport instead of naming russh per
//! surface — the position the reference's `internal/frontend/remotehost` holds,
//! with that layer's snapshot lifetime: the book this launch read, not a re-load
//! per question.
//!
//! Nothing routes here yet. `/remotes*` still answers Go's unconfigured arm
//! (HOST-072), so the mount batch is what turns this seam into a pane; the
//! refusal codes are the reference's so a surface never gets two names for one
//! failure.

use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use reasonix_remote::auth::{AuthOptions, SecretResolver};
use reasonix_remote::connector::{HostKeyHandler, RusshConnector};
use reasonix_remote::dial::{Connector, DEFAULT_DIAL_TIMEOUT, EstablishedChain, dial_ssh};
use reasonix_remote::error::{DialError, HostKeyError, PoolError, ResolveError};
use reasonix_remote::exec::{Cancel, SshRunner};
use reasonix_remote::host::{ResolvedHost, resolve_host, resolve_jump_hosts};
use reasonix_remote::knownhosts::{HostKeyPolicy, HostKeyPrompt, HostKeyQuestion};
use reasonix_remote::pool::{Lease, Pool};
use reasonix_remote::sshconfig::{SshConfigSource, load_user_ssh_config};

use reasonix_serve::asks::{AskQuestion, AskStop, RemoteAskBroker};
use reasonix_serve::boot::Config;
use reasonix_serve::boot::reasonix_config::remote::RemoteBook;
use reasonix_serve::boot::reasonix_config::{CredentialResolver, RootEnv};

/// Why one machine could not be reached from this launch. Each variant is a
/// different thing to do next, and the dotted code is what a surface reads.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RemoteRefusal {
    /// The row is in the book and turned off, so nothing was dialed (Go
    /// `remote_book.go`'s `IsEnabled` arm).
    #[error("remote.disabled: {name} is turned off in the host book")]
    Disabled { name: String },
    #[error("remote.kind_unsupported: {name} is not reached over ssh (kind {kind:?})")]
    NotSsh { name: String, kind: String },
    /// The name is neither a book row nor a target that resolves to a machine.
    #[error("remote.unknown_host: {name}: {detail}")]
    Unresolved { name: String, detail: String },
    /// One hop of a `proxy_jump` chain failed; the code is that hop's own.
    #[error("remote.jump_failed: hop {index} ({hop}) of {name}: {source}")]
    Jump {
        name: String,
        index: usize,
        hop: String,
        source: Box<RemoteRefusal>,
    },
    #[error(
        "remote.host_key_changed: {name} presented {fingerprint}, which the known_hosts records contradict"
    )]
    HostKeyChanged {
        name: String,
        fingerprint: String,
        records: Vec<(String, usize)>,
    },
    #[error("remote.host_key_rejected: {name}: {detail}")]
    HostKeyRejected { name: String, detail: String },
    /// A `@revoked` record covers the presented key. The reference carries this
    /// as a known_hosts marker rather than a code of its own.
    #[error("remote.host_key_revoked: a known_hosts record marks {name}'s key as revoked")]
    HostKeyRevoked { name: String },
    /// The policy could not be consulted at all, which is a refusal to verify,
    /// never a pass.
    #[error("remote.host_key_unverified: {name}: {detail}")]
    HostKeyUnverified { name: String, detail: String },
    #[error("remote.auth_failed: {name}: {detail}")]
    Auth { name: String, detail: String },
    /// The machine never answered as an SSH endpoint: refused, unreachable, or
    /// out of time.
    #[error("remote.unreachable: {name}: {detail}")]
    Unreachable { name: String, detail: String },
}

impl RemoteRefusal {
    /// The dotted code a surface tells this failure apart by.
    pub fn code(&self) -> &'static str {
        match self {
            Self::Disabled { .. } => "remote.disabled",
            Self::NotSsh { .. } => "remote.kind_unsupported",
            Self::Unresolved { .. } => "remote.unknown_host",
            Self::Jump { source, .. } => source.code(),
            Self::HostKeyChanged { .. } => "remote.host_key_changed",
            Self::HostKeyRejected { .. } => "remote.host_key_rejected",
            Self::HostKeyRevoked { .. } => "remote.host_key_revoked",
            Self::HostKeyUnverified { .. } => "remote.host_key_unverified",
            Self::Auth { .. } => "remote.auth_failed",
            Self::Unreachable { .. } => "remote.unreachable",
        }
    }

    /// The machine the failure is reported against.
    pub fn host(&self) -> &str {
        match self {
            Self::Disabled { name }
            | Self::NotSsh { name, .. }
            | Self::Unresolved { name, .. }
            | Self::Jump { name, .. }
            | Self::HostKeyChanged { name, .. }
            | Self::HostKeyRejected { name, .. }
            | Self::HostKeyRevoked { name }
            | Self::HostKeyUnverified { name, .. }
            | Self::Auth { name, .. }
            | Self::Unreachable { name, .. } => name,
        }
    }
}

/// Why an attach did not end on a pooled connection. A dial keeps the transport's
/// own class through the projection `connect` already uses, so one failure never
/// has two names; the last three arms say the pool answered, not the machine.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum AttachError {
    #[error(transparent)]
    Resolve(RemoteRefusal),
    #[error(transparent)]
    Dial(RemoteRefusal),
    #[error("remote.cancelled: {name} was still being attached when the caller stopped waiting")]
    Cancelled { name: String },
    #[error("remote.pool_closed: this launch stopped attaching {name}")]
    PoolClosed { name: String },
    #[error("remote.no_handle: {name} lends no ssh session to open a channel on")]
    NoHandle { name: String },
}

impl AttachError {
    /// The dotted code a surface tells this failure apart by.
    pub fn code(&self) -> &'static str {
        match self {
            Self::Resolve(source) | Self::Dial(source) => source.code(),
            Self::Cancelled { .. } => "remote.cancelled",
            Self::PoolClosed { .. } => "remote.pool_closed",
            Self::NoHandle { .. } => "remote.no_handle",
        }
    }

    /// The machine the failure is reported against.
    pub fn host(&self) -> &str {
        match self {
            Self::Resolve(source) | Self::Dial(source) => source.host(),
            Self::Cancelled { name } | Self::PoolClosed { name } | Self::NoHandle { name } => name,
        }
    }
}

impl From<RemoteRefusal> for AttachError {
    fn from(source: RemoteRefusal) -> Self {
        Self::Resolve(source)
    }
}

/// One machine as this launch resolved it: what a pane lists, and what a dial
/// walked. Plain data, so a frontend renders it without naming the transport.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemotePlan {
    /// The book name, or the target as typed for an ad-hoc dial.
    pub name: String,
    /// The display form `user@host[:port]`.
    pub label: String,
    /// The `host:port` dialed, IPv6 bracketed.
    pub address: String,
    pub user: String,
    /// Jump hops in dial order, outermost first.
    pub hops: Vec<String>,
    /// The default remote workspace directory.
    pub workspace: String,
    /// auto|npm|upload|never for the far-side kernel.
    pub serve_install: String,
}

impl RemotePlan {
    fn of(host: &ResolvedHost, hops: &[ResolvedHost]) -> Self {
        Self {
            name: host.name.clone(),
            label: host.label(),
            address: host.addr(),
            user: host.user.clone(),
            hops: hops.iter().map(ResolvedHost::label).collect(),
            workspace: host.workspace.clone(),
            serve_install: host.serve_install.clone(),
        }
    }
}

/// One established link. The transport types stay behind this seam: a frontend
/// learns where it landed and how many hops carry it, and closes it.
pub struct RemoteLink {
    plan: RemotePlan,
    chain: EstablishedChain,
}

impl std::fmt::Debug for RemoteLink {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RemoteLink")
            .field("plan", &self.plan)
            .finish_non_exhaustive()
    }
}

impl RemoteLink {
    /// The machine this link was dialed from.
    pub fn plan(&self) -> &RemotePlan {
        &self.plan
    }

    /// Intermediary hops standing between this machine and the target.
    pub fn hops(&self) -> usize {
        self.chain.hops().len()
    }

    /// Closes the link: the target first, then each hop back.
    pub async fn close(self) {
        self.chain.close().await;
    }
}

/// One machine this launch is attached to, held for as long as the caller does.
/// Dropping this releases the hold and leaves the connection pooled, so the next
/// attach on that identity costs no dial; that linger is the whole point and the
/// reason this is not `RemoteLink`.
pub struct RemoteAttach {
    plan: RemotePlan,
    lease: Lease,
}

impl std::fmt::Debug for RemoteAttach {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RemoteAttach")
            .field("plan", &self.plan)
            .field("generation", &self.lease.generation())
            .finish_non_exhaustive()
    }
}

impl RemoteAttach {
    /// The machine this attach is holding, as this launch resolved it.
    pub fn plan(&self) -> &RemotePlan {
        &self.plan
    }

    /// Intermediary hops standing between this machine and the target.
    pub fn hops(&self) -> usize {
        self.lease.hops()
    }

    /// Which connect produced this connection. A caller caching a channel needs
    /// it to tell the live connection from one the pool has already replaced.
    pub fn generation(&self) -> u64 {
        self.lease.generation()
    }

    /// Reports this connection unusable, so the next attach dials a fresh one.
    /// Whoever opened a channel is the only one who learns it would not open.
    pub fn mark_dead(&self) {
        self.lease.mark_dead();
    }

    /// The pooled connection's own runner, for the kernel-side seams that open
    /// channels the seam does not name — the far-side volume and the install
    /// probe. A frontend takes a volume over this rather than a transport.
    pub fn runner(&self) -> Result<SshRunner<'_, HostKeyHandler>, AttachError> {
        self.lease
            .runner()
            .map_err(|error| attach_refusal(&self.plan.name, error))
    }
}

/// The dial's host-key question over the ask broker (Go remotehost.go's
/// `prompts.hostKey`): the verify parks on the broker until a person answers,
/// the operation ends, or patience elapses. The operation it scopes questions
/// to is the dial driver's to name (`note_operation`); one nobody named still
/// gets a question that can be found, minted by the broker.
pub struct AskKeyPrompt {
    asks: Arc<RemoteAskBroker>,
    current: Mutex<Option<(String, AskStop)>>,
}

impl AskKeyPrompt {
    pub fn new(asks: Arc<RemoteAskBroker>) -> Self {
        Self {
            asks,
            current: Mutex::new(None),
        }
    }

    /// Names the operation the next dials ask under (Go's `WithOperationID`
    /// context) and arms its stop, returned for the driver to trip when the
    /// operation ends. One slot: whoever owns the dial names it first, and the
    /// next name replaces it.
    pub fn note_operation(&self, operation_id: &str) -> AskStop {
        let stop = AskStop::arm();
        let mut current = self
            .current
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        *current = Some((operation_id.to_owned(), stop.clone()));
        stop
    }
}

impl HostKeyPrompt for AskKeyPrompt {
    fn prompt(&self, question: &HostKeyQuestion) -> Result<bool, String> {
        let (operation_id, stop) = self
            .current
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
            .unwrap_or_else(|| (String::new(), AskStop::arm()));
        let answer = self.asks.ask(
            &operation_id,
            AskQuestion {
                kind: "hostkey".to_owned(),
                host: question.host.clone(),
                address: Some(question.address.clone()),
                key_type: Some(question.key_type.clone()),
                fingerprint: Some(question.fingerprint.clone()),
                identity_file: None,
            },
            &stop,
        );
        match answer {
            Ok(answer) => Ok(answer.ok),
            Err(failure) => Err(failure.to_string()),
        }
    }
}

/// The machines this launch can reach over SSH, and the transport that reaches
/// them. One per launch, shared by whoever mounts it.
pub struct RemoteDial {
    book: RemoteBook,
    ssh: SshConfigSource,
    credentials: CredentialResolver,
    host_keys: HostKeyPolicy,
    connector: Arc<dyn Connector>,
    timeout: Duration,
    /// The attach pool, made on first use so a launch that never goes remote
    /// holds no table. One per launch is what makes a second pane free.
    pool: OnceLock<Arc<Pool>>,
}

impl std::fmt::Debug for RemoteDial {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RemoteDial")
            .field("hosts", &self.book.hosts.len())
            .field("ssh_config", &self.ssh.path())
            .field("timeout", &self.timeout)
            .finish_non_exhaustive()
    }
}

impl RemoteDial {
    /// The launch's authority: the host book the boot loaded, the machine's own
    /// `~/.ssh/config`, the credentials store the roots name, and strict
    /// host-key verification over russh. A first-seen key is refused rather than
    /// accepted quietly, because this seam has no question to ask with.
    pub fn from_launch(config: &Config) -> Self {
        Self::from_launch_with_asks(config, None)
    }

    /// The same authority with the ask channel bound (Go `prompts.build`): a
    /// first-seen host key becomes a question the dial parks on instead of the
    /// strict arm's quiet refusal. `None` keeps strict — the TUI/CLI case,
    /// which has no question to ask with.
    pub fn from_launch_with_asks(config: &Config, asks: Option<Arc<RemoteAskBroker>>) -> Self {
        let host_keys = match asks {
            Some(asks) => HostKeyPolicy::new().with_prompt(Arc::new(AskKeyPrompt::new(asks))),
            None => HostKeyPolicy::new(),
        };
        Self::new(
            config.remote.clone(),
            load_user_ssh_config(),
            CredentialResolver::for_root(&RootEnv::process()),
            host_keys,
            Arc::new(RusshConnector),
        )
    }

    /// The same authority with its collaborators named, which is how the seam is
    /// driven with no server and no user configuration behind it.
    pub fn new(
        book: RemoteBook,
        ssh: SshConfigSource,
        credentials: CredentialResolver,
        host_keys: HostKeyPolicy,
        connector: Arc<dyn Connector>,
    ) -> Self {
        Self {
            book,
            ssh,
            credentials,
            host_keys,
            connector,
            timeout: DEFAULT_DIAL_TIMEOUT,
            pool: OnceLock::new(),
        }
    }

    /// The aliases this machine's own `ssh_config` knows (Go `Candidates`):
    /// filling the book by hand when the addresses are written down next door is
    /// the step people skip.
    pub fn candidates(&self) -> Vec<String> {
        self.ssh.aliases()
    }

    /// Where a name or `[user@]host[:port]` target would dial, hop by hop, with
    /// nothing attempted on it.
    pub fn plan(&self, name: &str) -> Result<RemotePlan, RemoteRefusal> {
        let (host, hops) = self.walk(name)?;
        Ok(RemotePlan::of(&host, &hops))
    }

    /// Dials the machine through its jump chain. Each hop is authenticated
    /// without the target's credentials, which is the transport's invariant and
    /// the reason the credential names are bound here rather than resolved.
    pub async fn connect(&self, name: &str) -> Result<RemoteLink, RemoteRefusal> {
        let (host, hops) = self.walk(name)?;
        let plan = RemotePlan::of(&host, &hops);
        let auth = self.auth_for(&host);
        let chain = dial_ssh(
            self.connector.as_ref(),
            &host,
            &hops,
            &auth,
            &self.host_keys,
            self.timeout,
        )
        .await
        .map_err(|error| dial_refusal(&plan.name, error))?;
        Ok(RemoteLink { plan, chain })
    }

    /// Attaches the machine through the launch's pool: one connection per resolved
    /// identity, a dead one replaced on the next call, and nothing torn down while
    /// a holder stands on it. `cancel` bounds this caller's wait and never the
    /// connection it may produce.
    // Go: attach/attach.go:270 Pool.Attach.
    pub async fn attach(&self, name: &str, cancel: &Cancel) -> Result<RemoteAttach, AttachError> {
        let (host, hops) = self.walk(name)?;
        let plan = RemotePlan::of(&host, &hops);
        let auth = self.auth_for(&host);
        let lease = self
            .pool()
            .acquire(&host, &hops, &auth, cancel)
            .await
            .map_err(|error| attach_refusal(name, error))?;
        Ok(RemoteAttach { plan, lease })
    }

    /// How many connections this launch has attached, idle or in use.
    pub fn pooled(&self) -> usize {
        self.pool.get().map_or(0, |pool| pool.len())
    }

    /// Closes every connection no holder keeps and whose linger elapsed, and
    /// every quarantined one. A pane reading [`RemoteDial::pooled`] runs this
    /// first, so the count is what is attached rather than what is lingering.
    pub async fn flush(&self) -> usize {
        match self.pool.get() {
            Some(pool) => pool.flush().await,
            None => 0,
        }
    }

    /// The launch's table of established connections, made on first use. Built
    /// lazily so the pool lives exactly as long as the first attach does.
    fn pool(&self) -> Arc<Pool> {
        Arc::clone(self.pool.get_or_init(|| {
            Arc::new(
                Pool::new(Arc::clone(&self.connector), self.host_keys.clone())
                    .with_dial_timeout(self.timeout),
            )
        }))
    }

    /// Resolves the target and its hops, refusing a machine the book turned off
    /// before anything is attempted on it.
    fn walk(&self, name: &str) -> Result<(ResolvedHost, Vec<ResolvedHost>), RemoteRefusal> {
        if let Some(entry) = self.book.find(name)
            && entry.disabled
        {
            return Err(RemoteRefusal::Disabled {
                name: name.to_owned(),
            });
        }
        let host = resolve_host(&self.book, name, Some(&self.ssh))
            .map_err(|error| resolve_refusal(name, error))?;
        let hops = resolve_jump_hosts(&self.book, &host.proxy_jump, Some(&self.ssh))
            .map_err(|error| resolve_refusal(name, error))?;
        Ok((host, hops))
    }

    /// Binds a machine's declared credential names to the store, as Go's
    /// `attach.AuthFor` does: names travel, values are read when a method needs
    /// one, so an unused secret is never spent and a retry re-reads the store.
    fn auth_for(&self, host: &ResolvedHost) -> AuthOptions {
        let mut auth = AuthOptions::default();
        if !host.passphrase_env.is_empty() {
            auth = auth.with_passphrase(self.secret(&host.passphrase_env));
        }
        if !host.password_env.is_empty() {
            auth = auth.with_password(self.secret(&host.password_env));
        }
        auth
    }

    fn secret(&self, name: &str) -> SecretResolver {
        let store = self.credentials.clone();
        let name = name.to_owned();
        Arc::new(move || {
            let read = store.resolve_global_first(&name);
            // An unset name is its own failure: offering the empty string the
            // reference offers would read as a rejected password.
            match read.set {
                true => Ok(read.value),
                false => Err(format!("no credential is stored under {name}")),
            }
        })
    }
}

fn resolve_refusal(name: &str, error: ResolveError) -> RemoteRefusal {
    match error {
        ResolveError::NotSshHost { name, kind } => RemoteRefusal::NotSsh { name, kind },
        ResolveError::Jump {
            index,
            label,
            source,
        } => RemoteRefusal::Jump {
            name: name.to_owned(),
            index,
            hop: label,
            source: Box::new(resolve_refusal(name, *source)),
        },
        other => RemoteRefusal::Unresolved {
            name: name.to_owned(),
            detail: other.to_string(),
        },
    }
}

/// Projects the pool's answer onto the seam. The dial's own class goes through
/// the same mapper `connect` uses; only the three pool answers get codes of their
/// own, because only the pool can say them.
fn attach_refusal(name: &str, error: PoolError) -> AttachError {
    match error {
        PoolError::Cancelled { .. } => AttachError::Cancelled {
            name: name.to_owned(),
        },
        PoolError::Closed { .. } => AttachError::PoolClosed {
            name: name.to_owned(),
        },
        PoolError::NoHandle { .. } => AttachError::NoHandle {
            name: name.to_owned(),
        },
        PoolError::Dial { source, .. } => AttachError::Dial(dial_refusal(name, *source)),
    }
}

fn dial_refusal(name: &str, error: DialError) -> RemoteRefusal {
    match error {
        DialError::HostKey(key) => host_key_refusal(name, key),
        DialError::Auth { host, source } => RemoteRefusal::Auth {
            name: host,
            detail: source.to_string(),
        },
        DialError::Connect { host, message } | DialError::Handshake { host, message } => {
            RemoteRefusal::Unreachable {
                name: host,
                detail: message,
            }
        }
        DialError::Timeout { host } => RemoteRefusal::Unreachable {
            name: host,
            detail: "the dial timeout elapsed".to_owned(),
        },
        DialError::Jump {
            index,
            label,
            source,
        } => RemoteRefusal::Jump {
            name: name.to_owned(),
            index,
            hop: label,
            source: Box::new(dial_refusal(name, *source)),
        },
    }
}

fn host_key_refusal(name: &str, error: HostKeyError) -> RemoteRefusal {
    match error {
        HostKeyError::Mismatch(mismatch) => RemoteRefusal::HostKeyChanged {
            name: mismatch.host,
            fingerprint: mismatch.presented_fingerprint,
            records: mismatch
                .locations
                .iter()
                .map(|record| (record.filename.clone(), record.line))
                .collect(),
        },
        HostKeyError::Rejected(rejected) => RemoteRefusal::HostKeyRejected {
            name: rejected.host,
            detail: rejected.detail.unwrap_or_default(),
        },
        HostKeyError::Revoked { host, .. } => RemoteRefusal::HostKeyRevoked { name: host },
        other => RemoteRefusal::HostKeyUnverified {
            name: name.to_owned(),
            detail: other.to_string(),
        },
    }
}

#[cfg(test)]
#[path = "asks_prompt_tests.rs"]
mod asks_prompt_tests;
