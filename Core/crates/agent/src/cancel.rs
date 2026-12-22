//! Turn and per-call cancellation (Go: `call_stop.go` + the Run context).
//!
//! The turn token ends the whole run; the per-call stops end one running
//! call without ending the turn. Tools in this build execute synchronously,
//! so a mid-execution stop lands between calls: a cancelled turn keeps its
//! completed tool pairs, and a stopped call's slot is closed with the
//! cancelled outcome before the batch moves on. When async tools arrive,
//! the same token reaches into execution.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use tokio::sync::Notify;

/// Cooperative turn cancellation (Go: the Run context's Done channel).
#[derive(Default)]
pub struct CancelToken {
    cancelled: AtomicBool,
    notify: Notify,
}

impl CancelToken {
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    /// Cancels the turn and wakes every await point parked on
    /// [`CancelToken::wait`].
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
        self.notify.notify_waiters();
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }

    pub fn reset(&self) {
        self.cancelled.store(false, Ordering::SeqCst);
    }

    /// Resolves when the token is cancelled; immediate when it already is.
    pub async fn wait(&self) {
        while !self.is_cancelled() {
            let notified = self.notify.notified();
            if self.is_cancelled() {
                return;
            }
            notified.await;
        }
    }
}

/// The ids a user has marked stopped, consulted between calls. Go's
/// `callStops` doubles as the live-call registry; this records no liveness,
/// so an id is present only because something stopped it.
#[derive(Default)]
pub struct CallStops {
    stopped: Mutex<HashMap<String, ()>>,
}

impl CallStops {
    /// Marks one call stopped; reports whether it had not been marked yet.
    /// No liveness is recorded here, so this is not Go's `CancelToolCall`
    /// bool: a call that already ended reads `true`.
    pub fn cancel(&self, id: &str) -> bool {
        self.stopped
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(id.to_owned(), ())
            .is_none()
    }

    /// Whether the user stopped this call before it ran.
    pub fn is_stopped(&self, id: &str) -> bool {
        self.stopped
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains_key(id)
    }

    /// Clears the registration at the end of the batch (Go: the begin
    /// closure's unregister).
    pub fn finish(&self, id: &str) {
        self.stopped
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(id);
    }
}

/// The model-facing outcome of a stopped call (Go: `markCancelledFrom`).
pub const STOPPED_CALL_OUTPUT: &str = "cancelled: context cancelled before execution";

#[cfg(test)]
mod tests {
    use super::CallStops;

    #[test]
    fn a_call_the_batch_has_not_reached_yet_is_marked_by_a_stop() {
        let stops = CallStops::default();
        assert!(stops.cancel("call_1"));
        assert!(stops.is_stopped("call_1"));
    }

    #[test]
    fn a_second_stop_of_the_same_id_reads_as_not_newly_marked() {
        let stops = CallStops::default();
        assert!(stops.cancel("call_1"));
        assert!(!stops.cancel("call_1"));
        assert!(stops.is_stopped("call_1"));
    }

    #[test]
    fn an_id_that_was_never_pending_marks_like_one_the_batch_is_running() {
        let stops = CallStops::default();
        assert!(stops.cancel("call_running"));
        assert!(stops.cancel("call_never_seen"));
    }

    #[test]
    fn a_completed_call_marks_like_one_that_is_running() {
        let stops = CallStops::default();
        stops.cancel("call_1");
        stops.finish("call_1");
        assert!(!stops.is_stopped("call_1"));
        // Inverting this assertion is what a liveness registry owes the
        // cancel route; today nothing records which calls are in flight.
        assert!(stops.cancel("call_1"));
    }
}
