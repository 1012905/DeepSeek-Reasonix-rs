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

/// The server's own method list, said only when the server said one: an empty
/// list is a fact about the reply, not a placeholder to read as a method.
fn list_methods(methods: &[String]) -> String {
    match methods.is_empty() {
        true => " (server offered nothing)".to_string(),
        false => format!(" (server offers {})", methods.join(",")),
    }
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
    #[error("remote: ssh agent at {endpoint} {reason}")]
    Agent {
        endpoint: String,
        reason: crate::agent::AgentFailure,
    },
    #[error("remote: unsupported keyboard-interactive challenge from {host}")]
    UnsupportedChallenge { host: String },
    #[error("remote: every authentication method was rejected by {host}{}", list_methods(.remaining))]
    AllRejected {
        host: String,
        /// The methods the server said it would still take; Go's `AllowedMethods`.
        remaining: Vec<String>,
    },
    #[error("remote: secret prompt failed: {0}")]
    Prompt(String),
}

/// Why a script did not produce a usable outcome. Go carries these as sentinel
/// vars (`execfs.go:39`) plus the `io/fs` errors its `failure` wraps; each is
/// one variant here, so a caller matches and never reads a sentence.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ExecError {
    /// The transport could not run the command at all. A non-zero exit is not
    /// this: it is an outcome, and arrives as `Failed`.
    #[error("remote: the transport could not run {op}: {message}")]
    Transport { op: String, message: String },
    /// The caller cancelled while the script was running.
    #[error("remote: {op} was cancelled")]
    Cancelled { op: String },
    /// The machine lacks a program the script execs; the name is the point.
    #[error("{op}: {tool} is not available on the machine")]
    ToolMissing { op: String, tool: String },
    /// The bytes are over the transfer limit, so nothing was read or written.
    #[error("{op}: over the {limit}-byte transfer limit")]
    TooLarge { op: String, limit: u64 },
    /// No such file, nor a link to one.
    #[error("{op}: no such file or directory")]
    NotFound { op: String },
    /// The path is a directory where a file was wanted.
    #[error("{op}: is a directory")]
    IsADirectory { op: String },
    /// The account may not read or enter the path.
    #[error("{op}: permission denied")]
    PermissionDenied { op: String },
    /// A non-zero exit that is not one of the scripts' own statuses. The
    /// tool's stderr travels for the log and is never matched.
    #[error("{op}: exit {exit}: {detail}")]
    Failed {
        op: String,
        exit: i32,
        detail: String,
    },
    /// The path is a directory the machine will not list, a permission or a
    /// transport quirk. The listing's own error travels with it, and the folder
    /// stays choosable: this says nothing of a dead link or a failed login.
    // Go: sftpfs.go:139 ErrNotListable.
    #[error("{path} exists but cannot be listed: {source}")]
    NotListable {
        path: String,
        source: Box<ExecError>,
    },
    /// The script answered, but not in the shape its caller reads.
    #[error("{op}: unreadable answer: {message}")]
    Unparsable { op: String, message: String },
}

/// Why a subsystem could not be claimed on an established session. Go carries the
/// refusal as `sftpfs.ErrSubsystemRefused` and `Client.Volume` selects the exec
/// arm on that one answer, so a refusal must never read as a dead transport.
// Go: sftpfs.go:60-63, client.go:195.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SubsystemError {
    /// The server answered the request with a failure: it does not serve this
    /// subsystem, and the session itself is unharmed.
    #[error("remote: the server refused the {name} subsystem")]
    Refused { name: String },
    /// The channel never carried the request, or the connection ended before the
    /// answer: no claim was judged either way.
    #[error("remote: the {name} subsystem channel failed: {message}")]
    Transport { name: String, message: String },
    /// This session's transport claims no subsystem at all, so the caller's
    /// question was never asked.
    #[error("remote: {name}: this session's transport claims no subsystem")]
    Unsupported { name: String },
}

/// Why one keepalive probe did not come back answered. Go folds all four into
/// `keepaliveOK() == false` (client.go:530); the supervisor needs them apart,
/// because a refusal costs one miss while a dead channel ends the link now.
/// Classification is by variant, never by the text `Transport` carries.
// Go: client.go:530 keepaliveOK.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum KeepaliveMiss {
    /// The server answered the request with a failure: it is there, and it said
    /// no. The connection is unharmed.
    #[error("remote: the server refused the keepalive request")]
    Refused,
    /// No reply arrived before the policy's per-probe limit, so nothing is known
    /// either way about the far side.
    #[error("remote: the keepalive reply did not arrive within {limit_ms} ms")]
    TimedOut { limit_ms: u64 },
    /// The request could not reach the wire, or the connection ended while it
    /// waited: the transport, not the server, answered.
    #[error("remote: the keepalive request failed: {message}")]
    Transport { message: String },
    /// This session lends no SSH handle, so the question was never asked.
    #[error("remote: this session lends no SSH handle to probe")]
    NoHandle,
}

/// Why a pooled attach did not end in a usable connection. The dial's own class
/// travels inside `Dial`, so a caller still tells an elapsed timeout from a
/// refused host key; the other three say the pool, not the machine, answered.
// Go: attach/attach.go:270 (Attach's error set) plus remote.ErrNotConnected.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PoolError {
    /// The caller stopped waiting. Go returns `ctx.Err()` from the same place.
    #[error("attach {host}: the caller stopped waiting")]
    Cancelled { host: String },
    /// The pool was closed, so nothing further is dialled through it.
    #[error("attach {host}: the connection pool is closed")]
    Closed { host: String },
    /// The dial failed. A pooled failure is never cached past its waiters, so
    /// the next attach asks again.
    #[error("attach {host}: {source}")]
    Dial {
        host: String,
        #[source]
        source: Box<DialError>,
    },
    /// The session behind the entry speaks no SSH, so no channel can be opened
    /// on it: the question the caller wanted answered was never asked.
    #[error("attach {host}: this session lends no SSH handle")]
    NoHandle { host: String },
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

/// Why a supervised connect did not hand back a usable link. `Failed` carries the
/// dial's own class rather than restating it, so the caller tells an authentication
/// refusal from a dropped socket by variant. Go answers the same three states with
/// `errors.New("remote: client closed")`, `ctx.Err()` and the dial error
/// (client.go:368, :378, :447).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum LifecycleExit {
    /// The supervisor was closed, so it dials nothing further.
    #[error("remote: client closed")]
    Closed,
    /// The caller stopped waiting; Go returns the context's own error.
    #[error("remote: the caller stopped waiting")]
    Cancelled,
    /// The dial refused. An unrecoverable refusal and a transient first failure share
    /// this arm and differ only in the source they carry.
    #[error("remote: {source}")]
    Failed { source: Box<DialError> },
}
