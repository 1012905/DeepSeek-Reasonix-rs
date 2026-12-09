//! The persisted goal state: its JSON shape, the known-field set, and the
//! unknown-field round-trip (Go: `internal/session/control/goal.go`,
//! `goal_state_compat.go`, docs/contracts/session-format.md §20.5).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// The statuses a goal can stand at (Go: `GoalStatus*`).
pub const GOAL_STATUS_RUNNING: &str = "running";
pub const GOAL_STATUS_COMPLETE: &str = "complete";
pub const GOAL_STATUS_BLOCKED: &str = "blocked";
pub const GOAL_STATUS_STOPPED: &str = "stopped";

/// The research mode the sidecar always writes (Go: `GoalResearchOff`).
pub const GOAL_RESEARCH_OFF: i64 = 2;
/// The research mode a sidecar naming a retired archive carries.
pub const GOAL_RESEARCH_ON: i64 = 1;

/// The budget classes that survive as compatibility metadata only.
pub const BUDGET_CLASS_SIMPLE: &str = "simple";
pub const BUDGET_CLASS_WRITE: &str = "write";
pub const BUDGET_CLASS_RESEARCH: &str = "research";

/// The stop causes a safe pause carries. The legacy numeric ones are
/// migration-only: no current runtime writes them.
pub const STOP_CAUSE_BUDGET_TURNS: &str = "budget_turns";
pub const STOP_CAUSE_BUDGET_SPEND: &str = "budget_spend";
pub const STOP_CAUSE_BUDGET_TOKENS: &str = "budget_tokens";
pub const STOP_CAUSE_NO_PROGRESS: &str = "no_progress";
pub const STOP_CAUSE_GOAL_RUN_BUDGET: &str = "goal_run_budget";
pub const STOP_CAUSE_GOAL_STUCK: &str = "goal_stuck";
pub const STOP_CAUSE_EVALUATOR: &str = "evaluator_unavailable";
pub const STOP_CAUSE_MANUAL: &str = "manual";

/// The turn quota sentinel: a goal is not bounded by turns (Go:
/// `unlimitedGoalTurns`).
pub const UNLIMITED_GOAL_TURNS: i64 = -1;

/// The bound on the persisted novelty window.
pub const MAX_GOAL_PROGRESS_EVIDENCE: usize = 512;

/// One task-list entry as the goal sidecar carries it (Go:
/// `evidence.TodoItem`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GoalTodo {
    pub content: String,
    pub status: String,
    #[serde(
        rename = "activeForm",
        default,
        skip_serializing_if = "String::is_empty"
    )]
    pub active_form: String,
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub level: i64,
    #[serde(rename = "step_id", default, skip_serializing_if = "String::is_empty")]
    pub step_id: String,
}

fn is_zero_i64(value: &i64) -> bool {
    *value == 0
}

/// The serializable form of a running goal. New fields are safe-to-omit JSON:
/// old readers ignore them, and the restore path re-derives defaults when they
/// are missing.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GoalState {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub goal: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub status: String,
    #[serde(rename = "researchMode", default, skip_serializing_if = "is_zero_i64")]
    pub research_mode: i64,
    /// Read-only migration detection: a sidecar naming the retired research
    /// archive is rewritten as ordinary goal state. Never written.
    #[serde(
        rename = "autoResearchTaskID",
        default,
        skip_serializing_if = "String::is_empty"
    )]
    pub auto_research_task_id: String,
    #[serde(rename = "scopeID", default, skip_serializing_if = "String::is_empty")]
    pub scope_id: String,
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub turns: i64,
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub blocks: i64,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub block: String,
    #[serde(default, skip_serializing_if = "is_false")]
    pub strict: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub todos: Vec<GoalTodo>,
    #[serde(
        rename = "budgetClass",
        default,
        skip_serializing_if = "String::is_empty"
    )]
    pub budget_class: String,
    #[serde(rename = "turnsUsed", default, skip_serializing_if = "is_zero_i64")]
    pub turns_used: i64,
    #[serde(rename = "turnsLimit", default, skip_serializing_if = "is_zero_i64")]
    pub turns_limit: i64,
    #[serde(rename = "tokensUsed", default, skip_serializing_if = "is_zero_i64")]
    pub tokens_used: i64,
    #[serde(rename = "requestsUsed", default, skip_serializing_if = "is_zero_i64")]
    pub requests_used: i64,
    #[serde(
        rename = "workDurationMs",
        default,
        skip_serializing_if = "is_zero_i64"
    )]
    pub work_duration_ms: i64,
    #[serde(rename = "tokensLimit", default, skip_serializing_if = "is_zero_i64")]
    pub tokens_limit: i64,
    #[serde(
        rename = "noProgressTurns",
        default,
        skip_serializing_if = "is_zero_i64"
    )]
    pub no_progress_turns: i64,
    #[serde(
        rename = "noProgressLimit",
        default,
        skip_serializing_if = "is_zero_i64"
    )]
    pub no_progress_limit: i64,
    #[serde(
        rename = "lastContinuationReason",
        default,
        skip_serializing_if = "String::is_empty"
    )]
    pub last_continuation_reason: String,
    #[serde(
        rename = "lastEvaluatorReason",
        default,
        skip_serializing_if = "String::is_empty"
    )]
    pub last_evaluator_reason: String,
    #[serde(
        rename = "stopCause",
        default,
        skip_serializing_if = "String::is_empty"
    )]
    pub stop_cause: String,
    #[serde(
        rename = "budgetExtensions",
        default,
        skip_serializing_if = "is_zero_i64"
    )]
    pub budget_extensions: i64,
    #[serde(
        rename = "progressEvidence",
        default,
        skip_serializing_if = "Vec::is_empty"
    )]
    pub progress_evidence: Vec<String>,
}

fn is_false(value: &bool) -> bool {
    !*value
}

/// The fields the writer owns. `deliveryCheckpoint` is retired: it stays in
/// the known set so it is dropped on rewrite rather than preserved.
pub const GOAL_STATE_KNOWN_FIELDS: &[&str] = &[
    "goal",
    "status",
    "researchMode",
    "autoResearchTaskID",
    "scopeID",
    "deliveryCheckpoint",
    "turns",
    "blocks",
    "block",
    "strict",
    "todos",
    "budgetClass",
    "turnsUsed",
    "turnsLimit",
    "tokensUsed",
    "requestsUsed",
    "workDurationMs",
    "tokensLimit",
    "noProgressTurns",
    "noProgressLimit",
    "lastContinuationReason",
    "lastEvaluatorReason",
    "stopCause",
    "budgetExtensions",
    "progressEvidence",
];

/// The fields a newer peer wrote that this build does not know.
pub fn goal_state_unknown_fields(raw: &[u8]) -> BTreeMap<String, Value> {
    let mut fields: BTreeMap<String, Value> = match serde_json::from_slice(raw) {
        Ok(fields) => fields,
        Err(_) => return BTreeMap::new(),
    };
    fields.retain(|key, _| !GOAL_STATE_KNOWN_FIELDS.contains(&key.as_str()));
    fields
}

/// Marshals the state with the unknown fields merged back in. Known current
/// fields always win; a field a newer peer wrote survives the read-modify-
/// write.
pub fn marshal_goal_state(
    state: &GoalState,
    extra: &BTreeMap<String, Value>,
) -> Result<Vec<u8>, serde_json::Error> {
    let known = reasonix_contract::gojson::marshal(state)?;
    if extra.is_empty() {
        return Ok(known.into_bytes());
    }
    let mut merged: BTreeMap<String, Value> = serde_json::from_str(&known)?;
    for (key, value) in extra {
        if GOAL_STATE_KNOWN_FIELDS.contains(&key.as_str()) {
            continue;
        }
        merged.insert(key.clone(), value.clone());
    }
    Ok(reasonix_contract::gojson::marshal(&merged)?.into_bytes())
}

/// The budget class a legacy research mode implies.
pub fn budget_class_for_legacy_mode(research_mode: i64) -> String {
    if research_mode == GOAL_RESEARCH_ON {
        BUDGET_CLASS_RESEARCH.to_string()
    } else {
        String::new()
    }
}

/// The budget class the sidecar keeps. An unknown class is normalized rather
/// than trusted.
pub fn normalize_budget_class(goal: &str, class: &str, research_mode: i64) -> String {
    match class {
        BUDGET_CLASS_SIMPLE | BUDGET_CLASS_WRITE | BUDGET_CLASS_RESEARCH => {
            return class.to_string();
        }
        _ => {}
    }
    if goal.trim().is_empty() && research_mode != GOAL_RESEARCH_ON {
        return String::new();
    }
    budget_class_for_legacy_mode(research_mode)
}

/// Whether the sidecar carries state this build no longer enforces.
pub fn goal_state_needs_migration(state: &GoalState, normalized_budget_class: &str) -> bool {
    let expected_mode = if !state.auto_research_task_id.trim().is_empty() {
        GOAL_RESEARCH_ON
    } else {
        GOAL_RESEARCH_OFF
    };
    state.research_mode != expected_mode
        || (!state.budget_class.is_empty() && state.budget_class != normalized_budget_class)
        || (!state.goal.trim().is_empty() && state.turns_limit != UNLIMITED_GOAL_TURNS)
        || state.no_progress_limit != 0
        || state.budget_extensions != 0
}

/// The stop causes the removed gates produced. A goal paused by one of them
/// is resumed, because those gates are no longer enforced.
pub fn is_removed_goal_pause(stop_cause: &str) -> bool {
    matches!(
        stop_cause,
        STOP_CAUSE_BUDGET_TURNS
            | STOP_CAUSE_BUDGET_TOKENS
            | STOP_CAUSE_GOAL_RUN_BUDGET
            | STOP_CAUSE_GOAL_STUCK
            | STOP_CAUSE_NO_PROGRESS
    )
}

/// Bounds a recorded reason for storage and display (Go: `clipGoalReason`).
pub fn clip_goal_reason(reason: &str) -> String {
    let reason = reason.trim();
    let runes: Vec<char> = reason.chars().collect();
    if runes.len() > 400 {
        let mut clipped: String = runes[..400].iter().collect();
        clipped.push_str("...");
        return clipped;
    }
    reason.to_string()
}

/// Trims a blocked reason for display (Go: `cleanGoalBlockReason`).
pub fn clean_goal_block_reason(reason: &str) -> String {
    reason
        .trim()
        .trim_matches(|c: char| " \t\r\n:：,，.。;；!！?？-—_[]()（）".contains(c))
        .to_string()
}

/// Collapses whitespace and truncates a goal for one-line display (Go:
/// `ShortGoalForNotice`).
pub fn short_goal_for_notice(goal: &str) -> String {
    let collapsed = goal.split_whitespace().collect::<Vec<_>>().join(" ");
    let runes: Vec<char> = collapsed.chars().collect();
    if runes.len() > 160 {
        let mut clipped: String = runes[..160].iter().collect();
        clipped.push_str("...");
        return clipped;
    }
    collapsed
}

/// The update_goal prompt the goal loop continues with (Go:
/// `goalContinueTurn`).
pub const GOAL_CONTINUE_TURN: &str = "Continue pursuing the active goal under its task contract. Do the next useful work, then call update_goal with your disposition: continue (include the next concrete step in next_action), complete (only when fully done and verified), or blocked (when only the user can unblock).";

/// The notice a completed goal raises (Go: `goalCompleteNotice`).
pub const GOAL_COMPLETE_NOTICE: &str = "goal complete";
