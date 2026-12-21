//! Typed error identities for the SSH transport (remote.go's sentinel set).
//!
//! Every distinguishable failure carries its own variant: a caller classifies
//! by match, never by matching a message. The wire-facing codes slice 3 mounts
//! project from these variants; they are never re-derived from text.

/// Why an ad-hoc `[user@]host[:port]` target is not a machine address.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum TargetError {
    #[error("empty ssh target")]
    Empty,
    #[error("invalid ssh target {0:?}")]
    Invalid(String),
    #[error("invalid ssh target {0:?}: unclosed '['")]
    UnclosedBracket(String),
    #[error("invalid ssh target {0:?}: empty host")]
    EmptyHost(String),
    #[error("invalid ssh port {0:?}")]
    Port(String),
}

/// Why the installed OpenSSH client could not answer one `ssh -G`.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ResolverError {
    #[error("the OpenSSH client is not installed")]
    Unavailable,
    #[error("resolve OpenSSH config for {alias:?}: {message}")]
    Failed { alias: String, message: String },
}

/// Why a dial target could not be resolved from the book and ssh_config.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ResolveError {
    #[error("remote host {name:?} is not reached over ssh (kind {kind:?})")]
    NotSshHost { name: String, kind: String },
    #[error("remote host {name:?}: empty hostname after resolution")]
    EmptyAfterResolution { name: String },
    #[error(transparent)]
    Target(#[from] TargetError),
    #[error(transparent)]
    SshConfig(#[from] ResolverError),
    #[error("proxy jump {index} ({label}): {source}")]
    Jump {
        index: usize,
        label: String,
        source: Box<ResolveError>,
    },
}
