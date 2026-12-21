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

/// One OpenSSH known_hosts record that conflicts with a presented key. Kept
/// structured so a desktop client can hide machine-local paths from the primary
/// message and still show the exact record in a security-details view.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KnownHostLocation {
    pub filename: String,
    pub line: usize,
}

impl std::fmt::Display for KnownHostLocation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}:{}", self.filename, self.line)
    }
}

/// A presented key contradicts a record already on file: hard fail, never
/// promptable. Classification is by variant, never by matching the message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostKeyMismatch {
    pub host: String,
    pub presented_fingerprint: String,
    pub locations: Vec<KnownHostLocation>,
}

impl std::fmt::Display for HostKeyMismatch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "remote: host key mismatch for {}: presented {}; known_hosts records a different key",
            self.host, self.presented_fingerprint
        )?;
        for location in &self.locations {
            write!(f, " ({location})")?;
        }
        Ok(())
    }
}

impl std::error::Error for HostKeyMismatch {}

/// An unknown key nobody could accept, or one the user declined.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostKeyRejected {
    pub host: String,
    pub detail: Option<String>,
}

impl std::fmt::Display for HostKeyRejected {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "remote: host key rejected for {}", self.host)?;
        if let Some(detail) = &self.detail {
            write!(f, ": {detail}")?;
        }
        Ok(())
    }
}

impl std::error::Error for HostKeyRejected {}

/// Why a host key was not accepted. The mismatch, rejected and revoked variants
/// are the identities a caller tells apart; load, append and prompt are the
/// operational families behind them.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum HostKeyError {
    #[error(transparent)]
    Mismatch(#[from] HostKeyMismatch),
    #[error(transparent)]
    Rejected(#[from] HostKeyRejected),
    #[error("remote: host key for {host} is revoked{}", list_locations(.locations))]
    Revoked {
        host: String,
        locations: Vec<KnownHostLocation>,
    },
    #[error("remote: host key prompt failed for {host}: {message}")]
    Prompt { host: String, message: String },
    #[error("load known_hosts: {message}")]
    Load { message: String },
    #[error("known_hosts append failed: {message}")]
    Append { message: String },
}

fn list_locations(locations: &[KnownHostLocation]) -> String {
    locations
        .iter()
        .map(|location| format!(" ({location})"))
        .collect()
}

/// Why one authentication step could not produce its credential or was
/// refused. A caller tells these apart by variant, never by message.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum AuthError {
    #[error("remote: {kind} required but no prompt available for {host}")]
    NoPrompt {
        host: String,
        kind: crate::auth::SecretKind,
    },
    #[error("load key {path}: {message}")]
    KeyLoad { path: String, message: String },
    #[error("decrypt key {path}: {message}")]
    KeyDecrypt { path: String, message: String },
    #[error("remote: unsupported keyboard-interactive challenge from {host}")]
    UnsupportedChallenge { host: String },
    #[error(
        "remote: every authentication method was rejected by {host} (server offers {remaining})"
    )]
    AllRejected { host: String, remaining: String },
    #[error("remote: secret prompt failed: {0}")]
    Prompt(String),
}

/// Why a dial did not end in an authenticated session. Jump failures carry
/// their hop index and label; host-key refusals keep their own identity.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum DialError {
    #[error("dial {host}: {message}")]
    Connect { host: String, message: String },
    #[error("handshake {host}: {message}")]
    Handshake { host: String, message: String },
    #[error("handshake {host}: the dial timeout elapsed")]
    Timeout { host: String },
    #[error("authenticate {host}: {source}")]
    Auth { host: String, source: AuthError },
    #[error(transparent)]
    HostKey(#[from] HostKeyError),
    #[error("proxy jump {index} ({label}): {source}")]
    Jump {
        index: usize,
        label: String,
        source: Box<DialError>,
    },
}
