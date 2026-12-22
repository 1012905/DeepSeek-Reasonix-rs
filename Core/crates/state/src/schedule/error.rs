//! The store's error identities: one variant per Go sentinel.

use std::path::PathBuf;

use thiserror::Error;

/// Why a budget refused, kept as its own identity because Go wraps
/// `ErrPolicyTightened` inside `ErrBudget` and a caller must tell them apart.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BudgetReason {
    /// Go's `schedule: schedule run count for 24h`.
    ScheduleRunsDay,
    /// Go's `schedule: global run count for 24h`.
    GlobalRunsDay,
    /// Go's `schedule: global tokens for 24h`.
    GlobalTokensDay,
    /// Go's `schedule: global tokens for 7d`.
    GlobalTokensWeek,
    /// Go's `schedule: schedule lifetime tokens`.
    Lifetime,
    /// The policy moved under a confirmation that was made against the old one.
    Tightened(Tightened),
}

/// Which part of a confirmed schedule the current policy no longer admits.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Tightened {
    /// A budget field left the ceilings the policy now carries.
    Budget { field: &'static str, cap: i64 },
    /// The interval floor rose above the confirmed trigger.
    Interval { every_sec: i64, min_sec: i64 },
}

/// Go's `internal/state/schedule/errors.go` sentinels. Callers match the
/// variant; the display text is for a log line only.
#[derive(Debug, Error)]
pub enum Error {
    #[error("schedule: not found")]
    NotFound,
    #[error("schedule: manifest schema is newer and read-only")]
    SchemaReadonly,
    #[error("schedule: all schedules are paused ({})", .reason.as_str())]
    PausedAll { reason: super::wire::PauseReason },
    #[error("schedule: creation requires a human confirmation")]
    NotHuman,
    #[error("schedule: invalid schedule: {detail}")]
    Invalid { detail: String },
    #[error("schedule: interval is below the minimum: {detail}")]
    IntervalBelowFloor { detail: String },
    #[error("schedule: grant exceeds the host tool ceiling: {detail}")]
    GrantExceedsCeil { detail: String },
    #[error("schedule: invalid policy value: {detail}")]
    PolicyInvalid { detail: String },
    #[error("schedule: schedule limit reached: {limit}")]
    TooMany { limit: i64 },
    #[error("schedule: schedule is not active ({status})")]
    NotActive { status: super::wire::Status },
    #[error("schedule: schedule has expired")]
    Expired,
    #[error("schedule: confirmed content changed after confirmation")]
    DigestMismatch,
    #[error("schedule: trigger already claimed")]
    AlreadyClaimed,
    #[error("schedule: slot is not a slot of this schedule{}", .detail.as_deref().map(|d| format!(": {d}")).unwrap_or_default())]
    NotDue { detail: Option<String> },
    #[error("schedule: another scheduled run is in flight")]
    Concurrency,
    #[error("schedule: budget does not admit another run: {}", .reason.label())]
    Budget { reason: BudgetReason },
    #[error("schedule: run not found")]
    RunNotFound,
    #[error("schedule: slot is not the latest slot of this schedule")]
    SlotStale,
    #[error("schedule: policy was tightened after this schedule was confirmed")]
    PolicyTightened { tightened: Tightened },
    #[error("schedule: lifetime budget is spent")]
    LifetimeSpent,
    #[error("schedule: run already settled")]
    RunSettled,
    #[error("schedule: run already started")]
    RunStarted,
    #[error("schedule: start token does not match this run")]
    RunToken,
    #[error("schedule: run is held by another executor")]
    RunHeld,
    #[error("schedule: no result recorded for this run")]
    ResultNotFound,
    #[error("schedule: {op} {}: {source}", .path.display())]
    Io {
        op: &'static str,
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("schedule: transaction lock {}: {source}", .path.display())]
    Lock {
        path: PathBuf,
        #[source]
        source: reasonix_core::filelock::FileLockError,
    },
    #[error("schedule: encode {}: {source}", .path.display())]
    Encode {
        path: PathBuf,
        #[source]
        source: serde_json::Error,
    },
    #[error("schedule: no random source available")]
    NoRandom,
}

impl BudgetReason {
    fn label(&self) -> String {
        match self {
            BudgetReason::ScheduleRunsDay => "schedule run count for 24h".to_string(),
            BudgetReason::GlobalRunsDay => "global run count for 24h".to_string(),
            BudgetReason::GlobalTokensDay => "global tokens for 24h".to_string(),
            BudgetReason::GlobalTokensWeek => "global tokens for 7d".to_string(),
            BudgetReason::Lifetime => "schedule lifetime tokens".to_string(),
            BudgetReason::Tightened(Tightened::Budget { field, cap }) => {
                format!("budget {field} {cap} is outside its ceiling")
            }
            BudgetReason::Tightened(Tightened::Interval { every_sec, min_sec }) => {
                format!("every {every_sec}s is under the {min_sec}s floor")
            }
        }
    }
}

impl Error {
    /// Go's `errors.Is(err, ErrBudget)`.
    pub fn is_budget(&self) -> bool {
        matches!(self, Error::Budget { .. })
    }

    /// Go's `errors.Is(err, ErrPolicyTightened)`, which a budget refusal also
    /// satisfies exactly as the Go wrapping does.
    pub fn is_policy_tightened(&self) -> bool {
        match self {
            Error::PolicyTightened { .. } => true,
            Error::Budget {
                reason: BudgetReason::Tightened(_),
            } => true,
            _ => false,
        }
    }

    /// Go's `errors.Is(err, ErrIntervalBelowFloor)`: raised standalone by a
    /// create, nested in a budget refusal by an admission check.
    pub fn is_interval_below_floor(&self) -> bool {
        match self {
            Error::IntervalBelowFloor { .. } => true,
            Error::Budget {
                reason: BudgetReason::Tightened(Tightened::Interval { .. }),
            } => true,
            _ => false,
        }
    }
}
