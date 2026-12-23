//! The waiting half of this crate's recorder sinks.
//!
//! Every harness here reads state a turn writes on another task. A poll loop
//! spends the same worker threads the turn needs, so on an oversubscribed
//! runner it both delays the condition it waits for and reads as a timeout.
//! `Wake` is fired at each recorder's existing emission point instead, so the
//! recorded state decides a verdict and the wall clock bounds only a hang.
//!
//! Each test binary compiles this module separately and uses a different slice
//! of it, so unused helpers are allowed per target.

#![allow(dead_code)]

use std::time::Duration;

use tokio::sync::Notify;

/// Bound on a wait for a condition the kernel produces on its own. It is a
/// livelock guard, never the verdict: an unwaited condition can hang a test,
/// and one hung test costs the whole CI job, hiding every later crate's result.
/// Measured on a 12-core runner oversubscribed 4x, the waits it bounds land in
/// low single-digit seconds, so it trips only where nothing will ever arrive.
pub const HANG_GUARD: Duration = Duration::from_secs(30);

/// The approval posture's expiry for a test that resolves its own prompt, by
/// answering or cancelling it. Zero would wait forever, which is the terminal's
/// posture but leaves a parked worker thread behind a failed test; a short one
/// races the resolution when the runner is loaded, so this is a walked-away
/// guard, never the deadline the test is about. Tests that study expiry name
/// their own short value.
pub const PROMPT_DEADLINE: Duration = Duration::from_secs(120);

/// A recorder's wake-up half. `Default`, so it drops into a derived recorder
/// without a constructor change.
#[derive(Default)]
pub struct Wake(Notify);

impl Wake {
    /// Signals one recorded emission. Callers are the recorder's own `Sink`
    /// bodies, after the push: no second recording path exists.
    pub fn emitted(&self) {
        self.0.notify_waiters();
    }

    /// Returns the first value `probe` finds, blocked on `emitted` rather than
    /// on a sleep, or `None` once `guard` elapses with it still unfound. The
    /// waiter registers before probing, so an emission that lands between the
    /// two still wakes it.
    pub async fn wait_for<T>(
        &self,
        guard: Duration,
        mut probe: impl FnMut() -> Option<T>,
    ) -> Option<T> {
        tokio::time::timeout(guard, async move {
            loop {
                let mut notified = std::pin::pin!(self.0.notified());
                notified.as_mut().enable();
                if let Some(found) = probe() {
                    return found;
                }
                notified.await;
            }
        })
        .await
        .ok()
    }
}
