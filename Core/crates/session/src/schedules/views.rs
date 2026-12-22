//! The read-only views the `/schedules` board renders (Go
//! `internal/session/control/schedules.go` view types). Every view is a
//! projection of `state::schedule` canonical state; none reweights or
//! restates it.

use chrono::{DateTime, TimeZone, Utc};
use serde::Serialize;

use reasonix_state::schedule::{Run, RunResult, Schedule};

use reasonix_agent::schedule::Draft;

/// What a person picked in a frontend (Go `control.ScheduleDraft`). Exactly
/// one of `every_sec` and `at_unix` is set.
#[derive(Debug, Clone, Default, serde::Deserialize, serde::Serialize)]
pub struct ScheduleDraft {
    #[serde(rename = "label", default)]
    pub label: String,
    #[serde(rename = "everySec", default, skip_serializing_if = "is_zero")]
    pub every_sec: i64,
    #[serde(rename = "atUnix", default, skip_serializing_if = "is_zero")]
    pub at_unix: i64,
    #[serde(rename = "workspace", default)]
    pub workspace: String,
    #[serde(rename = "prompt", default)]
    pub prompt: String,
    /// A provider/model reference; empty is the default model.
    #[serde(rename = "model", default, skip_serializing_if = "String::is_empty")]
    pub model: String,
}

fn is_zero(v: &i64) -> bool {
    *v == 0
}

fn unix(value: DateTime<Utc>) -> i64 {
    value.timestamp()
}

/// One stored schedule (Go `control.ScheduleView`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScheduleView {
    pub id: String,
    pub label: String,
    pub status: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub paused_reason: String,
    #[serde(skip_serializing_if = "is_zero")]
    pub every_sec: i64,
    #[serde(skip_serializing_if = "is_zero")]
    pub at_unix: i64,
    pub workspace: String,
    pub model: String,
    pub prompt: String,
    pub per_run_tokens: i64,
    pub lifetime_tokens: i64,
    pub spent_lifetime_tokens: i64,
    #[serde(skip_serializing_if = "is_zero")]
    pub consecutive_failures: i64,
    pub expires_at_unix: i64,
}

/// One run record (Go `control.ScheduleRunView`): a claimed slot, or one
/// skipped on purpose.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScheduleRunView {
    pub trigger_id: String,
    pub schedule_id: String,
    pub slot_unix: i64,
    pub state: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub skip_reason: String,
    #[serde(rename = "chargedTokens")]
    pub charged_tokens: i64,
    #[serde(skip_serializing_if = "is_zero")]
    pub ended_unix: i64,
}

/// The part of the policy a frontend states to the person (Go
/// `control.SchedulePolicyView`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SchedulePolicyView {
    pub min_interval_minutes: i64,
    pub max_schedules: i64,
    pub global_tokens_day: i64,
    pub expiry_days: i64,
}

/// One trusted project a schedule can read (Go `control.ScheduleFolder`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScheduleFolder {
    pub path: String,
    pub name: String,
}

/// The open project a schedule cannot read yet (Go `control.ScheduleCurrent`).
/// Trust is the recorded answer: empty when undecided, `"declined"` after a
/// refusal.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScheduleCurrent {
    pub path: String,
    pub name: String,
    pub trust: String,
    pub trustable: bool,
}

/// Everything the list shows (Go `control.ScheduleBoard`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScheduleBoard {
    pub paused_all: bool,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub paused_reason: String,
    pub schedules: Vec<ScheduleView>,
    pub runs: Vec<ScheduleRunView>,
    pub policy: SchedulePolicyView,
    pub folders: Vec<ScheduleFolder>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub current: Option<ScheduleCurrent>,
}

/// What a person confirms, with the token that proves a creation is the one
/// they were shown (Go `control.SchedulePreview`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SchedulePreview {
    pub first_run_unix: i64,
    pub workspace: String,
    pub model: String,
    pub prompt: String,
    pub per_run_tokens: i64,
    pub per_run_steps: i64,
    pub per_run_wall_sec: i64,
    pub per_day_max: i64,
    #[serde(rename = "lifetime")]
    pub lifetime_tokens: i64,
    pub expires_at_unix: i64,
    pub confirm: String,
}

/// Something a run parked for a person (Go `control.SchedulePendingView`).
/// Detail is the model's own wording and is untrusted.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SchedulePendingView {
    pub kind: String,
    pub summary: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub detail: String,
}

/// What a finished run left (Go `control.ScheduleResultView`). The report is
/// model text: a frontend labels it and renders it without loading remote
/// content.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScheduleResultView {
    pub trigger_id: String,
    pub report: String,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub report_truncated: bool,
    pub pending: Vec<SchedulePendingView>,
    #[serde(skip_serializing_if = "is_zero_usize")]
    pub pending_dropped: usize,
    pub enforcement: String,
    pub recorded_unix: i64,
}

fn is_zero_usize(v: &usize) -> bool {
    *v == 0
}

/// Go `control.scheduleView`.
pub fn schedule_view(s: &Schedule) -> ScheduleView {
    let mut v = ScheduleView {
        id: s.id.clone(),
        label: s.label.clone(),
        status: s.status.as_str().to_string(),
        paused_reason: s.paused_reason.as_str().to_string(),
        every_sec: 0,
        at_unix: 0,
        workspace: s.target.workspace.clone(),
        model: format!("{}/{}", s.model.provider, s.model.model),
        prompt: s.prompt.clone(),
        per_run_tokens: s.budget.per_run_tokens,
        lifetime_tokens: s.budget.lifetime_tokens,
        spent_lifetime_tokens: s.spent_lifetime_tokens,
        consecutive_failures: s.consecutive_failures,
        expires_at_unix: unix(s.expires_at),
    };
    if s.trigger.kind == reasonix_state::schedule::TriggerKind::EVERY {
        v.every_sec = s.trigger.every_sec;
    } else {
        v.at_unix = unix(s.trigger.at);
    }
    v
}

/// Go `control.scheduleRunView`.
pub fn schedule_run_view(r: &Run) -> ScheduleRunView {
    ScheduleRunView {
        trigger_id: r.trigger_id.clone(),
        schedule_id: r.schedule_id.clone(),
        slot_unix: unix(r.slot_at),
        state: r.state.as_str().to_string(),
        skip_reason: r.skip_reason.clone(),
        charged_tokens: r.charged,
        ended_unix: if r.ended_at == zero_time() {
            0
        } else {
            unix(r.ended_at)
        },
    }
}

/// Go `control.ScheduleResult`'s view builder.
pub fn schedule_result_view(r: &RunResult) -> ScheduleResultView {
    ScheduleResultView {
        trigger_id: r.trigger_id.clone(),
        report: r.report.clone(),
        report_truncated: r.report_truncated,
        pending: r
            .pending
            .iter()
            .map(|p| SchedulePendingView {
                kind: p.kind.clone(),
                summary: p.summary.clone(),
                detail: p.detail.clone(),
            })
            .collect(),
        pending_dropped: r.pending_dropped,
        enforcement: r.posture.enforcement.clone(),
        recorded_unix: unix(r.recorded_at),
    }
}

/// Go `ScheduleDraft.draft()`: the board's wire draft as the agent's draft.
pub fn to_draft(d: &ScheduleDraft) -> Draft {
    Draft {
        label: d.label.clone(),
        every_sec: d.every_sec,
        at: if d.at_unix > 0 {
            DateTime::from_timestamp(d.at_unix, 0).unwrap_or_else(zero_time)
        } else {
            zero_time()
        },
        workspace: d.workspace.clone(),
        prompt: d.prompt.clone(),
        model: d.model.clone(),
    }
}

/// Go's `time.Time{}`: the unset spelling shared with the agent's draft.
pub(crate) fn zero_time() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(1, 1, 1, 0, 0, 0)
        .single()
        .expect("the Go zero time is representable")
}
