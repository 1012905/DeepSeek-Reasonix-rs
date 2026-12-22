//! Window accounting and the admission rule every claim passes through.

use chrono::{DateTime, Duration as ChronoDuration, Utc};

use super::error::{BudgetReason, Error, Tightened};
use super::types::{Budget, Manifest, Run};
use super::wire::{RunState, Status, TriggerKind};
use crate::schedule::policy::Policy;

/// Go `schedule.Day`.
pub const DAY_SECONDS: i64 = 24 * 60 * 60;
/// Go `schedule.Week`.
pub const WEEK_SECONDS: i64 = 7 * DAY_SECONDS;

/// Go `schedule.Outcome`: what a supervisor reports when a run ends. `clean`
/// means the usage stream ran to the end, so `observed` is the whole extent;
/// anything else leaves the extent unknown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Outcome {
    pub state: RunState,
    pub observed: i64,
    pub clean: bool,
}

impl Outcome {
    /// A settled outcome whose extent the stream never finished reporting.
    pub fn unclean(state: RunState, observed: i64) -> Self {
        Self {
            state,
            observed,
            clean: false,
        }
    }
}

/// Go `schedule.ChargeFor`: the tokens a settled run counts against every
/// window. An unknown extent is charged at the full per-run cap; observed usage
/// above the cap is charged as observed, so a window never reads lower than what
/// was seen.
pub fn charge_for(per_run_cap: i64, o: &Outcome) -> i64 {
    if !o.clean || o.state == RunState::INTERRUPTED {
        return per_run_cap.max(o.observed);
    }
    o.observed.max(0)
}

struct Usage {
    runs: i64,
    tokens: i64,
}

/// Go `schedule.windowUsage`.
fn window_usage(runs: &[Run], now: DateTime<Utc>, span: i64, schedule_id: &str) -> Usage {
    let from = now - ChronoDuration::seconds(span);
    let mut u = Usage { runs: 0, tokens: 0 };
    for r in runs {
        if r.state == RunState::SKIPPED || r.claimed_at < from {
            continue;
        }
        if !schedule_id.is_empty() && r.schedule_id != schedule_id {
            continue;
        }
        u.runs += 1;
        u.tokens += r.charged;
    }
    u
}

/// Go `schedule.Admit`: reserves the schedule's full per-run cap and checks that
/// every window still fits with it counted. The same rule serves the ticker and a
/// manual tick, so neither can start what the other would refuse.
pub fn admit(
    p: &Policy,
    m: &Manifest,
    s: &super::types::Schedule,
    now: DateTime<Utc>,
) -> Result<(), Error> {
    if m.paused_all {
        return Err(Error::PausedAll {
            reason: m.paused_reason.clone(),
        });
    }
    if s.status == Status::EXPIRED {
        return Err(Error::Expired);
    }
    if s.status != Status::ACTIVE {
        return Err(Error::NotActive {
            status: s.status.clone(),
        });
    }
    if now >= s.expires_at {
        return Err(Error::Expired);
    }
    if let Some((field, cap)) = tightened_budget(&s.budget, p) {
        return Err(Error::Budget {
            reason: BudgetReason::Tightened(Tightened::Budget { field, cap }),
        });
    }
    if s.trigger.kind == TriggerKind::EVERY
        && s.trigger.every_sec < p.min_interval().as_secs() as i64
    {
        return Err(Error::Budget {
            reason: BudgetReason::Tightened(Tightened::Interval {
                every_sec: s.trigger.every_sec,
                min_sec: p.min_interval().as_secs() as i64,
            }),
        });
    }
    if m.runs.iter().any(Run::in_flight) {
        return Err(Error::Concurrency);
    }
    let reserve = s.budget.per_run_tokens;
    let own = window_usage(&m.runs, now, DAY_SECONDS, &s.id);
    let all = window_usage(&m.runs, now, DAY_SECONDS, "");
    let week = window_usage(&m.runs, now, WEEK_SECONDS, "");
    let reason = if own.runs + 1 > s.budget.max_runs_per_day {
        BudgetReason::ScheduleRunsDay
    } else if all.runs + 1 > p.max_runs_global_day {
        BudgetReason::GlobalRunsDay
    } else if all.tokens + reserve > p.global_tokens_day {
        BudgetReason::GlobalTokensDay
    } else if week.tokens + reserve > p.global_tokens_week {
        BudgetReason::GlobalTokensWeek
    } else if s.spent_lifetime_tokens + reserve > s.budget.lifetime_tokens {
        BudgetReason::Lifetime
    } else {
        return Ok(());
    };
    Err(Error::Budget { reason })
}

/// The first budget field the current policy no longer carries, mirroring the
/// order Go's `Policy.fits` reports in.
fn tightened_budget(b: &Budget, p: &Policy) -> Option<(&'static str, i64)> {
    let ceilings = [
        ("perRunTokens", b.per_run_tokens, p.per_run_tokens),
        ("perRunWallSec", b.per_run_wall_sec, p.per_run_wall_seconds),
        ("perRunSteps", b.per_run_steps, p.per_run_steps),
        (
            "maxRunsPerDay",
            b.max_runs_per_day,
            p.max_runs_per_schedule_day,
        ),
        ("lifetimeTokens", b.lifetime_tokens, p.lifetime_tokens),
    ];
    ceilings
        .into_iter()
        .find(|(_, have, cap)| *have <= 0 || *have > *cap)
        .map(|(field, _, cap)| (field, cap))
}
