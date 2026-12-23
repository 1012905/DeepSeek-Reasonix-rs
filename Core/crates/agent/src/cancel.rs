//! Turn and per-call cancellation (Go: `call_stop.go` + the Run context).
//!
//! The turn token ends the whole run; the per-call stops end one running call
//! without ending the turn and report whether they reached one. Tools in this
//! build execute synchronously, so a mid-execution stop lands between calls: a
//! cancelled turn keeps its completed tool pairs, and a stopped call's slot is
//! closed with the cancelled outcome before the batch moves on. When async
//! tools arrive, the same token reaches into execution.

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

/// What one stop reached. Identity is the variant: a caller telling
/// stopped-something-running from already-stopped from never-dispatched must
/// not read a sentence to do it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StopOutcome {
    /// A call was executing under this id when the stop landed (Go:
    /// `CancelToolCall`'s `true`).
    StoppedRunning,
    /// A stop is on record for this id and nothing is executing under it.
    AlreadyStopped,
    /// Nothing dispatched under this id; the stop is marked so the batch
    /// skips the call when it reaches it.
    NotRunning,
}

impl StopOutcome {
    /// Whether this stop ended a running call — the answer Go's bool carries.
    pub fn was_running(self) -> bool {
        matches!(self, StopOutcome::StoppedRunning)
    }
}

/// Where one call id stands between dispatch and a stop.
enum CallState {
    /// The dispatch path is executing it.
    Running,
    /// A stop is on record; nothing is executing.
    Stopped,
    /// A stop landed while the dispatch path was executing it.
    StoppedWhileRunning,
}

/// The calls a user has stopped, and the calls the dispatch path is running,
/// so a stop can answer whether it reached a running call. Go's `callStops`
/// holds only the live half; this keeps both because a tool here is synchronous
/// and has to be stopped before it starts, not during.
#[derive(Clone, Default)]
pub struct CallStops {
    calls: Arc<Mutex<HashMap<String, CallState>>>,
}

impl CallStops {
    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<String, CallState>> {
        self.calls.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Registers one call as executing for exactly as long as the returned
    /// guard lives (Go: `callStops.begin` plus the closure it returns). Bind it
    /// to a name: an unbound guard deregisters at the statement's end.
    #[must_use = "the guard is what deregisters the call"]
    pub fn begin(&self, id: &str) -> CallGuard {
        let mut calls = self.lock();
        let state = if matches!(calls.get(id), Some(CallState::Stopped)) {
            // A stop raced the batch's own stop check: keep the mark and record
            // this call as both running and stopped.
            CallState::StoppedWhileRunning
        } else {
            CallState::Running
        };
        calls.insert(id.to_owned(), state);
        CallGuard {
            stops: self.clone(),
            id: id.to_owned(),
        }
    }

    /// Stops one call. The batch honours the mark between calls, and the
    /// outcome says whether a call was executing when the stop landed.
    pub fn cancel(&self, id: &str) -> StopOutcome {
        let mut calls = self.lock();
        match calls.get(id) {
            // A repeat stop of a call that has not finished reads the same:
            // only the guard removes the entry, as in Go's live map.
            Some(CallState::StoppedWhileRunning) => StopOutcome::StoppedRunning,
            Some(CallState::Running) => {
                calls.insert(id.to_owned(), CallState::StoppedWhileRunning);
                StopOutcome::StoppedRunning
            }
            Some(CallState::Stopped) => StopOutcome::AlreadyStopped,
            None => {
                calls.insert(id.to_owned(), CallState::Stopped);
                StopOutcome::NotRunning
            }
        }
    }

    /// Whether the user stopped this call before the batch ran it, or while it
    /// was running.
    pub fn is_stopped(&self, id: &str) -> bool {
        matches!(
            self.lock().get(id),
            Some(CallState::Stopped | CallState::StoppedWhileRunning)
        )
    }

    /// Takes one call out of the in-flight set; its stop mark, if any, stays so
    /// the batch keeps honouring it.
    fn ended(&self, id: &str) {
        let mut calls = self.lock();
        match calls.get(id) {
            Some(CallState::StoppedWhileRunning) => {
                calls.insert(id.to_owned(), CallState::Stopped);
            }
            Some(CallState::Running) => {
                calls.remove(id);
            }
            _ => {}
        }
    }
}

/// One call's registration in [`CallStops`]; dropping it deregisters, so no
/// dispatch path can leave an id behind as in flight.
pub struct CallGuard {
    stops: CallStops,
    id: String,
}

impl Drop for CallGuard {
    fn drop(&mut self) {
        self.stops.ended(&self.id);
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
