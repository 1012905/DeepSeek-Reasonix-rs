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
    use super::{CallStops, StopOutcome};

    #[test]
    fn a_call_the_batch_has_not_reached_yet_is_marked_by_a_stop() {
        let stops = CallStops::default();
        assert_eq!(stops.cancel("call_1"), StopOutcome::NotRunning);
        assert!(stops.is_stopped("call_1"));
    }

    #[test]
    fn a_stop_of_an_in_flight_call_reports_that_it_was_running() {
        let stops = CallStops::default();
        let running = stops.begin("call_1");
        assert_eq!(stops.cancel("call_1"), StopOutcome::StoppedRunning);
        assert!(stops.is_stopped("call_1"));
        drop(running);
    }

    #[test]
    fn a_second_stop_of_a_still_running_call_reports_it_was_running_again() {
        // Only the guard deregisters, so a repeat stop of a call that has not
        // finished answers the same way (Go: `callStops.cancel` reads the map).
        let stops = CallStops::default();
        let running = stops.begin("call_1");
        assert_eq!(stops.cancel("call_1"), StopOutcome::StoppedRunning);
        assert_eq!(stops.cancel("call_1"), StopOutcome::StoppedRunning);
        drop(running);
    }

    #[test]
    fn a_finished_call_reports_as_not_running() {
        let stops = CallStops::default();
        drop(stops.begin("call_1"));
        assert!(!stops.is_stopped("call_1"));
        assert_eq!(stops.cancel("call_1"), StopOutcome::NotRunning);
    }

    #[test]
    fn a_stop_that_landed_while_running_keeps_its_mark_after_the_call_ends() {
        let stops = CallStops::default();
        let running = stops.begin("call_1");
        stops.cancel("call_1");
        drop(running);
        assert!(stops.is_stopped("call_1"));
        assert_eq!(stops.cancel("call_1"), StopOutcome::AlreadyStopped);
    }

    #[test]
    fn a_call_dispatched_after_a_pre_dispatch_stop_still_reports_as_running() {
        // The batch's stop check and the registration are not one step, so a
        // stop can land between them: the mark survives and the call is running.
        let stops = CallStops::default();
        stops.cancel("call_1");
        let running = stops.begin("call_1");
        assert_eq!(stops.cancel("call_1"), StopOutcome::StoppedRunning);
        assert!(stops.is_stopped("call_1"));
        drop(running);
    }

    #[test]
    fn a_running_call_is_not_yet_a_stopped_one() {
        let stops = CallStops::default();
        let running = stops.begin("call_1");
        assert!(!stops.is_stopped("call_1"), "in flight is not stopped");
        drop(running);
    }

    #[test]
    fn the_bool_projection_reports_running_for_a_stopped_in_flight_call_only() {
        let stops = CallStops::default();
        let running = stops.begin("call_1");
        assert!(stops.cancel("call_1").was_running());
        drop(running);
        assert!(!stops.cancel("call_1").was_running());
    }
}
