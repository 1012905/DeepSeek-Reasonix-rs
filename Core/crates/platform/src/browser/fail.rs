//! The engine-side identity of a browser input/output failure.
//!
//! These are the reasons the transport and the CDP multiplexer can hand back, and
//! the two the navigation guard refuses an address with: the mapping onto the wire
//! `browser.*` codes belongs to the tool seam (`reasonix-tools::builtin::browser`),
//! not here. A variant is what a caller branches on; the text beside it is presentation.

use thiserror::Error;

/// Why one browser exchange did not complete.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum BrowserError {
    /// The endpoint was never reached: refused, unroutable, or unparsable.
    #[error("browser endpoint unreachable: {detail}")]
    Unreachable { detail: String },
    /// The socket connected and the upgrade was answered with a refusal.
    #[error("browser handshake rejected: {detail}")]
    HandshakeRejected { detail: String },
    /// Bytes arrived that are not a well-formed message of the protocol.
    #[error("browser protocol error: {detail}")]
    Framing { detail: String },
    /// One message passed the cap the transport was built with.
    #[error("browser message exceeds the {limit} byte cap")]
    FrameTooLarge { limit: usize },
    /// The connection to the browser ended, as opposed to one command failing.
    #[error("browser transport closed")]
    Closed,
    /// A message could not be handed to the transport.
    #[error("browser write failed: {detail}")]
    WriteFailed { detail: String },
    /// An event had no subscriber left to receive it.
    #[error("browser event subscriber gone")]
    SubscriberGone,
    /// A command was sent and no answer came before the caller's deadline.
    #[error("browser command timed out")]
    Timeout,
    /// The browser refused this one command; `code` is CDP's own number.
    #[error("browser refused a command: cdp {code}: {message}")]
    Protocol { code: i64, message: String },
    /// No browser was found to drive, or the configured one is not an executable.
    #[error("browser engine missing: {detail}")]
    EngineMissing { detail: String },
    /// A browser never reached a working connection. `cause` is the leg that gave up
    /// and the only part a caller branches on; `detail` carries what the child said.
    #[error("browser engine failed to start [{cause}]: {detail}")]
    EngineFailed { cause: LaunchCause, detail: String },
    /// An endpoint dialer found no host browser attached, which is a reason to launch
    /// one rather than a failure.
    #[error("no host browser is attached")]
    NoHost,
    /// The navigation guard refused the address. `detail` says which arm; the code is
    /// the identity a caller branches on.
    #[error("browser refused the URL: {detail}")]
    UrlRefused { detail: String },
    /// The address names a file on another machine, refused on its spelling alone.
    #[error("browser refused a network path: {detail}")]
    NetworkPath { detail: String },
}

/// Which leg of a browser start gave up, as the layer that ran it says so.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LaunchCause {
    /// The profile directory could not be made.
    Profile,
    /// The child process never began running.
    Spawn,
    /// The child ran and stopped before it answered.
    Exited,
    /// Another browser holds the profile directory.
    ProfileBusy,
    /// The child stayed up and still never accepted a debugging connection.
    NoConnection,
    /// The host's browser refused the pipe or one of the start commands.
    HostRefused,
}

impl std::fmt::Display for LaunchCause {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let named = match self {
            Self::Profile => "the profile directory was unusable",
            Self::Spawn => "the process did not start",
            Self::Exited => "the process exited",
            Self::ProfileBusy => "the profile is busy",
            Self::NoConnection => "no debugging connection",
            Self::HostRefused => "the host browser refused",
        };
        f.write_str(named)
    }
}
