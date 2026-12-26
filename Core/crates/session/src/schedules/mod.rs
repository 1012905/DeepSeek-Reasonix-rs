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
// The composition root may not reach `reasonix-state` over any path, so the
// board types a host that seeds rows must name return through the machine.
pub use reasonix_state::schedule::{
    Model as ScheduleModel, Policy as SchedulePolicy, Store as ScheduleStore,
};
pub use run::{
    ChildReport, DriverReport, DueSlot, RunCause, RunDriver, RunPlan, RunPolicy, RunStore,
    RunVerdict, SkipKind, SkippedSlot, TickReport, grant_tools,
};
pub use views::{
    ScheduleBoard, ScheduleCurrent, ScheduleDraft, ScheduleFolder, SchedulePendingView,
    SchedulePolicyView, SchedulePreview, ScheduleResultView, ScheduleRunView, ScheduleView,
};
