//! The goal machine: the active-goal FSM and its persistence
//! (Go: `internal/session/control/goal.go`, `goal_durable.go`,
//! `goal_progress.go`, docs/contracts/session-format.md §20.5).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde_json::Value;

use super::state::{
    BUDGET_CLASS_RESEARCH, GOAL_RESEARCH_OFF, GOAL_STATUS_BLOCKED, GOAL_STATUS_COMPLETE,
    GOAL_STATUS_RUNNING, GOAL_STATUS_STOPPED, GoalState, GoalTodo, MAX_GOAL_PROGRESS_EVIDENCE,
    STOP_CAUSE_BUDGET_SPEND, STOP_CAUSE_EVALUATOR, UNLIMITED_GOAL_TURNS,
    budget_class_for_legacy_mode, clean_goal_block_reason, clip_goal_reason,
    goal_state_needs_migration, goal_state_unknown_fields, is_removed_goal_pause,
    marshal_goal_state, normalize_budget_class,
};
use reasonix_state::store::naming::session_goal_state;

/// The active goal FSM. It is a strict leaf: its methods take only its own
/// locks and never call back into a controller.
#[derive(Debug, Default)]
pub struct GoalMachine {
    inner: Mutex<GoalInner>,
    /// The persisted goal-state sidecar; empty disables persistence.
    state_path: Mutex<PathBuf>,
}

#[derive(Debug, Default)]
struct GoalInner {
    goal: String,
    status: String,
    scope_id: String,
    block: String,
    strict: bool,
    continuation_epoch: u64,
    token_budget: i64,
    budget_class: String,
    turns_used: i64,
    turns_limit: i64,
    tokens_used: i64,
    requests_used: i64,
    work_duration_ms: i64,
    tokens_limit: i64,
    no_progress_turns: i64,
    no_progress_limit: i64,
    last_continuation_reason: String,
    last_evaluator_reason: String,
    stop_cause: String,
    budget_extensions: i64,
    progress_evidence: Vec<String>,
    state_extra: BTreeMap<String, Value>,
}

/// What one continuation step of the FSM decided.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AdvanceResult {
    pub notice: String,
    pub intercept: String,
    pub intercept_notice: String,
    pub cont: bool,
    pub continuation_epoch: u64,
}

/// The inputs one continuation step reads. They are gathered by the caller off
/// the machine's lock.
#[derive(Debug, Clone, Default)]
pub struct AdvanceInput {
    /// A validated `update_goal` report: the status, its reason, and the next
    /// concrete step.
    pub report: Option<GoalReport>,
    /// The evaluator's structured outcome: `complete`, `blocked`, `continue`,
    /// or `uncertain`.
    pub evaluator: Option<EvaluatorVerdict>,
    /// The evaluator's error or timeout text.
    pub evaluator_failed: String,
    pub todos: Vec<GoalTodo>,
    /// The host evidence identities visible after this turn.
    pub progress_evidence: Vec<String>,
    /// An explicit spend boundary reported by the agent.
    pub pause_cause: String,
    pub pause_reason: String,
    /// The epoch the caller expects to still be current.
    pub expected_epoch: Option<u64>,
}

/// One validated `update_goal` report.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GoalReport {
    pub status: String,
    pub reason: String,
    pub next_action: String,
}

/// The bounded evaluator's structured outcome.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EvaluatorOutcome {
    Complete,
    Blocked,
    Continue,
    Uncertain,
}

/// The evaluator's verdict.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EvaluatorVerdict {
    pub outcome: EvaluatorOutcome,
    pub reason: String,
}

/// What a state write can fail with.
#[derive(Debug)]
pub enum GoalError {
    /// The sidecar could not be written.
    Io(String),
}

impl std::fmt::Display for GoalError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            GoalError::Io(message) => f.write_str(message),
        }
    }
}

impl std::error::Error for GoalError {}

impl GoalMachine {
    /// Builds a machine with no goal and no persistence.
    pub fn new() -> Self {
        GoalMachine::default()
    }

    /// Binds the sidecar the machine persists to.
    pub fn set_state_path(&self, path: PathBuf) {
        *self
            .state_path
            .lock()
            .unwrap_or_else(|err| err.into_inner()) = path;
    }

    /// The sidecar the machine persists to, empty when persistence is off.
    pub fn state_path(&self) -> PathBuf {
        self.state_path
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .clone()
    }

    /// The goal, its status and its stop cause: what Compose injects.
    pub fn snapshot(&self) -> (String, String, String) {
        let inner = self.lock();
        (
            inner.goal.clone(),
            inner.status.clone(),
            inner.stop_cause.clone(),
        )
    }

    /// Whether a goal is currently running.
    pub fn active(&self) -> bool {
        let inner = self.lock();
        !inner.goal.trim().is_empty() && inner.status == GOAL_STATUS_RUNNING
    }

    /// The status a frontend shows: the empty zero status reads as stopped.
    pub fn status_for_display(&self) -> String {
        let inner = self.lock();
        if inner.status.is_empty() {
            GOAL_STATUS_STOPPED.to_string()
        } else {
            inner.status.clone()
        }
    }

    /// The epoch that owns the outgoing turn (Go: `continuationToken`).
    pub fn continuation_token(&self) -> u64 {
        self.lock().continuation_epoch
    }

    /// Installs a session-scoped goal (or clears it when the goal is empty),
    /// resetting the per-goal runtime counters.
    pub fn set(&self, goal: &str, preferred_budget_class: &str) -> Option<GoalState> {
        let goal = goal.trim().to_string();
        let mut inner = self.lock();
        if !goal.is_empty()
            && inner.goal == goal
            && inner.status == GOAL_STATUS_RUNNING
            && inner.budget_class == preferred_budget_class
        {
            return None;
        }
        self.install_goal_locked(&mut inner, &goal, preferred_budget_class);
        Some(self.build_state_locked(&inner, &[]))
    }

    /// Installs the goal itself, under the machine's lock.
    fn install_goal_locked(&self, inner: &mut GoalInner, goal: &str, budget_class: &str) {
        inner.continuation_epoch += 1;
        inner.turns_used = 0;
        inner.tokens_used = 0;
        inner.requests_used = 0;
        inner.no_progress_turns = 0;
        inner.work_duration_ms = 0;
        inner.block = String::new();
        inner.last_continuation_reason = String::new();
        inner.last_evaluator_reason = String::new();
        inner.stop_cause = String::new();
        inner.budget_extensions = 0;
        inner.progress_evidence = Vec::new();
        if goal.is_empty() {
            inner.goal = String::new();
            inner.status = GOAL_STATUS_STOPPED.to_string();
            inner.budget_class = String::new();
            inner.turns_limit = 0;
            inner.no_progress_limit = 0;
            inner.scope_id = String::new();
        } else {
            inner.goal = goal.to_string();
            inner.status = GOAL_STATUS_RUNNING.to_string();
            inner.scope_id = new_goal_scope_id();
            inner.budget_class = budget_class.to_string();
            inner.turns_limit = UNLIMITED_GOAL_TURNS;
            inner.tokens_limit = inner.token_budget;
            inner.no_progress_limit = 0;
        }
    }

    /// Transitions a running goal to a terminal status and clears the transient
    /// runtime bookkeeping.
    pub fn stop(&self, status: &str) -> Option<GoalState> {
        let mut inner = self.lock();
        inner.continuation_epoch += 1;
        if !inner.goal.trim().is_empty() && inner.status == GOAL_STATUS_RUNNING {
            inner.status = status.to_string();
        }
        inner.stop_cause = String::new();
        inner.no_progress_turns = 0;
        Some(self.build_state_locked(&inner, &[]))
    }

    /// Transitions a running goal to a safe pause, keeping every runtime
    /// counter for a later resume.
    pub fn pause_for(&self, stop_cause: &str, reason: &str) -> Option<GoalState> {
        let mut inner = self.lock();
        inner.continuation_epoch += 1;
        if !inner.goal.trim().is_empty() && inner.status == GOAL_STATUS_RUNNING {
            inner.status = GOAL_STATUS_BLOCKED.to_string();
        }
        inner.stop_cause = stop_cause.to_string();
        if !reason.is_empty() {
            inner.block = reason.to_string();
        }
        Some(self.build_state_locked(&inner, &[]))
    }

    /// Re-enters a blocked or stopped goal, keeping scope and runtime history.
    /// A running goal is refused: bumping its epoch would drop the
    /// continuation in flight.
    pub fn resume(&self) -> Option<GoalState> {
        let mut inner = self.lock();
        if inner.goal.trim().is_empty()
            || inner.status == GOAL_STATUS_COMPLETE
            || inner.status == GOAL_STATUS_RUNNING
        {
            return None;
        }
        let spent_budget = inner.stop_cause == STOP_CAUSE_BUDGET_SPEND;
        inner.continuation_epoch += 1;
        inner.status = GOAL_STATUS_RUNNING.to_string();
        inner.block = String::new();
        inner.stop_cause = String::new();
        inner.no_progress_turns = 0;
        inner.turns_limit = UNLIMITED_GOAL_TURNS;
        inner.no_progress_limit = 0;
        inner.budget_extensions = 0;
        self.grant_spend_slice_locked(&mut inner, spent_budget);
        if inner.scope_id.is_empty() {
            inner.scope_id = new_goal_scope_id();
        }
        Some(self.build_state_locked(&inner, &[]))
    }

    /// A user-selected spend pause grants one fresh configured slice. Usage
    /// remains cumulative; only the absolute threshold moves forward.
    fn grant_spend_slice_locked(&self, inner: &mut GoalInner, fresh: bool) {
        if inner.token_budget <= 0 {
            inner.tokens_limit = 0;
        } else if fresh || inner.tokens_limit <= inner.tokens_used {
            inner.tokens_limit = inner.tokens_used + inner.token_budget;
        }
    }

    /// Runs one continuation step of the goal FSM. It is the exclusive
    /// decision point: it decides complete / continue / blocked / a
    /// fail-closed pause.
    pub fn advance(&self, input: &AdvanceInput) -> AdvanceResult {
        let mut inner = self.lock();
        if let Some(expected) = input.expected_epoch
            && expected != inner.continuation_epoch
        {
            return AdvanceResult::default();
        }
        if inner.goal.trim().is_empty() || inner.status != GOAL_STATUS_RUNNING {
            return AdvanceResult::default();
        }
        inner.continuation_epoch += 1;
        inner.turns_used += 1;
        self.observe_goal_progress(&mut inner, input);

        let evaluator_complete = input
            .evaluator
            .as_ref()
            .is_some_and(|verdict| verdict.outcome == EvaluatorOutcome::Complete);
        let evaluator_blocked = input
            .evaluator
            .as_ref()
            .is_some_and(|verdict| verdict.outcome == EvaluatorOutcome::Blocked);
        let report_blocked = input
            .report
            .as_ref()
            .is_some_and(|report| report.status == GOAL_STATUS_BLOCKED);
        let report_complete = input
            .report
            .as_ref()
            .is_some_and(|report| report.status == GOAL_STATUS_COMPLETE);
        let complete_ok = (report_complete || evaluator_complete)
            && format_incomplete_todos(&input.todos, "").is_empty();

        let mut notice = String::new();
        let mut intercept = String::new();
        let mut intercept_notice = String::new();
        if report_blocked {
            // A single blocked report ends the goal immediately.
            let reason = blocked_reason(input.report.as_ref().map(|r| r.reason.as_str()));
            inner.status = GOAL_STATUS_BLOCKED.to_string();
            inner.block = reason.clone();
            inner.stop_cause = String::new();
            inner.last_continuation_reason = clip_goal_reason(
                &input
                    .report
                    .as_ref()
                    .map(|r| r.reason.clone())
                    .unwrap_or_default(),
            );
            notice = format!("goal blocked: {reason}");
        } else if evaluator_blocked {
            let reason = blocked_reason(
                input
                    .evaluator
                    .as_ref()
                    .map(|verdict| verdict.reason.as_str()),
            );
            inner.status = GOAL_STATUS_BLOCKED.to_string();
            inner.block = reason.clone();
            inner.stop_cause = String::new();
            inner.last_evaluator_reason = clip_goal_reason(
                &input
                    .evaluator
                    .as_ref()
                    .map(|verdict| verdict.reason.clone())
                    .unwrap_or_default(),
            );
            notice = format!("goal blocked: {reason}");
        } else if complete_ok {
            inner.goal = String::new();
            inner.status = GOAL_STATUS_COMPLETE.to_string();
            inner.block = String::new();
            inner.stop_cause = String::new();
            inner.progress_evidence = Vec::new();
            inner.last_continuation_reason = String::new();
            inner.last_evaluator_reason = String::new();
            notice = super::state::GOAL_COMPLETE_NOTICE.to_string();
        } else if inner.tokens_limit > 0 && inner.tokens_used >= inner.tokens_limit {
            let reason = format!(
                "token budget reached ({}/{} tokens used)",
                inner.tokens_used, inner.tokens_limit
            );
            inner.status = GOAL_STATUS_BLOCKED.to_string();
            inner.stop_cause = STOP_CAUSE_BUDGET_SPEND.to_string();
            inner.block = clip_goal_reason(&reason);
            notice = format!("goal paused: {reason}");
        } else if !input.evaluator_failed.is_empty()
            || input
                .evaluator
                .as_ref()
                .is_some_and(|verdict| verdict.outcome == EvaluatorOutcome::Uncertain)
        {
            // Fail closed: an unavailable, erroring, or uncertain evaluator
            // pauses the goal instead of defaulting to continue.
            let reason = if input.evaluator_failed.is_empty() {
                "the completion evaluator is unavailable or could not judge the turn".to_string()
            } else {
                format!(
                    "the completion evaluator failed: {}",
                    input.evaluator_failed
                )
            };
            inner.status = GOAL_STATUS_BLOCKED.to_string();
            inner.stop_cause = STOP_CAUSE_EVALUATOR.to_string();
            inner.block = clip_goal_reason(&reason);
            inner.last_evaluator_reason = clip_goal_reason(&reason);
            notice = format!("goal paused: {reason}");
        } else if !input.pause_cause.is_empty() {
            let reason = if input.pause_reason.trim().is_empty() {
                "the current Goal run reached a recoverable execution boundary".to_string()
            } else {
                input.pause_reason.trim().to_string()
            };
            inner.status = GOAL_STATUS_BLOCKED.to_string();
            inner.stop_cause = input.pause_cause.clone();
            inner.block = clip_goal_reason(&reason);
            notice = format!("goal paused: {reason}");
        } else if report_complete {
            intercept = format_incomplete_todos(&input.todos, "");
            intercept_notice =
                "Goal is not ready to complete yet; continuing the remaining work.".to_string();
        } else if input
            .report
            .as_ref()
            .is_some_and(|report| report.status == GOAL_STATUS_RUNNING)
        {
            let report = input.report.as_ref().expect("a running report");
            inner.last_continuation_reason = clip_goal_reason(&report.reason);
            if !report.next_action.is_empty() {
                intercept = report.next_action.clone();
            }
        } else if input
            .evaluator
            .as_ref()
            .is_some_and(|verdict| verdict.outcome == EvaluatorOutcome::Continue)
        {
            let reason = input
                .evaluator
                .as_ref()
                .map(|verdict| verdict.reason.clone())
                .unwrap_or_default();
            inner.last_evaluator_reason = clip_goal_reason(&reason);
        }

        let cont = notice.is_empty();
        AdvanceResult {
            notice,
            intercept,
            intercept_notice,
            cont,
            continuation_epoch: inner.continuation_epoch,
        }
    }

    /// Attributes a turn's billable tokens to the goal, but only while the
    /// goal lifecycle still matches the caller's scope and epoch.
    pub fn fold_usage(&self, scope_id: &str, epoch: u64, tokens: i64, requests: i64) -> bool {
        let mut inner = self.lock();
        if (tokens <= 0 && requests <= 0)
            || inner.scope_id != scope_id
            || inner.continuation_epoch != epoch
        {
            return false;
        }
        if tokens > 0 {
            inner.tokens_used += tokens;
        }
        if requests > 0 {
            inner.requests_used += requests;
        }
        true
    }

    /// Attributes one run's cumulative assistant work duration to the goal.
    pub fn fold_work_duration(&self, scope_id: &str, epoch: u64, duration_ms: i64) -> bool {
        let mut inner = self.lock();
        if duration_ms <= 0 || inner.scope_id != scope_id || inner.continuation_epoch != epoch {
            return false;
        }
        inner.work_duration_ms += duration_ms;
        true
    }

    /// Whether the machine's goal lifecycle matches the caller's binding.
    pub fn turn_active(&self, scope_id: &str, epoch: u64) -> bool {
        let inner = self.lock();
        !inner.goal.trim().is_empty()
            && inner.status == GOAL_STATUS_RUNNING
            && inner.scope_id == scope_id
            && inner.continuation_epoch == epoch
    }

    /// The scope and task the active goal runs under.
    pub fn delivery_scope(&self) -> Option<(String, String)> {
        let mut inner = self.lock();
        if inner.goal.trim().is_empty() || inner.status != GOAL_STATUS_RUNNING {
            return None;
        }
        if inner.scope_id.is_empty() {
            inner.scope_id = new_goal_scope_id();
        }
        Some((inner.scope_id.clone(), inner.goal.clone()))
    }

    /// Builds the state to persist from the machine's own fields.
    fn build_state_locked(&self, inner: &GoalInner, todos: &[GoalTodo]) -> GoalState {
        GoalState {
            goal: inner.goal.clone(),
            status: inner.status.clone(),
            research_mode: GOAL_RESEARCH_OFF,
            auto_research_task_id: String::new(),
            scope_id: inner.scope_id.clone(),
            turns: inner.turns_used,
            blocks: 0,
            block: inner.block.clone(),
            strict: inner.strict,
            todos: todos.to_vec(),
            budget_class: inner.budget_class.clone(),
            turns_used: inner.turns_used,
            turns_limit: inner.turns_limit,
            tokens_used: inner.tokens_used,
            requests_used: inner.requests_used,
            work_duration_ms: inner.work_duration_ms,
            tokens_limit: inner.tokens_limit,
            no_progress_turns: inner.no_progress_turns,
            no_progress_limit: inner.no_progress_limit,
            last_continuation_reason: inner.last_continuation_reason.clone(),
            last_evaluator_reason: inner.last_evaluator_reason.clone(),
            stop_cause: inner.stop_cause.clone(),
            budget_extensions: inner.budget_extensions,
            progress_evidence: inner.progress_evidence.clone(),
        }
    }

    /// The state the machine would persist, with the given todos.
    pub fn build_state(&self, todos: &[GoalTodo]) -> GoalState {
        let inner = self.lock();
        self.build_state_locked(&inner, todos)
    }

    /// Writes the state to the sidecar.
    pub fn write_state(&self, state: &GoalState) -> Result<(), GoalError> {
        let path = self.state_path();
        if path.as_os_str().is_empty() {
            return Ok(());
        }
        let extra = self.lock().state_extra.clone();
        let data =
            marshal_goal_state(state, &extra).map_err(|err| GoalError::Io(err.to_string()))?;
        write_goal_state_data(&path, &data)
    }

    /// Reloads the goal state from the sidecar. The sidecar is authoritative;
    /// an active goal is normalized to the continuous-runtime sentinels.
    /// `migrated` means the sidecar was rewritten.
    pub fn restore_from_state(&self, session_path: &Path) -> RestoreOutcome {
        let mut outcome = RestoreOutcome::default();
        if session_path.as_os_str().is_empty() {
            return outcome;
        }
        let path = session_goal_state(session_path);
        if self.state_path().as_os_str().is_empty() {
            self.set_state_path(path.clone());
        }
        let raw = match std::fs::read(&path) {
            Ok(raw) => raw,
            Err(_) => return outcome,
        };
        let state: GoalState = match serde_json::from_slice(&raw) {
            Ok(state) => state,
            Err(_) => return outcome,
        };
        let mut inner = self.lock();
        inner.state_extra = goal_state_unknown_fields(&raw);
        inner.goal = state.goal.trim().to_string();
        inner.status = if state.status.is_empty() {
            GOAL_STATUS_STOPPED.to_string()
        } else {
            state.status.clone()
        };
        outcome.todos = state.todos.clone();
        let mut migrated = !state.auto_research_task_id.trim().is_empty();
        inner.scope_id = state.scope_id.trim().to_string();
        if !inner.goal.is_empty() && inner.scope_id.is_empty() {
            inner.scope_id = new_goal_scope_id();
        }
        inner.block = state.block.clone();
        inner.strict = state.strict;
        inner.stop_cause = state.stop_cause.clone();
        inner.budget_extensions = state.budget_extensions;
        inner.progress_evidence = merge_goal_progress_evidence(&[], &state.progress_evidence).0;
        inner.last_continuation_reason = state.last_continuation_reason.clone();
        inner.last_evaluator_reason = state.last_evaluator_reason.clone();
        // An old sidecar carries `turns` (pre-budget counting); it is turn usage.
        inner.turns_used = if state.turns_used == 0 {
            state.turns
        } else {
            state.turns_used
        };
        inner.tokens_used = state.tokens_used;
        inner.requests_used = state.requests_used;
        inner.work_duration_ms = state.work_duration_ms;
        inner.budget_class =
            normalize_budget_class(&inner.goal, &state.budget_class, state.research_mode);
        inner.turns_limit = state.turns_limit;
        inner.no_progress_turns = state.no_progress_turns;
        inner.no_progress_limit = state.no_progress_limit;
        inner.tokens_limit = state.tokens_limit;
        if goal_state_needs_migration(&state, &inner.budget_class) {
            migrated = true;
        }
        if self.normalize_continuous_state(&mut inner, state.research_mode) {
            migrated = true;
        }
        inner.continuation_epoch += 1;
        if migrated {
            let migrated_state = self.build_state_locked(&inner, &state.todos);
            let extra = inner.state_extra.clone();
            let data = match marshal_goal_state(&migrated_state, &extra) {
                Ok(data) => data,
                Err(_) => return outcome,
            };
            drop(inner);
            if write_goal_state_data(&path, &data).is_err() {
                return outcome;
            }
            outcome.migrated = true;
        }
        outcome
    }

    /// Normalizes an active sidecar to the continuous-runtime sentinels.
    fn normalize_continuous_state(&self, inner: &mut GoalInner, research_mode: i64) -> bool {
        if inner.goal.is_empty() {
            return false;
        }
        let mut migrated = false;
        if inner.budget_class.is_empty() {
            inner.budget_class = budget_class_for_legacy_mode(research_mode);
        }
        if inner.turns_limit != UNLIMITED_GOAL_TURNS {
            inner.turns_limit = UNLIMITED_GOAL_TURNS;
            migrated = true;
        }
        if inner.no_progress_limit != 0 {
            inner.no_progress_limit = 0;
            migrated = true;
        }
        if inner.budget_extensions != 0 {
            inner.budget_extensions = 0;
            migrated = true;
        }
        let legacy_numeric_pause = is_removed_goal_pause(&inner.stop_cause);
        if inner.token_budget <= 0 {
            if inner.tokens_limit != 0 {
                inner.tokens_limit = 0;
                migrated = true;
            }
        } else if legacy_numeric_pause || inner.tokens_limit <= 0 {
            inner.tokens_limit = inner.tokens_used + inner.token_budget;
            migrated = true;
        }
        if self.migrate_removed_goal_pause(inner) {
            migrated = true;
        }
        migrated
    }

    /// Clears pauses produced by gates no longer enforced.
    fn migrate_removed_goal_pause(&self, inner: &mut GoalInner) -> bool {
        if inner.status != GOAL_STATUS_BLOCKED {
            return false;
        }
        if !is_removed_goal_pause(&inner.stop_cause) {
            return false;
        }
        inner.status = GOAL_STATUS_RUNNING.to_string();
        inner.stop_cause = String::new();
        inner.block = String::new();
        true
    }

    /// Folds this turn's evidence into the novelty window and updates the
    /// no-progress counter.
    fn observe_goal_progress(&self, inner: &mut GoalInner, input: &AdvanceInput) {
        let (evidence, progressed) =
            merge_goal_progress_evidence(&inner.progress_evidence, &input.progress_evidence);
        inner.progress_evidence = evidence;
        let mut progressed = progressed;
        if input
            .report
            .as_ref()
            .is_some_and(|report| report.status != GOAL_STATUS_RUNNING)
        {
            progressed = true;
        }
        if progressed {
            inner.no_progress_turns = 0;
            return;
        }
        inner.no_progress_turns += 1;
    }

    /// The persisted todos of a goal that reached a terminal state.
    pub fn terminal_todos_from_state(session_path: &Path) -> Option<Vec<GoalTodo>> {
        if session_path.as_os_str().is_empty() {
            return None;
        }
        let path = session_goal_state(session_path);
        let raw = std::fs::read(&path).ok()?;
        let state: GoalState = serde_json::from_slice(&raw).ok()?;
        match state.status.as_str() {
            GOAL_STATUS_COMPLETE | GOAL_STATUS_BLOCKED | GOAL_STATUS_STOPPED => {}
            _ => return None,
        }
        if state.todos.is_empty() {
            return None;
        }
        Some(state.todos)
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, GoalInner> {
        self.inner.lock().unwrap_or_else(|err| err.into_inner())
    }
}

/// What a restore read.
#[derive(Debug, Clone, Default)]
pub struct RestoreOutcome {
    /// The sidecar was rewritten with the normalized state.
    pub migrated: bool,
    /// The todo snapshot the authoritative sidecar carried.
    pub todos: Vec<GoalTodo>,
}

/// Updates the bounded goal-scoped novelty window. The window keeps the most
/// recent signatures: enough to stop short repeat cycles without letting the
/// sidecar grow without bound.
pub fn merge_goal_progress_evidence(
    existing: &[String],
    observed: &[String],
) -> (Vec<String>, bool) {
    let tail = |items: &[String]| -> Vec<String> {
        if items.len() > MAX_GOAL_PROGRESS_EVIDENCE {
            items[items.len() - MAX_GOAL_PROGRESS_EVIDENCE..].to_vec()
        } else {
            items.to_vec()
        }
    };
    let existing = tail(existing);
    let observed = tail(observed);
    let mut out: Vec<String> = Vec::new();
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    let append_valid =
        |sig: &str, out: &mut Vec<String>, seen: &mut std::collections::HashSet<String>| -> bool {
            let sig = sig.trim();
            if sig.is_empty() || sig.len() > 128 {
                return false;
            }
            if !seen.insert(sig.to_string()) {
                return false;
            }
            out.push(sig.to_string());
            true
        };
    for sig in &existing {
        append_valid(sig, &mut out, &mut seen);
    }
    let mut progressed = false;
    for sig in &observed {
        if append_valid(sig, &mut out, &mut seen) {
            progressed = true;
        }
    }
    if out.len() > MAX_GOAL_PROGRESS_EVIDENCE {
        out = out[out.len() - MAX_GOAL_PROGRESS_EVIDENCE..].to_vec();
    }
    (out, progressed)
}

/// The reminder shown when a complete claim arrives while the todos or the
/// readiness checks are not done.
pub fn format_incomplete_todos(todos: &[GoalTodo], readiness: &str) -> String {
    let mut parts: Vec<String> = Vec::new();
    let incomplete: Vec<&GoalTodo> = todos
        .iter()
        .filter(|todo| todo.status != "completed")
        .collect();
    if !incomplete.is_empty() {
        let mut block = String::from("the following tasks are still incomplete:");
        for todo in incomplete {
            block.push_str(&format!("\n  - {} ({})", todo_citation(todo), todo.status));
        }
        parts.push(block);
    }
    if !readiness.is_empty() {
        parts.push(readiness.to_string());
    }
    if parts.is_empty() {
        return String::new();
    }
    let mut out = String::from("Goal signaled complete but issues remain:");
    for part in &parts {
        out.push('\n');
        out.push_str(part);
    }
    out.push_str(COMPLETION_WAYS_OUT);
    out.push_str(" Then report complete again via update_goal.");
    out
}

fn todo_citation(todo: &GoalTodo) -> String {
    if todo.step_id.is_empty() {
        todo.content.clone()
    } else {
        format!("{} ({})", todo.content, todo.step_id)
    }
}

/// Every action the completion guard lets through. It is one string because
/// two host prompts state it, and a run told two different things about which
/// door is open walks into the one that is shut.
pub const COMPLETION_WAYS_OUT: &str = "Mark each finished item with complete_step — that is what advances the list; a todo_write that flips an item to completed is rejected. If an item should no longer be done — the request changed, or it was superseded — send a todo_write without it. If one turns on a decision only the user can make, put it to them with ask; not having heard back is not an answer to assume one from. If one cannot go on until the user says something only they can say, call await_user naming it — the list is kept and this message stops. If one cannot be done as specified, report update_goal blocked with the reason.";

fn blocked_reason(reason: Option<&str>) -> String {
    let cleaned = clean_goal_block_reason(reason.unwrap_or_default());
    if cleaned.is_empty() {
        "blocked".to_string()
    } else {
        cleaned
    }
}

/// Writes the sidecar: the parent directory first, then an atomic replace.
fn write_goal_state_data(path: &Path, data: &[u8]) -> Result<(), GoalError> {
    if let Some(parent) = path.parent() {
        mkdir_all_mode(parent, 0o755).map_err(|err| GoalError::Io(err.to_string()))?;
    }
    atomic_write(path, data).map_err(|err| GoalError::Io(err.to_string()))
}

/// Writes the sidecar through a temporary file and one rename, so a reader
/// never sees a half-written state.
fn atomic_write(path: &Path, data: &[u8]) -> std::io::Result<()> {
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    let temp = parent.join(format!(
        ".{}.goal-state.tmp",
        path.file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| "goal-state".to_string())
    ));
    {
        use std::io::Write;
        let mut file = std::fs::File::create(&temp)?;
        file.write_all(data)?;
        file.sync_all()?;
    }
    std::fs::rename(&temp, path)
}

fn mkdir_all_mode(dir: &Path, mode: u32) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(mode)
            .create(dir)
    }
    #[cfg(not(unix))]
    {
        let _ = mode;
        std::fs::create_dir_all(dir)
    }
}

/// The counter that keeps two scope ids minted in the same nanosecond apart.
fn scope_counter() -> u64 {
    static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

/// A fresh scope id for a goal (Go: `newGoalScopeID`).
fn new_goal_scope_id() -> String {
    use sha2::Digest;
    let mut seed = Vec::new();
    seed.extend_from_slice(&std::process::id().to_le_bytes());
    seed.extend_from_slice(
        &chrono::Utc::now()
            .timestamp_nanos_opt()
            .unwrap_or_default()
            .to_le_bytes(),
    );
    seed.extend_from_slice(&scope_counter().to_le_bytes());
    let digest = sha2::Sha256::digest(&seed);
    format!(
        "goal-{}",
        digest[..8]
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>()
    )
}

/// The budget class the retired research archive implies.
pub fn research_budget_class() -> &'static str {
    BUDGET_CLASS_RESEARCH
}
