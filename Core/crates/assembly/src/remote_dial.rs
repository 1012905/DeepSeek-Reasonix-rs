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

use std::sync::Arc;
use std::time::Duration;

use reasonix_remote::auth::{AuthOptions, SecretResolver};
use reasonix_remote::connector::RusshConnector;
use reasonix_remote::dial::{Connector, DEFAULT_DIAL_TIMEOUT, EstablishedChain, dial_ssh};
use reasonix_remote::error::{DialError, HostKeyError, ResolveError};
use reasonix_remote::host::{ResolvedHost, resolve_host, resolve_jump_hosts};
use reasonix_remote::knownhosts::HostKeyPolicy;
use reasonix_remote::sshconfig::{SshConfigSource, load_user_ssh_config};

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

/// The machines this launch can reach over SSH, and the transport that reaches
/// them. One per launch, shared by whoever mounts it.
pub struct RemoteDial {
    book: RemoteBook,
    ssh: SshConfigSource,
    credentials: CredentialResolver,
    host_keys: HostKeyPolicy,
    connector: Arc<dyn Connector>,
    timeout: Duration,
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
        Self::new(
            config.remote.clone(),
            load_user_ssh_config(),
            CredentialResolver::for_root(&RootEnv::process()),
            HostKeyPolicy::new(),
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
