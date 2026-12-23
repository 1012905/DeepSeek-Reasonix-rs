//! The schedules board: the session-side controller surface over
//! `state::schedule` and the agent's draft/facts (Go
//! `internal/session/control/schedules.go`), plus the run machine that drives the
//! store's claim transitions for one tick and one child.

mod board;
mod confirm;
mod run;
mod views;

#[cfg(test)]
mod run_tests;
#[cfg(test)]
mod tests;

pub use board::{BoardFacts, ScheduleError, Schedules};
pub use run::{
    ChildReport, DEFAULT_LATE_GRACE, DriverReport, DueSlot, RunCause, RunDriver, RunPlan,
    RunPolicy, RunStore, RunVerdict, SkipKind, SkippedSlot, TickReport,
};
pub use views::{
    ScheduleBoard, ScheduleCurrent, ScheduleDraft, ScheduleFolder, SchedulePendingView,
    SchedulePolicyView, SchedulePreview, ScheduleResultView, ScheduleRunView, ScheduleView,
    schedule_result_view, schedule_run_view,
};
