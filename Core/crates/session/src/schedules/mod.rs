//! The schedules board: the session-side controller surface over
//! `state::schedule` and the agent's draft/facts (Go
//! `internal/session/control/schedules.go`).

mod board;
mod confirm;
mod views;

#[cfg(test)]
mod tests;

pub use board::{BoardFacts, ScheduleError, Schedules};
pub use views::{
    ScheduleBoard, ScheduleCurrent, ScheduleDraft, ScheduleFolder, SchedulePendingView,
    SchedulePolicyView, SchedulePreview, ScheduleResultView, ScheduleRunView, ScheduleView,
};
