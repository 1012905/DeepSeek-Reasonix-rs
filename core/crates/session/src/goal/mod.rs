//! The goal-state sidecar: the active-goal FSM, its persisted shape, and the
//! unknown-field round-trip (Go: `internal/session/control/goal*.go`,
//! docs/contracts/session-format.md §20.5).

pub mod machine;
pub mod recorder;
pub mod state;

#[cfg(test)]
mod tests;

pub use machine::{
    AdvanceInput, AdvanceResult, EvaluatorOutcome, EvaluatorVerdict, GoalError, GoalMachine,
    GoalReport, RestoreOutcome, format_incomplete_todos, merge_goal_progress_evidence,
};
pub use recorder::GoalTurnRecorder;
pub use state::{
    BUDGET_CLASS_RESEARCH, GOAL_COMPLETE_NOTICE, GOAL_CONTINUE_TURN, GOAL_RESEARCH_OFF,
    GOAL_RESEARCH_ON, GOAL_STATE_KNOWN_FIELDS, GOAL_STATUS_BLOCKED, GOAL_STATUS_COMPLETE,
    GOAL_STATUS_RUNNING, GOAL_STATUS_STOPPED, GoalState, GoalTodo, MAX_GOAL_PROGRESS_EVIDENCE,
    STOP_CAUSE_BUDGET_SPEND, STOP_CAUSE_BUDGET_TOKENS, STOP_CAUSE_BUDGET_TURNS,
    STOP_CAUSE_EVALUATOR, STOP_CAUSE_GOAL_RUN_BUDGET, STOP_CAUSE_GOAL_STUCK, STOP_CAUSE_MANUAL,
    STOP_CAUSE_NO_PROGRESS, UNLIMITED_GOAL_TURNS, budget_class_for_legacy_mode,
    clean_goal_block_reason, clip_goal_reason, goal_state_needs_migration,
    goal_state_unknown_fields, is_removed_goal_pause, marshal_goal_state, normalize_budget_class,
    short_goal_for_notice,
};
