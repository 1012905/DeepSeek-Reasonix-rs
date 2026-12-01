//! Agent → client request seam (clientio.go:14-24).
//!
//! The ACP frontend drives the editor through requests the client answers:
//! `terminal/*`, `fs/*`, and `session/request_permission`. The seam is
//! deliberately narrow — one method, one params value, one reply — so the
//! decision tables stay testable without a transport.

use std::time::Duration;

use serde_json::Value;

/// Why an outbound client request failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClientErrorKind {
    /// The request never reached the client, or the reply was unusable.
    Transport,
    /// The caller's context ended before the reply arrived.
    Cancelled,
    /// The caller's deadline expired before the reply arrived.
    Timeout,
}

/// A failed outbound client request. The kind carries the identity a caller
/// must tell apart; the message is for display only.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClientError {
    pub kind: ClientErrorKind,
    pub message: String,
}

impl ClientError {
    pub fn transport(message: impl Into<String>) -> Self {
        Self {
            kind: ClientErrorKind::Transport,
            message: message.into(),
        }
    }

    pub fn cancelled() -> Self {
        Self {
            kind: ClientErrorKind::Cancelled,
            message: "client request cancelled".to_owned(),
        }
    }

    pub fn timeout(message: impl Into<String>) -> Self {
        Self {
            kind: ClientErrorKind::Timeout,
            message: message.into(),
        }
    }
}

/// Issues agent → client requests. The runtime implements this over the
/// connection; tests inject a double that records calls and replays replies.
pub trait ClientRequester {
    /// Sends one request and returns the client's reply.
    ///
    /// `timeout` is the caller's deadline for this request: `None` means no
    /// deadline. A seam that cannot enforce a deadline reports
    /// [`ClientErrorKind::Timeout`] rather than blocking past it.
    fn request(
        &self,
        method: &str,
        params: Value,
        timeout: Option<Duration>,
    ) -> Result<Value, ClientError>;
}

/// Pushes agent → client notifications (`session/update` and the vendor
/// status notifications).
pub trait ClientNotifier {
    /// Sends one notification; no reply is expected.
    fn notify(&self, method: &str, params: Value);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn error_kinds_carry_the_identity_a_caller_must_tell_apart() {
        assert_eq!(
            ClientError::transport("boom").kind,
            ClientErrorKind::Transport
        );
        assert_eq!(ClientError::cancelled().kind, ClientErrorKind::Cancelled);
        assert_eq!(ClientError::timeout("late").kind, ClientErrorKind::Timeout);
    }
}
