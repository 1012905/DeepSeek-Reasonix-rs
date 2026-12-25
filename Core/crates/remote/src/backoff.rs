//! Reconnect pacing: the exponential ceiling, the full-jitter draw beneath it,
//! and a wait the caller can cut short. Maps to Go's `BackoffPolicy.delay`
//! (remote.go:187) and `Client.sleepBackoff` (client.go:545).
//!
//! The draw is a seam rather than a call into an RNG: the ceiling is the part
//! with a table, and the shape of the distribution is what a caller must not
//! regress, so both are asserted against an injected source instead of against
//! one wall-clock sample.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::bootstrap::Clock;
use crate::exec::Cancel;

/// Go's `BackoffPolicy.initial` when the field is unset (remote.go:164).
pub const DEFAULT_INITIAL: Duration = Duration::from_secs(1);
/// Go's `BackoffPolicy.factor` when the field is unset or not above 1 (:171).
pub const DEFAULT_FACTOR: f64 = 2.0;
/// Go's `BackoffPolicy.max` when the field is unset (:178).
pub const DEFAULT_MAX: Duration = Duration::from_secs(60);

/// Full-jitter exponential backoff. A zero field asks for its default, which is
/// why `BackoffPolicy::default()` is the reference's zero-valued
/// `BackoffPolicy{}` rather than an unconfigured one.
#[derive(Debug, Clone, Copy)]
pub struct BackoffPolicy {
    pub initial: Duration,
    /// Growth per attempt; a value at or below 1 falls back to the default so a
    /// policy cannot stop growing.
    pub factor: f64,
    pub max: Duration,
}

impl Default for BackoffPolicy {
    fn default() -> Self {
        Self {
            initial: Duration::ZERO,
            factor: 0.0,
            max: Duration::ZERO,
        }
    }
}

impl BackoffPolicy {
    fn initial(&self) -> Duration {
        if self.initial.is_zero() {
            DEFAULT_INITIAL
        } else {
            self.initial
        }
    }

    fn factor(&self) -> f64 {
        // Go's `<= 1` guard lets a NaN factor through, which would make the
        // ceiling NaN and the drawn wait zero: a retry storm.
        if self.factor > 1.0 {
            self.factor
        } else {
            DEFAULT_FACTOR
        }
    }

    fn max(&self) -> Duration {
        if self.max.is_zero() {
            DEFAULT_MAX
        } else {
            self.max
        }
    }

    /// The jitter ceiling for a 0-based attempt: `initial * factor^n`, capped at
    /// `max` as soon as it is reached. Go grows the value in `float64` and
    /// truncates it to whole nanoseconds, which this reproduces case for case.
    // Go: remote.go:187 delay.
    pub fn delay(&self, attempt: usize) -> Duration {
        let cap = self.max();
        let ceiling = cap.as_nanos() as f64;
        let factor = self.factor();
        let mut grown = self.initial().as_nanos() as f64;
        for _ in 0..attempt {
            grown *= factor;
            if grown >= ceiling {
                return cap;
            }
        }
        if grown >= ceiling {
            cap
        } else {
            Duration::from_nanos(grown as u64)
        }
    }
}

/// Draws one wait from beneath a ceiling, in nanoseconds, the ceiling itself
/// included. Go reaches this as `c.rng.Int64N(int64(ceil) + 1)` (client.go:549).
pub trait Jitter: Send + Sync {
    fn draw(&self, ceiling: u64) -> u64;
}

/// The production draw: a uniform value over `[0, ceiling]` from the system
/// CSPRNG, the source this crate already uses for an unguessable temp name.
pub struct SystemJitter;

impl Jitter for SystemJitter {
    fn draw(&self, ceiling: u64) -> u64 {
        let mut bytes = [0u8; 8];
        let value = match getrandom::fill(&mut bytes) {
            Ok(()) => u64::from_le_bytes(bytes),
            // A CSPRNG that will not answer must not become a zero wait, so the
            // fallback stays a spread value rather than a fixed one.
            Err(_) => SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|since| since.subsec_nanos() as u64 ^ since.as_secs())
                .unwrap_or_default(),
        };
        if ceiling == u64::MAX {
            return value;
        }
        value % (ceiling + 1)
    }
}

/// Waits a full-jitter backoff for a 1-based attempt, which is how Go's
/// supervisor counts (client.go:454-455, :481-482). `false` says the caller's
/// cancellation arrived first; `true` says the wait ran out.
pub async fn sleep_backoff(
    policy: &BackoffPolicy,
    jitter: &dyn Jitter,
    clock: &dyn Clock,
    attempt: u64,
    cancel: &Cancel,
) -> bool {
    let ceiling = policy.delay(usize::try_from(attempt.saturating_sub(1)).unwrap_or(usize::MAX));
    let drawn = jitter.draw(u64::try_from(ceiling.as_nanos()).unwrap_or(u64::MAX));
    let waiting = clock.sleep(Duration::from_nanos(drawn));
    tokio::select! {
        biased;
        () = cancel.wait() => false,
        () = waiting => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bootstrap::SleepFuture;
    use std::collections::VecDeque;
    use std::sync::{Arc, Mutex};
    use tokio::sync::watch;

    const SECOND: Duration = Duration::from_secs(1);

    /// The oracle's table (`backoff_test.go:7`), kept case for case.
    #[test]
    fn the_delay_ceiling_grows_and_caps() {
        let policy = BackoffPolicy {
            initial: SECOND,
            factor: 2.0,
            max: Duration::from_secs(60),
        };
        for (attempt, seconds) in [1u64, 2, 4, 8, 16, 32, 60, 60].iter().enumerate() {
            assert_eq!(
                policy.delay(attempt),
                Duration::from_secs(*seconds),
                "delay({attempt})"
            );
        }
    }

    /// `backoff_test.go:26` pins the zero-valued policy's answers; the arms
    /// below are the other unset shapes folded into the same defaults.
    #[test]
    fn an_unset_policy_answers_the_reference_defaults() {
        let policy = BackoffPolicy::default();
        assert_eq!(policy.delay(0), SECOND);
        assert_eq!(policy.delay(100), Duration::from_secs(60));

        let stalled = BackoffPolicy {
            factor: 1.0,
            ..BackoffPolicy::default()
        };
        assert_eq!(stalled.delay(1), Duration::from_secs(2), "no growth");
        let nan = BackoffPolicy {
            factor: f64::NAN,
            ..BackoffPolicy::default()
        };
        assert_eq!(nan.delay(3), Duration::from_secs(8), "a NaN grows nothing");

        let tight = BackoffPolicy {
            initial: Duration::from_millis(250),
            factor: 3.0,
            max: Duration::from_millis(2000),
        };
        assert_eq!(
            [
                tight.delay(0),
                tight.delay(1),
                tight.delay(2),
                tight.delay(3),
                tight.delay(9),
            ],
            [
                Duration::from_millis(250),
                Duration::from_millis(750),
                Duration::from_millis(2000),
                Duration::from_millis(2000),
                Duration::from_millis(2000),
            ],
            "the cap holds once crossed"
        );
    }

    /// A starting value already at the cap is cut by the trailing check, not
    /// only by the one inside the growth loop.
    #[test]
    fn a_starting_value_at_the_cap_is_cut_without_growing() {
        let policy = BackoffPolicy {
            initial: Duration::from_secs(90),
            max: Duration::from_secs(60),
            ..BackoffPolicy::default()
        };
        assert_eq!(policy.delay(0), Duration::from_secs(60));
        assert_eq!(policy.delay(4), Duration::from_secs(60));
    }

    /// Go truncates the float rather than rounding it, and a drawn wait is what
    /// a caller actually sleeps, so the sub-nanosecond remainder must be dropped.
    #[test]
    fn a_fractional_ceiling_truncates() {
        let policy = BackoffPolicy {
            initial: Duration::from_nanos(1000),
            factor: 1.5,
            max: Duration::from_secs(10),
        };
        assert_eq!(policy.delay(1), Duration::from_nanos(1500));
        assert_eq!(policy.delay(2), Duration::from_nanos(2250));
        assert_eq!(policy.delay(3), Duration::from_nanos(3375));
    }

    /// Answers with scripted draws and records each ceiling it was handed, so
    /// the ceiling is proven to cross the seam in nanoseconds.
    struct Scripted {
        draws: Mutex<VecDeque<u64>>,
        ceilings: Mutex<Vec<u64>>,
    }

    impl Scripted {
        fn answering(values: &[u64]) -> Self {
            Self {
                draws: Mutex::new(values.iter().copied().collect()),
                ceilings: Mutex::new(Vec::new()),
            }
        }

        /// Records the ceiling and draws it, so an exhausted script still answers.
        fn asked(&self) -> Vec<u64> {
            self.ceilings.lock().expect("ceilings").clone()
        }
    }

    impl Jitter for Scripted {
        fn draw(&self, ceiling: u64) -> u64 {
            self.ceilings.lock().expect("ceilings").push(ceiling);
            self.draws
                .lock()
                .expect("draws")
                .pop_front()
                .unwrap_or(ceiling)
        }
    }

    /// A clock that records what it was asked to sleep, says when it has been
    /// asked, and holds the wait until the test releases it.
    struct Gate {
        slept: Arc<Mutex<Vec<Duration>>>,
        armed: Arc<watch::Sender<usize>>,
        released: Arc<watch::Sender<bool>>,
    }

    impl Gate {
        fn new() -> Self {
            let (armed, _) = watch::channel(0usize);
            let (released, _) = watch::channel(false);
            Self {
                slept: Arc::new(Mutex::new(Vec::new())),
                armed: Arc::new(armed),
                released: Arc::new(released),
            }
        }

        /// The waits recorded once `count` of them have been armed.
        async fn armed(&self, count: usize) -> Vec<Duration> {
            let mut waiting = self.armed.subscribe();
            tokio::time::timeout(Duration::from_secs(5), waiting.wait_for(|n| *n >= count))
                .await
                .expect("the clock was never asked to sleep")
                .expect("the arm counter stays published");
            self.slept.lock().expect("slept").clone()
        }

        fn release(&self) {
            let _ = self.released.send(true);
        }
    }

    impl Clock for Gate {
        fn unix_millis(&self) -> i64 {
            0
        }

        fn sleep<'a>(&'a self, for_how_long: Duration) -> SleepFuture<'a> {
            let mut slept = self.slept.lock().expect("slept");
            slept.push(for_how_long);
            let count = slept.len();
            drop(slept);
            self.armed.send_replace(count);
            let mut released = self.released.subscribe();
            Box::pin(async move {
                if *released.borrow_and_update() {
                    return;
                }
                let _ = released.changed().await;
            })
        }
    }

    /// The attempt indexing is the supervisor's: attempt 1 waits beneath
    /// `delay(0)`, attempt 2 beneath `delay(1)`, and so on to the cap.
    #[tokio::test]
    async fn each_attempt_waits_beneath_its_own_ceiling() {
        let policy = BackoffPolicy {
            initial: SECOND,
            factor: 2.0,
            max: Duration::from_secs(8),
        };
        let cancel = Cancel::new();
        for attempt in 1..=5u64 {
            let clock = Gate::new();
            let jitter = Scripted::answering(&[]);
            let ceiling = policy.delay(usize::try_from(attempt - 1).expect("a 1-based attempt"));
            let mut waiting = Box::pin(sleep_backoff(&policy, &jitter, &clock, attempt, &cancel));
            let slept = tokio::select! {
                biased;
                asked = clock.armed(1) => asked,
                _ = &mut waiting => panic!("attempt {attempt} ended before it could be observed"),
            };
            assert_eq!(slept, vec![ceiling], "attempt {attempt} sleeps its ceiling");
            assert_eq!(
                jitter.asked(),
                vec![ceiling.as_nanos() as u64],
                "the ceiling crosses the seam in nanoseconds"
            );
            clock.release();
            assert!(waiting.await, "the wait ran out, so the retry proceeds");
        }
    }

    /// Full jitter means the whole interval: the drawn value, not the ceiling,
    /// is what gets slept, and a draw of zero asks for no wait at all.
    #[tokio::test]
    async fn the_draw_decides_the_wait_rather_than_the_ceiling() {
        let policy = BackoffPolicy {
            initial: SECOND,
            max: Duration::from_secs(4),
            ..BackoffPolicy::default()
        };
        let ceiling = policy.delay(2).as_nanos() as u64;
        let cancel = Cancel::new();
        for drawn in [0u64, 1, ceiling / 2, ceiling] {
            let clock = Gate::new();
            let jitter = Scripted::answering(&[drawn]);
            let mut waiting = Box::pin(sleep_backoff(&policy, &jitter, &clock, 3, &cancel));
            let slept = tokio::select! {
                biased;
                asked = clock.armed(1) => asked,
                _ = &mut waiting => panic!("the wait ended before it was observed"),
            };
            assert_eq!(slept, vec![Duration::from_nanos(drawn)], "draw {drawn}");
            clock.release();
            assert!(waiting.await);
        }
    }

    #[tokio::test]
    async fn a_cancelled_wait_returns_before_the_clock_runs_out() {
        let policy = BackoffPolicy {
            initial: SECOND,
            ..BackoffPolicy::default()
        };
        let clock = Gate::new();
        let jitter = Scripted::answering(&[SECOND.as_nanos() as u64]);
        let cancel = Cancel::new();
        cancel.cancel();
        assert!(
            !sleep_backoff(&policy, &jitter, &clock, 1, &cancel).await,
            "a caller that stopped waiting is not a completed backoff"
        );
    }

    /// A cancellation landing while the wait is in flight, which is Go's
    /// `TestBackoffSleepHonorsContextCancel` (reconnect_test.go).
    #[tokio::test]
    async fn a_cancellation_cutting_an_armed_wait_is_not_a_completed_backoff() {
        let policy = BackoffPolicy {
            initial: SECOND,
            ..BackoffPolicy::default()
        };
        let clock = Gate::new();
        let jitter = Scripted::answering(&[SECOND.as_nanos() as u64]);
        let cancel = Cancel::new();
        let mut waiting = Box::pin(sleep_backoff(&policy, &jitter, &clock, 1, &cancel));
        let armed = tokio::select! {
            biased;
            asked = clock.armed(1) => asked,
            _ = &mut waiting => panic!("the wait ran out before it could be cut"),
        };
        assert_eq!(armed, vec![SECOND]);
        cancel.cancel();
        assert!(!waiting.await, "the caller was cut short, not paced");
    }

    /// The production draw is the one a real reconnect uses, so its bounds and
    /// its spread are pinned rather than one sample of them.
    #[test]
    fn the_system_draw_spans_the_ceiling() {
        let ceiling = Duration::from_millis(400).as_nanos() as u64;
        let jitter = SystemJitter;
        let mut below_quarter = 0usize;
        let mut above_three_quarters = 0usize;
        for _ in 0..2000 {
            let drawn = jitter.draw(ceiling);
            assert!(drawn <= ceiling, "drew {drawn} past the ceiling");
            if drawn < ceiling / 4 {
                below_quarter += 1;
            }
            if drawn > ceiling * 3 / 4 {
                above_three_quarters += 1;
            }
        }
        assert!(
            below_quarter > 100,
            "the low quarter was hit {below_quarter} times in 2000, so the draw is not clumped high"
        );
        assert!(
            above_three_quarters > 100,
            "the high quarter was hit {above_three_quarters} times in 2000, so the draw is not clumped low"
        );
        assert_eq!(
            jitter.draw(0),
            0,
            "a zero ceiling has one legal answer, which is Go's Int64N(1)"
        );
    }
}
