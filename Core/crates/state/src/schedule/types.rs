//! The manifest record types, their frozen wire names, and the store's limits.

use chrono::{DateTime, Utc};
use reasonix_contract::go_struct;
use reasonix_contract::gojson::{is_zero_bool, is_zero_i64};
use serde::{Deserialize, Deserializer};

use super::wire::{
    PauseReason, RunState, Status, TriggerKind, deserialize_time, is_zero_time, serialize_time,
    zero_time,
};

/// Go `schedule.SchemaVersion`: the manifest layout this build writes.
pub const SCHEMA_VERSION: i64 = 1;

/// Go `schedule.MaxPromptBytes`.
pub const MAX_PROMPT_BYTES: usize = 8 << 10;
/// Go `schedule.MaxLabelRunes`.
pub const MAX_LABEL_RUNES: usize = 48;
/// Go `schedule.MaxRuns`.
pub const MAX_RUNS: usize = 500;
/// Go `schedule.MaxManifest`.
pub const MAX_MANIFEST_BYTES: usize = 8 << 20;

/// Go `schedule.Manifest.schedule`: the index of one stored schedule.
pub fn schedule_index(m: &Manifest, id: &str) -> Option<usize> {
    m.schedules.iter().position(|sc| sc.id == id)
}

/// Go `schedule.Manifest.run`: the index of one stored run record.
pub fn run_index(m: &Manifest, trigger_id: &str) -> Option<usize> {
    m.runs.iter().position(|r| r.trigger_id == trigger_id)
}

/// Accepts the Go forms of an array field: a missing key or `null` is empty.
fn decode_vec<'de, D, T>(deserializer: D) -> Result<Vec<T>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    Ok(Option::<Vec<T>>::deserialize(deserializer)?.unwrap_or_default())
}

go_struct! {
    /// Go `schedule.Trigger`.
    pub struct Trigger: TriggerWire {
        #[serde(rename = "kind", default)]
        pub kind: TriggerKind,
        #[serde(rename = "at", default = "zero_time", deserialize_with = "deserialize_time", serialize_with = "serialize_time", skip_serializing_if = "is_zero_time")]
        pub at: DateTime<Utc>,
        #[serde(rename = "everySec", default, skip_serializing_if = "is_zero_i64")]
        pub every_sec: i64,
        #[serde(rename = "anchor", default = "zero_time", deserialize_with = "deserialize_time", serialize_with = "serialize_time", skip_serializing_if = "is_zero_time")]
        pub anchor: DateTime<Utc>,
    }
}

go_struct! {
    /// Go `schedule.Target`.
    pub struct Target: TargetWire {
        #[serde(rename = "workspace", default)]
        pub workspace: String,
    }
}

go_struct! {
    /// Go `schedule.Model`.
    pub struct Model: ModelWire {
        #[serde(rename = "provider", default)]
        pub provider: String,
        #[serde(rename = "model", default)]
        pub model: String,
        #[serde(rename = "effort", default, skip_serializing_if = "String::is_empty")]
        pub effort: String,
    }
}

go_struct! {
    /// Go `schedule.Grant`: absence is the deny, so no field opens a network,
    /// MCP, subagent or memory-write path.
    pub struct Grant: GrantWire {
        #[serde(rename = "tools", default, deserialize_with = "decode_vec", skip_serializing_if = "Vec::is_empty")]
        pub tools: Vec<String>,
        #[serde(rename = "readOnlyBash", default, skip_serializing_if = "is_zero_bool")]
        pub read_only_bash: bool,
        #[serde(rename = "readRoots", default, deserialize_with = "decode_vec", skip_serializing_if = "Vec::is_empty")]
        pub read_roots: Vec<String>,
    }
}

go_struct! {
    /// Go `schedule.Budget`.
    #[derive(PartialEq, Eq)]
    pub struct Budget: BudgetWire {
        #[serde(rename = "perRunTokens", default)]
        pub per_run_tokens: i64,
        #[serde(rename = "perRunWallSec", default)]
        pub per_run_wall_sec: i64,
        #[serde(rename = "perRunSteps", default)]
        pub per_run_steps: i64,
        #[serde(rename = "maxRunsPerDay", default)]
        pub max_runs_per_day: i64,
        #[serde(rename = "lifetimeTokens", default)]
        pub lifetime_tokens: i64,
    }
}

go_struct! {
    /// Go `schedule.Confirmation`.
    pub struct Confirmation: ConfirmationWire {
        #[serde(rename = "at", default = "zero_time", deserialize_with = "deserialize_time", serialize_with = "serialize_time")]
        pub at: DateTime<Utc>,
        #[serde(rename = "by", default)]
        pub by: String,
        #[serde(rename = "via", default, skip_serializing_if = "String::is_empty")]
        pub via: String,
        #[serde(rename = "digest", default)]
        pub digest: String,
    }
}

go_struct! {
    /// Go `schedule.Schedule`.
    pub struct Schedule: ScheduleWire {
        #[serde(rename = "id", default)]
        pub id: String,
        #[serde(rename = "label", default, skip_serializing_if = "String::is_empty")]
        pub label: String,
        #[serde(rename = "trigger", default)]
        pub trigger: Trigger,
        #[serde(rename = "target", default)]
        pub target: Target,
        #[serde(rename = "prompt", default)]
        pub prompt: String,
        #[serde(rename = "model", default)]
        pub model: Model,
        #[serde(rename = "grant", default)]
        pub grant: Grant,
        #[serde(rename = "budget", default)]
        pub budget: Budget,
        #[serde(rename = "confirmed", default)]
        pub confirmed: Confirmation,
        #[serde(rename = "status", default)]
        pub status: Status,
        #[serde(rename = "pausedReason", default, skip_serializing_if = "PauseReason::is_empty")]
        pub paused_reason: PauseReason,
        #[serde(rename = "consecutiveFailures", default, skip_serializing_if = "is_zero_i64")]
        pub consecutive_failures: i64,
        #[serde(rename = "spentLifetimeTokens", default, skip_serializing_if = "is_zero_i64")]
        pub spent_lifetime_tokens: i64,
        #[serde(rename = "createdAt", default = "zero_time", deserialize_with = "deserialize_time", serialize_with = "serialize_time")]
        pub created_at: DateTime<Utc>,
        #[serde(rename = "expiresAt", default = "zero_time", deserialize_with = "deserialize_time", serialize_with = "serialize_time")]
        pub expires_at: DateTime<Utc>,
        #[serde(rename = "updatedAt", default = "zero_time", deserialize_with = "deserialize_time", serialize_with = "serialize_time")]
        pub updated_at: DateTime<Utc>,
    }
}

go_struct! {
    /// Go `schedule.Run`: one claimed slot. `charged` is the reservation (the
    /// full per-run cap) from the claim until settlement, then the settled figure.
    pub struct Run: RunWire {
        #[serde(rename = "triggerId", default)]
        pub trigger_id: String,
        #[serde(rename = "scheduleId", default)]
        pub schedule_id: String,
        #[serde(rename = "slotAt", default = "zero_time", deserialize_with = "deserialize_time", serialize_with = "serialize_time")]
        pub slot_at: DateTime<Utc>,
        #[serde(rename = "claimedAt", default = "zero_time", deserialize_with = "deserialize_time", serialize_with = "serialize_time")]
        pub claimed_at: DateTime<Utc>,
        #[serde(rename = "endedAt", default = "zero_time", deserialize_with = "deserialize_time", serialize_with = "serialize_time", skip_serializing_if = "is_zero_time")]
        pub ended_at: DateTime<Utc>,
        #[serde(rename = "state", default)]
        pub state: RunState,
        #[serde(rename = "skipReason", default, skip_serializing_if = "String::is_empty")]
        pub skip_reason: String,
        #[serde(rename = "observedTokens", default, skip_serializing_if = "is_zero_i64")]
        pub observed: i64,
        #[serde(rename = "chargedTokens", default)]
        pub charged: i64,
        #[serde(rename = "perRunCap", default)]
        pub per_run_cap: i64,
        #[serde(rename = "startHash", default, skip_serializing_if = "String::is_empty")]
        pub start_hash: String,
        #[serde(rename = "started", default, skip_serializing_if = "is_zero_bool")]
        pub started: bool,
    }
}

impl Run {
    /// Go `Run.inFlight`.
    pub fn in_flight(&self) -> bool {
        self.state == RunState::CLAIMED || self.state == RunState::RUNNING
    }
}

go_struct! {
    /// Go `schedule.Manifest`: the one machine-wide record of schedules and runs.
    pub struct Manifest: ManifestWire {
        #[serde(rename = "schemaVersion", default)]
        pub schema_version: i64,
        #[serde(rename = "revision", default)]
        pub revision: i64,
        #[serde(rename = "pausedAll", default, skip_serializing_if = "is_zero_bool")]
        pub paused_all: bool,
        #[serde(rename = "pausedReason", default, skip_serializing_if = "PauseReason::is_empty")]
        pub paused_reason: PauseReason,
        #[serde(rename = "schedules", default, deserialize_with = "decode_vec")]
        pub schedules: Vec<Schedule>,
        #[serde(rename = "runs", default, deserialize_with = "decode_vec")]
        pub runs: Vec<Run>,
    }
}
