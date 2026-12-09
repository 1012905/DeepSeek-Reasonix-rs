//! Status telemetry: the accumulation behind `ReasonixSessionStatus` and the
//! `session/status_update` publication (status.go:293-397, 521-560, 700-785).
//!
//! The telemetry owns the sequence counter, the phase and turn outcome, the
//! turn and cumulative usage, and the persisted form a restarted process
//! restores from. Publishing is gated by the client's `statusUpdates` opt-in.

use serde::{Deserialize, Serialize};

use crate::errors::RpcError;
use crate::methods::SESSION_STATUS;
use crate::status::{
    PHASE_VOCABULARY, ReasonixFinalReadiness, ReasonixGoalRuntime, ReasonixSessionStatus,
    ReasonixStatusGoal, ReasonixStatusUpdate, ReasonixTurnOutcome, STATUS_SCHEMA_VERSION,
    SessionRuntimeState, SessionStatusParams, normalize_effort, normalize_goal_status,
    normalize_persisted_phase, normalize_state, normalize_work_mode,
};
use crate::update::SessionUpdate;
use crate::usage::UsageTotals;
use crate::usage_quote::{
    CostAccumulator, PersistedUsage, QuotedUsage, persist_usage, restore_usage,
};

/// Event kinds the telemetry reacts to (status.go:328-357).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TelemetryEvent {
    Phase { source: String, text: String },
    Usage(QuotedUsage),
    ApprovalRequest,
    AskRequest,
    ToolDispatch,
}

/// Why the turn ended, as the runtime reports it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TurnEnd {
    /// The turn's error message, empty when the turn succeeded.
    pub error: Option<String>,
    /// Whether the user cancelled the turn.
    pub cancelled: bool,
    /// The goal status the controller reported, empty when there is no goal.
    pub goal_status: String,
    /// The assistant's final summary.
    pub summary: String,
}

/// Goal status values the goal controller reports.
pub const GOAL_STATUS_COMPLETE: &str = "complete";
pub const GOAL_STATUS_BLOCKED: &str = "blocked";
pub const GOAL_STATUS_STOPPED: &str = "stopped";

/// The telemetry of one session (status.go:293-327).
#[derive(Debug, Clone, PartialEq)]
pub struct StatusTelemetry {
    sequence: u64,
    state: String,
    phase: String,
    turn_outcome: ReasonixTurnOutcome,
    final_readiness: ReasonixFinalReadiness,
    turn_usage: CostAccumulator,
    cumulative: CostAccumulator,
    goal_override: String,
}

impl Default for StatusTelemetry {
    fn default() -> Self {
        Self::new()
    }
}

impl StatusTelemetry {
    /// A fresh telemetry: idle, no turn outcome, no risks (status.go:313-322).
    pub fn new() -> Self {
        Self {
            sequence: 0,
            state: "idle".to_owned(),
            phase: "idle".to_owned(),
            turn_outcome: ReasonixTurnOutcome {
                kind: "none".to_owned(),
                reason: None,
            },
            final_readiness: ReasonixFinalReadiness {
                ready_for_review: false,
                summary: String::new(),
                risks: Vec::new(),
            },
            turn_usage: CostAccumulator::new(),
            cumulative: CostAccumulator::new(),
            goal_override: String::new(),
        }
    }

    /// The sequence number, which increases once per mutation.
    pub fn sequence(&self) -> u64 {
        self.sequence
    }

    /// `beginTurn`: the turn usage resets and the state becomes running
    /// (status.go:324-336).
    pub fn begin_turn(&mut self) {
        self.state = "running".to_owned();
        self.phase = "starting".to_owned();
        self.turn_outcome = ReasonixTurnOutcome {
            kind: "none".to_owned(),
            reason: None,
        };
        self.final_readiness = ReasonixFinalReadiness {
            ready_for_review: false,
            summary: String::new(),
            risks: Vec::new(),
        };
        self.turn_usage = CostAccumulator::new();
        self.goal_override = String::new();
        self.sequence += 1;
    }

    /// Applies one event and returns the publication name when the status
    /// changed enough to publish (status.go:338-357).
    pub fn on_event(&mut self, event: TelemetryEvent) -> Option<&'static str> {
        match event {
            TelemetryEvent::Phase { source, text } => {
                self.phase = normalize_status_phase(&source, &text);
                self.sequence += 1;
                Some("phase")
            }
            TelemetryEvent::Usage(usage) => {
                self.turn_usage.add(&usage);
                self.cumulative.add(&usage);
                self.sequence += 1;
                Some("usage")
            }
            TelemetryEvent::ApprovalRequest => {
                self.phase = "waiting_permission".to_owned();
                self.sequence += 1;
                Some("phase")
            }
            TelemetryEvent::AskRequest => {
                self.phase = "waiting_input".to_owned();
                self.sequence += 1;
                Some("phase")
            }
            TelemetryEvent::ToolDispatch => {
                self.phase = "implementing".to_owned();
                self.sequence += 1;
                None
            }
        }
    }

    /// Ends the turn and returns the publication name (status.go:359-397).
    pub fn finish_turn(&mut self, end: &TurnEnd) -> &'static str {
        let mut event_name = "completion";
        self.state = "idle".to_owned();
        self.final_readiness.summary = clip_status_text(&end.summary, 16_384);
        self.final_readiness.risks = Vec::new();
        self.goal_override = String::new();
        if end.cancelled {
            self.phase = "cancelled".to_owned();
            self.turn_outcome = ReasonixTurnOutcome {
                kind: "cancelled".to_owned(),
                reason: None,
            };
            self.goal_override = "cancelled".to_owned();
        } else if end.error.is_none() && end.goal_status == GOAL_STATUS_COMPLETE {
            self.phase = "review_ready".to_owned();
            self.turn_outcome = ReasonixTurnOutcome {
                kind: "completed".to_owned(),
                reason: None,
            };
            self.final_readiness.ready_for_review = true;
        } else if end.error.is_none()
            && (end.goal_status.is_empty() || end.goal_status == GOAL_STATUS_STOPPED)
        {
            self.phase = "completed".to_owned();
            self.turn_outcome = ReasonixTurnOutcome {
                kind: "completed".to_owned(),
                reason: None,
            };
            self.final_readiness.ready_for_review = true;
        } else if end.goal_status == GOAL_STATUS_BLOCKED {
            self.phase = "paused".to_owned();
            self.turn_outcome = ReasonixTurnOutcome {
                kind: "paused".to_owned(),
                reason: Some("goal blocked".to_owned()),
            };
            event_name = "pause";
        } else if let Some(error) = &end.error {
            self.phase = "error".to_owned();
            self.turn_outcome = ReasonixTurnOutcome {
                kind: "error".to_owned(),
                reason: Some(clip_status_text(error, 2_048)),
            };
            self.goal_override = "failed".to_owned();
            event_name = "error";
        } else {
            self.phase = "paused".to_owned();
            self.turn_outcome = ReasonixTurnOutcome {
                kind: "paused".to_owned(),
                reason: Some("goal is not complete".to_owned()),
            };
            event_name = "pause";
        }
        self.sequence += 1;
        event_name
    }

    /// The telemetry's own view, before the session's fields are folded in.
    pub fn snapshot(&self) -> StatusTelemetrySnapshot {
        StatusTelemetrySnapshot {
            sequence: self.sequence,
            state: self.state.clone(),
            phase: self.phase.clone(),
            turn_outcome: self.turn_outcome.clone(),
            final_readiness: self.final_readiness.clone(),
            turn_usage: self.turn_usage.wire(),
            cumulative: self.cumulative.wire(),
            goal_override: self.goal_override.clone(),
        }
    }

    /// The persisted form a restarted process restores from
    /// (status.go:474-521).
    pub fn persisted(&self) -> PersistedStatusTelemetry {
        PersistedStatusTelemetry {
            sequence: self.sequence,
            state: self.state.clone(),
            phase: self.phase.clone(),
            turn_outcome: self.turn_outcome.clone(),
            final_readiness: self.final_readiness.clone(),
            turn_usage: persist_usage(&self.turn_usage),
            cumulative: persist_usage(&self.cumulative),
            goal_override: self.goal_override.clone(),
        }
    }

    /// Restores a telemetry from its persisted form. A restored process never
    /// owns the turn that wrote a running snapshot, so it publishes a terminal
    /// recovery state instead (status.go:499-521).
    pub fn restore(saved: &PersistedStatusTelemetry) -> Self {
        let mut telemetry = Self::new();
        telemetry.sequence = saved.sequence;
        telemetry.state = "idle".to_owned();
        telemetry.phase = normalize_persisted_phase(&saved.phase);
        telemetry.turn_outcome = saved.turn_outcome.clone();
        if telemetry.turn_outcome.kind.is_empty() {
            telemetry.turn_outcome.kind = "none".to_owned();
        }
        telemetry.final_readiness = saved.final_readiness.clone();
        telemetry.turn_usage = restore_usage(&saved.turn_usage);
        telemetry.cumulative = restore_usage(&saved.cumulative);
        telemetry.goal_override = saved.goal_override.clone();
        if saved.state == "running" {
            telemetry.sequence += 1;
            telemetry.phase = "recovery_paused".to_owned();
            telemetry.turn_outcome = ReasonixTurnOutcome {
                kind: "paused".to_owned(),
                reason: Some("previous turn interrupted".to_owned()),
            };
            telemetry.final_readiness.ready_for_review = false;
        }
        telemetry
    }
}

/// The telemetry's own view of one session (status.go:399-411).
#[derive(Debug, Clone, PartialEq)]
pub struct StatusTelemetrySnapshot {
    pub sequence: u64,
    pub state: String,
    pub phase: String,
    pub turn_outcome: ReasonixTurnOutcome,
    pub final_readiness: ReasonixFinalReadiness,
    pub turn_usage: crate::status::ReasonixUsage,
    pub cumulative: crate::status::ReasonixUsage,
    pub goal_override: String,
}

/// The persisted telemetry form (status.go:425-441).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct PersistedStatusTelemetry {
    pub sequence: u64,
    pub state: String,
    pub phase: String,
    #[serde(rename = "turnOutcome")]
    pub turn_outcome: ReasonixTurnOutcome,
    #[serde(rename = "finalReadiness")]
    pub final_readiness: ReasonixFinalReadiness,
    #[serde(rename = "turnUsage")]
    pub turn_usage: PersistedUsage,
    pub cumulative: PersistedUsage,
    #[serde(
        rename = "goalOverride",
        default,
        skip_serializing_if = "String::is_empty"
    )]
    pub goal_override: String,
}

/// The session fields the status snapshot folds in (status.go:700-785).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct StatusSession {
    pub session_id: String,
    pub model: String,
    pub effort: Option<String>,
    pub mode: String,
    pub work_mode: String,
    pub runtime_state: SessionRuntimeState,
    pub goal_status: String,
    pub goal_objective: String,
    pub goal_runtime: Option<ReasonixGoalRuntime>,
}

/// Folds the telemetry and the session fields into the recovery snapshot
/// (status.go:700-785).
pub fn assemble_status(
    session: &StatusSession,
    telemetry: &StatusTelemetry,
) -> ReasonixSessionStatus {
    let snapshot = telemetry.snapshot();
    let mut goal_status = normalize_goal_status(&session.goal_status).to_owned();
    if !snapshot.goal_override.is_empty() {
        goal_status = snapshot.goal_override.clone();
    }
    let goal_objective = clip_status_text(&session.goal_objective, 16_384);
    let goal_runtime = if goal_objective.is_empty() {
        None
    } else {
        session.goal_runtime.clone()
    };

    let mut runtime_state = session.runtime_state.clone();
    let work_mode = normalize_work_mode(&session.work_mode);
    if crate::status::is_light_runtime_profile(&work_mode) {
        runtime_state.planner_mode = "off".to_owned();
    } else if runtime_state.planner_mode != "off" {
        runtime_state.planner_mode = "on".to_owned();
    }
    if runtime_state.sandbox.write_roots.is_empty() {
        runtime_state.sandbox.write_roots = Vec::new();
    }
    let phase = if snapshot.phase.trim().is_empty() {
        "idle".to_owned()
    } else {
        snapshot.phase.clone()
    };

    ReasonixSessionStatus {
        schema_version: STATUS_SCHEMA_VERSION,
        sequence: snapshot.sequence,
        session_id: session.session_id.clone(),
        state: normalize_state(&snapshot.state).to_owned(),
        model: session.model.trim().to_owned(),
        effort: normalize_effort(session.effort.as_deref()),
        mode: session.mode.clone(),
        work_mode,
        planner_mode: runtime_state.planner_mode.clone(),
        goal: ReasonixStatusGoal {
            status: goal_status,
            objective: if goal_objective.is_empty() {
                None
            } else {
                Some(goal_objective)
            },
            runtime: goal_runtime,
        },
        phase,
        turn_outcome: snapshot.turn_outcome,
        final_readiness: snapshot.final_readiness,
        sandbox: runtime_state.sandbox,
        usage: crate::status::ReasonixStatusUsage {
            turn: snapshot.turn_usage,
            cumulative: snapshot.cumulative,
        },
    }
}

/// The status notification envelope (status.go:139-145, 761-772).
pub fn status_update(event: &str, status: &ReasonixSessionStatus) -> ReasonixStatusUpdate {
    ReasonixStatusUpdate {
        schema_version: STATUS_SCHEMA_VERSION,
        sequence: status.sequence,
        session_id: status.session_id.clone(),
        event: event.to_owned(),
        status: status.clone(),
    }
}

/// The `session/status` handler: the params address one live session
/// (status.go:700-712).
pub fn session_status(
    params: &SessionStatusParams,
    sessions: &dyn Fn(&str) -> Option<ReasonixSessionStatus>,
) -> Result<ReasonixSessionStatus, RpcError> {
    if params.session_id.trim().is_empty() {
        return Err(RpcError::invalid_params(format!(
            "{SESSION_STATUS}: missing sessionId"
        )));
    }
    sessions(&params.session_id).ok_or_else(|| {
        RpcError::invalid_params(format!(
            "{SESSION_STATUS}: unknown session {}",
            params.session_id
        ))
    })
}

/// Phase normalization: the event source wins over the text heuristic
/// (status.go:604-615).
pub fn normalize_status_phase(source: &str, text: &str) -> String {
    match source.trim() {
        "planner" => return "planning".to_owned(),
        "executor" => return "implementing".to_owned(),
        _ => {}
    }
    let lower = text.trim().to_ascii_lowercase();
    if lower.contains("planning") {
        "planning".to_owned()
    } else if lower.contains("executing") || lower.contains("implementing") {
        "implementing".to_owned()
    } else {
        "working".to_owned()
    }
}

/// Clips a status text to its budget (status.go:571-577). The reference
/// redacts secrets here; that redaction belongs to the runtime that owns the
/// secret store, so this layer only trims and clips.
pub fn clip_status_text(value: &str, limit: usize) -> String {
    let trimmed = value.trim();
    if trimmed.chars().count() <= limit {
        return trimmed.to_owned();
    }
    trimmed.chars().take(limit).collect()
}

/// Clips a list of risk texts (status.go:579-585).
pub fn redact_status_texts(values: &[String], limit: usize) -> Vec<String> {
    values
        .iter()
        .map(|value| clip_status_text(value, limit))
        .collect()
}

/// The phase vocabulary the snapshot accepts (status.go:604-615).
pub fn phase_vocabulary() -> [&'static str; 15] {
    PHASE_VOCABULARY
}

/// The usage update a finished turn publishes (usage_update.go:19-28).
pub fn usage_update(
    used: i64,
    size: i64,
    cumulative: &crate::status::ReasonixUsage,
) -> Option<SessionUpdate> {
    let cost = match (cumulative.estimated_cost, cumulative.currency.as_deref()) {
        (Some(amount), Some(currency)) if !currency.is_empty() => Some(crate::update::UsageCost {
            amount,
            currency: currency.to_owned(),
        }),
        _ => None,
    };
    crate::update::build_usage_update(used, size, cost)
}

/// The usage totals a session's turn carries, for callers that only need the
/// token half.
pub fn turn_totals(accumulator: &CostAccumulator) -> UsageTotals {
    accumulator.tokens.clone()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::status::ReasonixUsage;

    fn usage(prompt: i64) -> QuotedUsage {
        QuotedUsage::unpriced(UsageTotals {
            prompt_tokens: prompt,
            usage_source: "executor".to_owned(),
            ..Default::default()
        })
    }

    #[test]
    fn begin_turn_resets_the_turn_usage_and_the_outcome() {
        let mut telemetry = StatusTelemetry::new();
        telemetry.on_event(TelemetryEvent::Usage(usage(10)));
        telemetry.begin_turn();
        assert_eq!(telemetry.snapshot().turn_usage.prompt_tokens, 0);
        assert_eq!(telemetry.snapshot().cumulative.prompt_tokens, 10);
        assert_eq!(telemetry.snapshot().turn_outcome.kind, "none");
        assert_eq!(telemetry.snapshot().state, "running");
    }

    #[test]
    fn events_move_the_phase_and_publish_by_class() {
        let mut telemetry = StatusTelemetry::new();
        assert_eq!(
            telemetry.on_event(TelemetryEvent::Phase {
                source: "planner".to_owned(),
                text: String::new()
            }),
            Some("phase")
        );
        assert_eq!(telemetry.snapshot().phase, "planning");
        assert_eq!(
            telemetry.on_event(TelemetryEvent::ApprovalRequest),
            Some("phase")
        );
        assert_eq!(telemetry.snapshot().phase, "waiting_permission");
        assert_eq!(
            telemetry.on_event(TelemetryEvent::AskRequest),
            Some("phase")
        );
        assert_eq!(telemetry.snapshot().phase, "waiting_input");
        assert_eq!(telemetry.on_event(TelemetryEvent::ToolDispatch), None);
        assert_eq!(telemetry.snapshot().phase, "implementing");
    }

    #[test]
    fn finishing_a_turn_classifies_the_outcome_and_the_event_name() {
        let mut telemetry = StatusTelemetry::new();
        telemetry.begin_turn();
        let event = telemetry.finish_turn(&TurnEnd {
            error: None,
            cancelled: false,
            goal_status: String::new(),
            summary: "all good".to_owned(),
        });
        assert_eq!(event, "completion");
        assert_eq!(telemetry.snapshot().turn_outcome.kind, "completed");
        assert_eq!(telemetry.snapshot().phase, "completed");
        assert!(telemetry.snapshot().final_readiness.ready_for_review);

        let mut telemetry = StatusTelemetry::new();
        telemetry.begin_turn();
        assert_eq!(
            telemetry.finish_turn(&TurnEnd {
                error: Some("boom".to_owned()),
                cancelled: false,
                goal_status: String::new(),
                summary: String::new(),
            }),
            "error"
        );
        assert_eq!(telemetry.snapshot().turn_outcome.kind, "error");

        let mut telemetry = StatusTelemetry::new();
        telemetry.begin_turn();
        assert_eq!(
            telemetry.finish_turn(&TurnEnd {
                error: None,
                cancelled: true,
                goal_status: String::new(),
                summary: String::new(),
            }),
            "completion"
        );
        assert_eq!(telemetry.snapshot().turn_outcome.kind, "cancelled");
        assert_eq!(telemetry.snapshot().phase, "cancelled");
    }

    #[test]
    fn a_blocked_goal_pauses_the_turn() {
        let mut telemetry = StatusTelemetry::new();
        telemetry.begin_turn();
        assert_eq!(
            telemetry.finish_turn(&TurnEnd {
                error: None,
                cancelled: false,
                goal_status: GOAL_STATUS_BLOCKED.to_owned(),
                summary: String::new(),
            }),
            "pause"
        );
        assert_eq!(telemetry.snapshot().turn_outcome.kind, "paused");
        assert_eq!(
            telemetry.snapshot().turn_outcome.reason.as_deref(),
            Some("goal blocked")
        );
    }

    #[test]
    fn the_snapshot_folds_the_session_fields_in() {
        let mut telemetry = StatusTelemetry::new();
        telemetry.begin_turn();
        let session = StatusSession {
            session_id: "s1".to_owned(),
            model: " deepseek ".to_owned(),
            effort: None,
            mode: "normal".to_owned(),
            work_mode: "light".to_owned(),
            runtime_state: SessionRuntimeState::default(),
            goal_status: "running".to_owned(),
            goal_objective: "ship it".to_owned(),
            goal_runtime: None,
        };
        let status = assemble_status(&session, &telemetry);
        assert_eq!(status.schema_version, 1);
        assert_eq!(status.session_id, "s1");
        assert_eq!(status.model, "deepseek");
        assert_eq!(status.effort, "auto");
        assert_eq!(status.work_mode, "economy");
        assert_eq!(status.planner_mode, "off");
        assert_eq!(status.goal.status, "running");
        assert_eq!(status.goal.objective.as_deref(), Some("ship it"));
        assert_eq!(status.state, "running");
    }

    #[test]
    fn an_interrupted_turn_restores_as_recovery_paused() {
        let mut telemetry = StatusTelemetry::new();
        telemetry.begin_turn();
        let saved = telemetry.persisted();
        assert_eq!(saved.state, "running");

        let restored = StatusTelemetry::restore(&saved);
        assert_eq!(restored.snapshot().state, "idle");
        assert_eq!(restored.snapshot().phase, "recovery_paused");
        assert_eq!(restored.snapshot().turn_outcome.kind, "paused");
        assert_eq!(restored.sequence(), saved.sequence + 1);
    }

    #[test]
    fn the_status_handler_reports_an_unknown_session() {
        let sessions = |_: &str| None;
        let err = session_status(
            &SessionStatusParams {
                session_id: "s9".to_owned(),
            },
            &sessions,
        )
        .unwrap_err();
        assert_eq!(
            err.message,
            "_reasonix.io/session/status: unknown session s9"
        );
    }

    #[test]
    fn the_usage_update_carries_the_cost_only_when_it_exists() {
        let mut cumulative = ReasonixUsage::default();
        let SessionUpdate::Usage { cost, .. } = usage_update(10, 100, &cumulative).unwrap() else {
            panic!("usage update")
        };
        assert!(cost.is_none());

        cumulative.estimated_cost = Some(0.5);
        cumulative.currency = Some("USD".to_owned());
        let SessionUpdate::Usage { used, size, cost } = usage_update(10, 100, &cumulative).unwrap()
        else {
            panic!("usage update")
        };
        assert_eq!(used, 10);
        assert_eq!(size, 100);
        assert_eq!(cost.unwrap().currency, "USD");
    }
}
