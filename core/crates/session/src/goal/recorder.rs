//! The per-turn goal report recorder (Go: `internal/session/control/goal.go`'s
//! `goalTurnRecorder`, docs/contracts/session-format.md §20.5).
//!
//! `update_goal` calls land here as candidate state; the FSM commits them
//! only when the goal lifecycle still matches, so a late call from a
//! replaced or cleared goal is rejected.

use std::sync::Mutex;

use super::machine::{GoalMachine, GoalReport};
use super::state::GOAL_STATUS_COMPLETE;
use super::state::GOAL_STATUS_RUNNING;

/// The wire status `continue` maps to the FSM's internal running state.
const WIRE_CONTINUE: &str = "continue";

/// The recorder bound to one goal turn's scope and epoch.
pub struct GoalTurnRecorder {
    machine: std::sync::Arc<GoalMachine>,
    scope_id: String,
    epoch: u64,
    inner: Mutex<RecorderState>,
}

#[derive(Debug, Default)]
struct RecorderState {
    recorded: bool,
    terminal: bool,
    status: String,
    reason: String,
    next_action: String,
    tokens_used: i64,
    requests_used: i64,
    work_duration_ms: i64,
    duration_recorded: bool,
}

impl GoalTurnRecorder {
    /// Binds a recorder to one goal turn.
    pub fn new(machine: std::sync::Arc<GoalMachine>, scope_id: &str, epoch: u64) -> Self {
        GoalTurnRecorder {
            machine,
            scope_id: scope_id.to_string(),
            epoch,
            inner: Mutex::new(RecorderState::default()),
        }
    }

    /// Validates the report against the turn's goal lifecycle and records it
    /// as the turn's candidate disposition. Same-value repeats are idempotent;
    /// `continue` may upgrade to `complete` or `blocked`; a terminal
    /// disposition is final.
    pub fn record_goal_report(&self, report: &GoalReport) -> Result<String, String> {
        let mut state = self.inner.lock().unwrap_or_else(|err| err.into_inner());
        if !self.machine.turn_active(&self.scope_id, self.epoch) {
            return Err("update_goal: the active goal changed during this turn — report ignored; no goal state was changed".to_string());
        }
        // The wire status `continue` maps to the FSM's internal running state;
        // the wire value is retained for acknowledgements and errors.
        let wire_status = report.status.clone();
        let status = if report.status == WIRE_CONTINUE {
            GOAL_STATUS_RUNNING.to_string()
        } else {
            report.status.clone()
        };
        if state.terminal {
            return Err(format!(
                "update_goal: this turn's disposition is already final ({}); conflicting {:?} report ignored",
                state.status, wire_status
            ));
        }
        if state.recorded {
            if state.status == status
                && state.reason == report.reason
                && state.next_action == report.next_action
            {
                return Ok(format!(
                    "update_goal: {wire_status} already recorded for this turn (identical report)."
                ));
            }
            let upgrade = state.status == GOAL_STATUS_RUNNING
                && (status == GOAL_STATUS_COMPLETE || status == super::state::GOAL_STATUS_BLOCKED);
            if !upgrade {
                return Err(format!(
                    "update_goal: conflicting reports this turn ({} then {}) — the later report was ignored",
                    state.status, wire_status
                ));
            }
        }
        state.recorded = true;
        state.status = status.clone();
        state.reason = report.reason.clone();
        state.next_action = report.next_action.clone();
        if status != GOAL_STATUS_RUNNING {
            state.terminal = true;
        }
        Ok(format!(
            "update_goal: {wire_status} recorded for this turn."
        ))
    }

    /// Folds the turn's billable usage into the goal.
    pub fn add_usage_with_requests(&self, tokens: i64, requests: i64) {
        if tokens <= 0 && requests <= 0 {
            return;
        }
        let mut state = self.inner.lock().unwrap_or_else(|err| err.into_inner());
        if self
            .machine
            .fold_usage(&self.scope_id, self.epoch, tokens, requests)
        {
            if tokens > 0 {
                state.tokens_used += tokens;
            }
            if requests > 0 {
                state.requests_used += requests;
            }
        }
    }

    /// The tokens this turn billed to the goal.
    pub fn usage_tokens(&self) -> i64 {
        self.inner
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .tokens_used
    }

    /// Folds one run's assistant work duration into the goal.
    pub fn add_work_duration(&self, duration_ms: i64) {
        if duration_ms <= 0 {
            return;
        }
        let mut state = self.inner.lock().unwrap_or_else(|err| err.into_inner());
        if state.duration_recorded {
            return;
        }
        if self
            .machine
            .fold_work_duration(&self.scope_id, self.epoch, duration_ms)
        {
            state.work_duration_ms = duration_ms;
            state.duration_recorded = true;
        }
    }

    /// The recorded report, but only when the goal lifecycle still matches the
    /// recorder's binding: a stale turn reports nothing.
    pub fn valid_report(&self, expected_epoch: u64) -> Option<GoalReport> {
        let state = self.inner.lock().unwrap_or_else(|err| err.into_inner());
        if !state.recorded
            || self.epoch != expected_epoch
            || !self.machine.turn_active(&self.scope_id, self.epoch)
        {
            return None;
        }
        Some(GoalReport {
            status: state.status.clone(),
            reason: state.reason.clone(),
            next_action: state.next_action.clone(),
        })
    }
}
