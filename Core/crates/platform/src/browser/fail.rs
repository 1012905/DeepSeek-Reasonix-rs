//! The engine-side identity of a browser input/output failure.
//!
//! These are the reasons the transport and the CDP multiplexer can hand back,
//! before any refusal code exists: the mapping onto `browser.*` codes belongs to
//! the tool seam (`reasonix-tools::builtin::browser`), not here. A variant is
//! what a caller branches on; the text beside it is presentation.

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
}
