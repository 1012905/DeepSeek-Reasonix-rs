//! In-flight cancellation: what the host says when it walks away from a request
//! it already sent (§28; Go `cancellation.go`).
//!
//! A request the host abandons keeps running unless the server is told: a long
//! query holds its transaction, and whatever that locked, until it finishes. So
//! an abandoned turn can wedge the next one against its own leftovers, and the
//! only cure is a notification the server is obliged to accept.
//!
//! The notification is fire-and-forget by protocol, not by convenience: the
//! receiver ignores an id it has already finished or never knew, so no caller
//! may wait on the write or act on its failure. `initialize` is the one request
//! that must never be cancelled, and the rule belongs here rather than beside
//! each transport's write.

use std::time::Duration;

use serde_json::{Value, json};

/// The one request a client MUST NOT cancel.
pub const INITIALIZE_METHOD: &str = "initialize";
/// The notification that tells a server to drop a request.
pub const CANCELLED_METHOD: &str = "notifications/cancelled";
/// What one cancel notification may cost a transport, at most.
pub const CANCEL_NOTIFY_LIMIT: Duration = Duration::from_secs(5);

/// Why the call ended, in the two classes the server's log can act on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CancelCause {
    /// The budget ran out: Go's `context.DeadlineExceeded`.
    Deadline,
    /// The host abandoned a call that was still answerable.
    Cancelled,
}

/// The reason string. Go's own wording ("context canceled") says nothing to a
/// person reading a Python server's log, so the host writes what happened.
pub fn cancel_reason(cause: CancelCause) -> &'static str {
    match cause {
        CancelCause::Deadline => "client deadline exceeded",
        CancelCause::Cancelled => "client cancelled the call",
    }
}

/// Whether this method may be cancelled on the wire.
pub fn cancel_notifiable(method: &str) -> bool {
    method != INITIALIZE_METHOD
}

/// The params, spelled the way the protocol names them.
pub fn cancel_params(id: i64, cause: CancelCause) -> Value {
    json!({"requestId": id, "reason": cancel_reason(cause)})
}

/// The notification a transport should send for an abandoned call, or nothing
/// when the method is the one a client must never cancel.
pub fn cancel_request(method: &str, id: i64, cause: CancelCause) -> Option<Value> {
    cancel_notifiable(method).then(|| cancel_params(id, cause))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_two_reasons_are_the_words_an_operator_reads() {
        assert_eq!(
            cancel_reason(CancelCause::Deadline),
            "client deadline exceeded"
        );
        assert_eq!(
            cancel_reason(CancelCause::Cancelled),
            "client cancelled the call"
        );
    }

    #[test]
    fn initialize_is_the_one_request_never_cancelled() {
        assert!(!cancel_notifiable(INITIALIZE_METHOD));
        assert!(cancel_notifiable("tools/call"));
        assert!(cancel_notifiable("ping"));
        assert_eq!(
            cancel_request(INITIALIZE_METHOD, 7, CancelCause::Deadline),
            None,
            "a cancelled handshake leaves both sides unsure what was agreed"
        );
        assert!(cancel_request("tools/call", 7, CancelCause::Deadline).is_some());
    }

    #[test]
    fn the_notification_names_the_request_and_the_budget_it_ran_out_of() {
        assert_eq!(
            cancel_request("tools/call", 7, CancelCause::Deadline),
            Some(json!({"requestId": 7, "reason": "client deadline exceeded"}))
        );
        assert_eq!(
            cancel_request("resources/read", 0, CancelCause::Cancelled),
            Some(json!({
                "requestId": 0,
                "reason": "client cancelled the call"
            }))
        );
        assert_eq!(CANCELLED_METHOD, "notifications/cancelled");
    }

    #[test]
    fn a_wedged_transport_cannot_hold_a_cancel_forever() {
        assert_eq!(CANCEL_NOTIFY_LIMIT, Duration::from_secs(5));
    }
}
