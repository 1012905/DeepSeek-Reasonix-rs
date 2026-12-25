//! Liveness: `keepalive@openssh.com` with `want_reply = true` on an interval,
//! and the miss budget that turns unanswered probes into a dead link. Maps to
//! Go's `KeepalivePolicy` (remote.go:126) and `Client.watch` with `keepaliveOK`
//! (client.go:498, client.go:530).
//!
//! Go's watch ended for two reasons and this keeps them apart: the caller
//! stopped, or the link went away. A probe's answer is a typed variant from
//! `error::KeepaliveMiss`, so a refusal is never read out of a message, and the
//! interval and reply limit are both measured on the injected clock, so the
//! whole loop runs without waiting for a timer.

use std::time::Duration;

use crate::bootstrap::{Clock, SleepFuture};
use crate::dial::EstablishedSession;
use crate::error::KeepaliveMiss;
use crate::exec::Cancel;

/// The request name OpenSSH's own client pings with; Go sends the same one
/// rather than inventing a private extension.
// Go: client.go:534.
pub const REQUEST: &str = "keepalive@openssh.com";
/// Go's `interval()` for an unset `Interval` (remote.go:131).
pub const DEFAULT_INTERVAL: Duration = Duration::from_secs(30);
/// Go's `maxMisses()` for an unset `MaxMisses` (remote.go:146).
pub const DEFAULT_MAX_MISSES: u32 = 3;
/// Go's `timeout()` for an unset `Timeout` (remote.go:152).
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(10);

/// How often the link is probed, how long one answer may take, and how many
/// misses it survives. `None` asks for Go's default, and a zero `interval` is
/// the port of Go's negative one: probe nothing, watch the transport only.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct KeepalivePolicy {
    pub interval: Option<Duration>,
    /// Consecutive misses before the link is declared dead, never a total.
    pub max_misses: Option<u32>,
    pub timeout: Option<Duration>,
}

impl KeepalivePolicy {
    /// The resolved interval, or `None` when probing is switched off. Go
    /// disables with a negative duration, which `Duration` cannot hold, so zero
    /// carries that arm.
    pub fn interval(&self) -> Option<Duration> {
        match self.interval {
            None => Some(DEFAULT_INTERVAL),
            Some(zero) if zero.is_zero() => None,
            Some(how_often) => Some(how_often),
        }
    }

    pub fn max_misses(&self) -> u32 {
        match self.max_misses {
            None | Some(0) => DEFAULT_MAX_MISSES,
            Some(limit) => limit,
        }
    }

    pub fn timeout(&self) -> Duration {
        self.timeout.unwrap_or(DEFAULT_TIMEOUT)
    }
}

/// Why the probe loop stopped. The two arms are the supervisor's two answers:
/// stop, or dial again.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WatchEnd {
    /// The caller stopped waiting, or closed the connection: Go's `watchClosed`.
    Stopped,
    /// The link is gone: Go's `watchConnLost`, with what proved it.
    Lost { cause: Loss },
}

/// What ended a watch that did not end by being stopped.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Loss {
    /// The transport itself reported the end, or the request could not reach it.
    /// Go sees this through `cl.Wait()` returning (client.go:500-504).
    Transport,
    /// `misses` probes in a row went unanswered, the last one for `reason`.
    Unanswered { misses: u32, reason: KeepaliveMiss },
}

/// Runs Go's watch loop over one session until the caller stops it or the link
/// dies. The interval is re-armed after every probe rather than being counted
/// from the connection's start, which is how Go avoids a backlog of ticks after
/// a slow round trip.
// Go: client.go:498 watch.
pub async fn watch(
    session: &dyn EstablishedSession,
    policy: &KeepalivePolicy,
    clock: &dyn Clock,
    cancel: &Cancel,
) -> WatchEnd {
    let mut misses = 0u32;
    loop {
        tokio::select! {
            biased;
            () = cancel.wait() => return WatchEnd::Stopped,
            () = session.lost() => return WatchEnd::Lost { cause: Loss::Transport },
            () = tick(clock, policy.interval()) => {}
        }
        // Go runs the reply limit as its own wait inside keepaliveOK, so a probe
        // that never returns costs one miss rather than the whole loop.
        let limit = policy.timeout();
        let reply = tokio::select! {
            biased;
            () = cancel.wait() => return WatchEnd::Stopped,
            answer = session.keepalive() => answer,
            () = clock.sleep(limit) => Err(KeepaliveMiss::TimedOut {
                limit_ms: u64::try_from(limit.as_millis()).unwrap_or(u64::MAX),
            }),
        };
        match reply {
            Ok(()) => misses = 0,
            Err(KeepaliveMiss::Transport { .. }) => {
                return WatchEnd::Lost {
                    cause: Loss::Transport,
                };
            }
            Err(reason) => {
                misses += 1;
                if misses >= policy.max_misses() {
                    return WatchEnd::Lost {
                        cause: Loss::Unanswered { misses, reason },
                    };
                }
            }
        }
    }
}

/// The next tick, or a wait that never ends when probing is disabled — Go's nil
/// channel in the same select (client.go:505-508).
fn tick<'a>(clock: &'a dyn Clock, interval: Option<Duration>) -> SleepFuture<'a> {
    match interval {
        Some(how_long) => clock.sleep(how_long),
        None => Box::pin(std::future::pending()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dial::{CloseFuture, KeepaliveFuture, LostFuture, OpenStreamFuture};
    use crate::error::DialError;
    use std::collections::VecDeque;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::task::{Context, Waker};

    const SECOND: Duration = Duration::from_secs(1);

    /// A clock that hands out waits at once and records each interval it was
    /// given, so the loop's pacing is asserted instead of slept through.
    struct Tempo {
        asked: Mutex<Vec<Duration>>,
        now: Mutex<i64>,
    }

    impl Tempo {
        fn new() -> Self {
            Self {
                asked: Mutex::new(Vec::new()),
                now: Mutex::new(0),
            }
        }

        fn asked(&self) -> Vec<Duration> {
            self.asked.lock().expect("asked").clone()
        }
    }

    impl Clock for Tempo {
        fn unix_millis(&self) -> i64 {
            *self.now.lock().expect("now")
        }

        fn sleep<'a>(&'a self, for_how_long: Duration) -> SleepFuture<'a> {
            self.asked.lock().expect("asked").push(for_how_long);
            let mut now = self.now.lock().expect("now");
            *now += i64::try_from(for_how_long.as_millis()).unwrap_or(i64::MAX);
            Box::pin(async {})
        }
    }

    /// What one probe does: answers, refuses in one of the typed ways, or hangs so
    /// only the reply limit can answer for it.
    enum Answer {
        Alive,
        Miss(KeepaliveMiss),
        Silent,
    }

    /// The transport fake: each probe answers from a script, and the loss signal
    /// is a flag rather than a socket.
    struct Fake {
        answers: Mutex<VecDeque<Answer>>,
        probes: AtomicUsize,
        gone: bool,
    }

    impl Fake {
        fn answering(answers: Vec<Answer>) -> Self {
            Self {
                answers: Mutex::new(answers.into()),
                probes: AtomicUsize::new(0),
                gone: false,
            }
        }

        fn refusing(times: usize) -> Self {
            Self::answering(
                (0..times)
                    .map(|_| Answer::Miss(KeepaliveMiss::Refused))
                    .collect(),
            )
        }

        fn gone() -> Self {
            Self {
                gone: true,
                ..Self::answering(Vec::new())
            }
        }

        fn probes(&self) -> usize {
            self.probes.load(Ordering::Relaxed)
        }
    }

    impl EstablishedSession for Fake {
        fn open_stream<'a>(&'a self, address: &'a str) -> OpenStreamFuture<'a> {
            let address = address.to_string();
            Box::pin(async move {
                Err(DialError::Connect {
                    host: address,
                    message: "this fake carries no stream".to_string(),
                })
            })
        }

        fn close<'a>(&'a self) -> CloseFuture<'a> {
            Box::pin(async {})
        }

        fn keepalive<'a>(&'a self) -> KeepaliveFuture<'a> {
            self.probes.fetch_add(1, Ordering::Relaxed);
            let next = self.answers.lock().expect("answers").pop_front();
            match next {
                // An exhausted script answers alive: a test asserts the probe
                // count, so it never needs an answer past its own story.
                None | Some(Answer::Alive) => Box::pin(async { Ok(()) }),
                Some(Answer::Miss(reason)) => Box::pin(async move { Err(reason) }),
                Some(Answer::Silent) => Box::pin(std::future::pending()),
            }
        }

        fn lost(&self) -> LostFuture<'_> {
            if self.gone {
                Box::pin(async {})
            } else {
                Box::pin(std::future::pending())
            }
        }
    }

    /// Go's three accessors (remote.go:129-156) resolve the unset shape to the
    /// reference numbers, and a zero interval to "no probing at all".
    #[test]
    fn an_unset_policy_answers_the_reference_limits() {
        let policy = KeepalivePolicy::default();
        assert_eq!(policy.interval(), Some(DEFAULT_INTERVAL));
        assert_eq!(DEFAULT_INTERVAL, Duration::from_secs(30));
        assert_eq!(policy.max_misses(), DEFAULT_MAX_MISSES);
        assert_eq!(DEFAULT_MAX_MISSES, 3);
        assert_eq!(policy.timeout(), DEFAULT_TIMEOUT);
        assert_eq!(DEFAULT_TIMEOUT, Duration::from_secs(10));

        assert_eq!(
            KeepalivePolicy {
                interval: Some(Duration::ZERO),
                ..KeepalivePolicy::default()
            }
            .interval(),
            None,
            "the disabled arm stays disabled"
        );
        let tuned = KeepalivePolicy {
            interval: Some(5 * SECOND),
            max_misses: Some(1),
            timeout: Some(SECOND),
        };
        assert_eq!(tuned.interval(), Some(5 * SECOND));
        assert_eq!(tuned.max_misses(), 1);
        assert_eq!(tuned.timeout(), SECOND);
    }

    /// Go declares the link dead at `misses >= maxMisses` (client.go:524-526),
    /// and the budget counts probes rather than the watch's own ticks.
    #[tokio::test]
    async fn the_third_consecutive_miss_ends_the_watch() {
        let tempo = Tempo::new();
        let session = Fake::refusing(3);
        let end = watch(
            &session,
            &KeepalivePolicy::default(),
            &tempo,
            &Cancel::new(),
        )
        .await;
        assert_eq!(
            end,
            WatchEnd::Lost {
                cause: Loss::Unanswered {
                    misses: 3,
                    reason: KeepaliveMiss::Refused,
                }
            }
        );
        assert_eq!(session.probes(), 3, "one probe per miss, no extra");
    }

    /// The counter resets on an answer, which is the difference between a flaky
    /// link and a dead one: Go's `misses = 0` (client.go:520).
    #[tokio::test]
    async fn an_answered_probe_resets_the_budget() {
        let tempo = Tempo::new();
        let refused = || Answer::Miss(KeepaliveMiss::Refused);
        let session = Fake::answering(vec![
            refused(),
            refused(),
            Answer::Alive,
            refused(),
            refused(),
            refused(),
        ]);
        let end = watch(
            &session,
            &KeepalivePolicy::default(),
            &tempo,
            &Cancel::new(),
        )
        .await;
        assert_eq!(
            end,
            WatchEnd::Lost {
                cause: Loss::Unanswered {
                    misses: 3,
                    reason: KeepaliveMiss::Refused,
                }
            }
        );
        assert_eq!(session.probes(), 6, "the two early misses were forgiven");
    }

    /// A caller-set budget is honored exactly, including one.
    #[tokio::test]
    async fn a_budget_of_one_declares_the_link_dead_on_the_first_miss() {
        let tempo = Tempo::new();
        let session = Fake::refusing(5);
        let policy = KeepalivePolicy {
            max_misses: Some(1),
            ..KeepalivePolicy::default()
        };
        let end = watch(&session, &policy, &tempo, &Cancel::new()).await;
        assert_eq!(
            end,
            WatchEnd::Lost {
                cause: Loss::Unanswered {
                    misses: 1,
                    reason: KeepaliveMiss::Refused,
                }
            }
        );
        assert_eq!(session.probes(), 1);
    }

    /// The interval is re-armed after each probe rather than firing on a fixed
    /// schedule, and the reply limit is a separate wait — Go's shape at
    /// client.go:505-510 and :539.
    #[tokio::test]
    async fn each_probe_rearms_the_interval_and_its_own_reply_limit() {
        let tempo = Tempo::new();
        let session = Fake::refusing(3);
        let policy = KeepalivePolicy {
            interval: Some(5 * SECOND),
            max_misses: Some(3),
            timeout: Some(SECOND),
        };
        watch(&session, &policy, &tempo, &Cancel::new()).await;
        assert_eq!(
            tempo.asked(),
            vec![5 * SECOND, SECOND, 5 * SECOND, SECOND, 5 * SECOND, SECOND],
            "the loop alternates the tick and the reply limit"
        );
    }

    /// A probe that never returns costs a timed-out miss carrying the limit that
    /// elapsed, so the reason a reconnect is owed names the deadline.
    #[tokio::test]
    async fn a_reply_that_never_arrives_is_measured_as_a_miss() {
        let tempo = Tempo::new();
        let session = Fake::answering(vec![Answer::Silent, Answer::Silent]);
        let policy = KeepalivePolicy {
            interval: Some(5 * SECOND),
            max_misses: Some(2),
            timeout: Some(Duration::from_millis(1500)),
        };
        let end = watch(&session, &policy, &tempo, &Cancel::new()).await;
        assert_eq!(
            end,
            WatchEnd::Lost {
                cause: Loss::Unanswered {
                    misses: 2,
                    reason: KeepaliveMiss::TimedOut { limit_ms: 1500 },
                }
            }
        );
        assert_eq!(session.probes(), 2);
    }

    /// A request that cannot reach the wire is not a miss to survive: there is a
    /// connection to replace right now.
    #[tokio::test]
    async fn a_request_that_cannot_reach_the_wire_ends_the_link_at_once() {
        let tempo = Tempo::new();
        let session = Fake::answering(vec![Answer::Miss(KeepaliveMiss::Transport {
            message: "the session task was already gone".to_string(),
        })]);
        let end = watch(
            &session,
            &KeepalivePolicy::default(),
            &tempo,
            &Cancel::new(),
        )
        .await;
        assert_eq!(
            end,
            WatchEnd::Lost {
                cause: Loss::Transport
            }
        );
        assert_eq!(session.probes(), 1, "no second probe on a dead link");
    }

    /// Go's other arm: the connection ended by itself, which is its `Wait()`
    /// returning (client.go:509-511). No probe is needed to learn it, and no
    /// budget is spent.
    #[tokio::test]
    async fn a_transport_that_reports_its_own_end_ends_the_watch_unprobed() {
        let tempo = Tempo::new();
        let session = Fake::gone();
        let end = watch(
            &session,
            &KeepalivePolicy::default(),
            &tempo,
            &Cancel::new(),
        )
        .await;
        assert_eq!(
            end,
            WatchEnd::Lost {
                cause: Loss::Transport
            }
        );
        assert_eq!(session.probes(), 0);
        // Go arms the interval before entering its select as well (client.go:506),
        // so one tick exists; what must not is a reply limit, which only a probe
        // needs, so the transport arm cannot be mistaken for a dead link.
        assert_eq!(tempo.asked(), vec![DEFAULT_INTERVAL]);
    }

    /// A stopped caller is not a lost link: the supervisor must not redial because
    /// its own owner walked away. Go returns `watchClosed` from the same arm.
    #[tokio::test]
    async fn a_stopped_caller_is_not_a_lost_link() {
        let tempo = Tempo::new();
        let session = Fake::answering(Vec::new());
        let cancel = Cancel::new();
        cancel.cancel();
        let end = watch(&session, &KeepalivePolicy::default(), &tempo, &cancel).await;
        assert_eq!(end, WatchEnd::Stopped);
        assert_eq!(session.probes(), 0);
    }

    /// With probing off the loop still watches the transport, which is Go's
    /// negative-interval arm: a nil tick channel and two remaining cases.
    #[tokio::test]
    async fn a_disabled_policy_waits_for_the_transport_instead_of_probing() {
        let tempo = Tempo::new();
        let session = Fake::answering(Vec::new());
        let cancel = Cancel::new();
        let policy = KeepalivePolicy {
            interval: Some(Duration::ZERO),
            ..KeepalivePolicy::default()
        };
        let mut waiting = std::pin::pin!(watch(&session, &policy, &tempo, &cancel));
        let mut context = Context::from_waker(Waker::noop());
        assert!(
            waiting.as_mut().poll(&mut context).is_pending(),
            "a disabled watch parks on the transport rather than spinning"
        );
        assert_eq!(session.probes(), 0, "no probe was ever asked for");
        assert!(tempo.asked().is_empty(), "no tick, no reply limit");
        cancel.cancel();
        assert_eq!(waiting.await, WatchEnd::Stopped);
    }

    /// A session that lends nothing to probe is a budget question, not a verdict
    /// on the transport: the watch still ends rather than spinning forever.
    #[tokio::test]
    async fn a_session_that_lends_nothing_to_probe_costs_misses_not_the_link() {
        let tempo = Tempo::new();
        let session = Fake::answering(vec![
            Answer::Miss(KeepaliveMiss::NoHandle),
            Answer::Miss(KeepaliveMiss::NoHandle),
            Answer::Miss(KeepaliveMiss::NoHandle),
        ]);
        let end = watch(
            &session,
            &KeepalivePolicy::default(),
            &tempo,
            &Cancel::new(),
        )
        .await;
        assert_eq!(
            end,
            WatchEnd::Lost {
                cause: Loss::Unanswered {
                    misses: 3,
                    reason: KeepaliveMiss::NoHandle,
                }
            }
        );
        assert_eq!(session.probes(), 3);
    }
}
