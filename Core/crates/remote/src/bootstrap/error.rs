//! Why a cold connect did not land a kernel. A cold connect has many ways to
//! fail and they have different next moves — install node, fix a PATH, switch
//! strategies, use another machine — so each is one variant rather than a
//! sentence the reader parses.

use crate::error::ExecError;

/// What asking the account's own shell for its environment produced.
// Go: loginenv.go:16-27 EnvOutcome.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum EnvOutcome {
    /// No usable answer: no shell resolved, the shell said nothing parseable,
    /// the transport failed, or the value was rejected.
    #[default]
    Unavailable,
    /// The PATH the user's terminal sees.
    Captured,
    /// The account's shell cannot evaluate POSIX arithmetic, so the capture
    /// script means nothing to it; commands keep the exec PATH.
    NonPosix,
}

/// A machine nothing can be installed onto: an OS or an architecture with no
/// release. There is nothing to retry, so a caller has to tell this apart.
// Go: platform.go:12 ErrUnsupportedRemote.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("bootstrap: unsupported remote: {reason}")]
pub struct UnsupportedRemote {
    pub reason: String,
}

/// A machine that has a reasonix of a line too old. One is answered by upgrading
/// over there, the other by installing, and "install failed" sends the reader to
/// the wrong one of the two.
// Go: platform.go:50 KernelTooOldError.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum KernelTooOld {
    #[error("bootstrap: remote reasonix {found} is older than {need}")]
    Bare { found: String, need: String },
    #[error("bootstrap: remote reasonix {found} is older than {need}: {source}")]
    WithCause {
        found: String,
        need: String,
        source: Box<BootstrapError>,
    },
}

impl KernelTooOld {
    pub fn with_cause(found: String, need: String, source: BootstrapError) -> Self {
        Self::WithCause {
            found,
            need,
            source: Box::new(source),
        }
    }
}

/// npm would not run, or ran and refused, plus what was searched. `searched` is
/// remote-controlled text: a renderer must escape it.
// Go: loginenv.go:169 NPMUnavailableError.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("bootstrap: npm unavailable on the remote{}", list_cause(.reason))]
pub struct NpmUnavailable {
    pub searched: Vec<String>,
    pub outcome: EnvOutcome,
    pub reason: String,
}

fn list_cause(reason: &str) -> String {
    if reason.is_empty() {
        String::new()
    } else {
        format!(": {reason}")
    }
}

/// Why a route a release line publishes is closed. Carries the reason
/// `supports_target` gives, which belongs to whoever owns the release line.
// Go: releaseasset/cli.go:108 supportedCLITarget.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ReleaseUnsupported {
    #[error("remote CLI download requires a released version, got {version:?}")]
    Unreleased { version: String },
    #[error("remote CLI download does not support OS {os:?}")]
    Os { os: String },
    #[error("remote CLI download does not support architecture {arch:?}")]
    Arch { arch: String },
}

/// Every way the bootstrap layer fails. One enum rather than a sentinel set
/// because a caller across the assembly seam matches, never unwraps text.
// Go: bootstrap/errors.go, plus the wrapped transport failures.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum BootstrapError {
    /// The transport or the file layer could not answer. An unsuccessful exit is
    /// not this: the shells report those as their own outcomes.
    #[error(transparent)]
    Transport(#[from] ExecError),
    /// The machine is not one a kernel can be installed onto.
    #[error(transparent)]
    UnsupportedRemote(#[from] UnsupportedRemote),
    /// The machine has no usable reasonix and the strategy forbids installing.
    #[error("bootstrap: install disabled by serve_install")]
    InstallDisabled,
    /// The machine could not fetch its own release: no curl or wget, no route to
    /// the release host, or a digest that did not match.
    #[error("bootstrap: the remote could not fetch the release itself: {reason}")]
    RemoteFetchUnavailable { reason: String },
    #[error(transparent)]
    NpmUnavailable(#[from] NpmUnavailable),
    /// npm reported success and left the binary where the login shell does not
    /// look.
    #[error("bootstrap: npm installed outside the login PATH")]
    NpmOutsidePath,
    /// The local binary cannot run there, and no release stood in.
    #[error("bootstrap: local binary does not fit the remote platform: {reason}")]
    PlatformMismatch { reason: String },
    /// The build asking for the install has no published release to install
    /// from, so nothing about the remote is wrong.
    #[error("bootstrap: this build has no published release to install from: {reason}")]
    NoReleaseForBuild { reason: String },
    /// Every strategy was tried and none landed a kernel. The attempts keep
    /// their identities so a caller can tell which route to fix.
    #[error("bootstrap: no way to install a kernel on this machine: {}", join_attempts(.attempts))]
    NoInstallPath { attempts: Vec<BootstrapError> },
    /// One landed and will not run: a truncated upload, a wrong build, noexec.
    #[error("bootstrap: the installed binary does not run there: {reason}")]
    BinaryNotRunnable { reason: String },
    /// It runs; it never reported a port. The launch is what to look at.
    #[error("bootstrap: serve never reported a port: {reason}")]
    ServeDidNotStart { reason: String },
    /// A serve is already running for this workspace and resolves providers
    /// differently than this connect wants.
    #[error(
        "bootstrap: a serve already running for this workspace resolves providers differently; match its provider setting or stop it first (pid {pid})"
    )]
    ServeProviderMismatch { pid: i64 },
    /// A serve holds this workspace's port and pid files but cannot be driven
    /// from here, and it was not started by this connect.
    #[error(
        "bootstrap: a serve already running for this workspace cannot be attached to; stop that process first: {reason}"
    )]
    ServeNotAttachable { reason: String },
    #[error(transparent)]
    KernelTooOld(#[from] KernelTooOld),
    /// The caller asked the connection to stop while the bring-up ran.
    #[error("bootstrap: {op} was cancelled")]
    Cancelled { op: String },
    /// The caller wired no release source, so the routes that need one are
    /// closed. A shipped build always has one.
    #[error("bootstrap: this build cannot fetch a release")]
    NoFetcher,
}

fn join_attempts(attempts: &[BootstrapError]) -> String {
    attempts
        .iter()
        .map(|attempt| attempt.to_string())
        .collect::<Vec<_>>()
        .join("; ")
}

impl BootstrapError {
    /// The failure class a caller acts on, with the reasons folded away. Two of
    /// Go's sentinels arrive wrapped in another, and a frontend must still be
    /// able to say which obstacle it is.
    pub fn kind(&self) -> BootstrapKind {
        match self {
            Self::Transport(_) | Self::Cancelled { .. } => BootstrapKind::Transport,
            Self::UnsupportedRemote(_) => BootstrapKind::UnsupportedRemote,
            Self::InstallDisabled => BootstrapKind::InstallDisabled,
            Self::RemoteFetchUnavailable { .. } => BootstrapKind::RemoteFetchUnavailable,
            Self::NpmUnavailable(_) => BootstrapKind::NpmUnavailable,
            Self::NpmOutsidePath => BootstrapKind::NpmOutsidePath,
            Self::PlatformMismatch { .. } => BootstrapKind::PlatformMismatch,
            Self::NoReleaseForBuild { .. } => BootstrapKind::NoReleaseForBuild,
            Self::NoInstallPath { .. } => BootstrapKind::NoInstallPath,
            Self::BinaryNotRunnable { .. } => BootstrapKind::BinaryNotRunnable,
            Self::ServeDidNotStart { .. } => BootstrapKind::ServeDidNotStart,
            Self::ServeProviderMismatch { .. } => BootstrapKind::ServeProviderMismatch,
            Self::ServeNotAttachable { .. } => BootstrapKind::ServeNotAttachable,
            Self::KernelTooOld(_) => BootstrapKind::KernelTooOld,
            Self::NoFetcher => BootstrapKind::NoFetcher,
        }
    }

    /// Whether this refusal forbids replacing the serve that is running. A live
    /// serve that merely declines reuse is left alone; one that cannot be
    /// attached to ends the connect before anything is signalled.
    pub fn must_not_replace(&self) -> bool {
        matches!(self, Self::ServeProviderMismatch { .. })
    }
}

/// The classes a frontend projects onto a code. Named here so the wire layer
/// never re-derives one from a message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BootstrapKind {
    Transport,
    UnsupportedRemote,
    InstallDisabled,
    RemoteFetchUnavailable,
    NpmUnavailable,
    NpmOutsidePath,
    PlatformMismatch,
    NoReleaseForBuild,
    NoInstallPath,
    BinaryNotRunnable,
    ServeDidNotStart,
    ServeProviderMismatch,
    ServeNotAttachable,
    KernelTooOld,
    NoFetcher,
}

pub type BootstrapResult<T> = Result<T, BootstrapError>;
