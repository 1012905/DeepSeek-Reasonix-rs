//! Sub-agent records: the sidecar that describes one persisted sub-agent
//! transcript (Go: `internal/state/sessionstore/subagent_records.go`,
//! docs/contracts/session-format.md 20.7).

use std::path::{Path, PathBuf};

use serde::{Deserialize, Deserializer, Serialize};
use sha2::Digest;

use crate::sessionstore::eventlog::record::{CreatedAt, deserialize_created_at};

/// The layout a session's sub-agent records live in.
pub const SUBAGENTS_DIR: &str = "subagents";

/// The suffix of the metadata sidecar of one sub-agent record.
pub const SUBAGENT_META_SUFFIX: &str = ".meta.json";

/// The suffix of the transcript of one sub-agent record.
pub const SUBAGENT_TRANSCRIPT_SUFFIX: &str = ".jsonl";

/// How a persisted sub-agent run stands (Go: `SubagentStatus`).
///
/// The wire form is a plain string, so a status this build does not name
/// decodes to [`SubagentStatus::Other`] rather than failing the record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SubagentStatus {
    Running,
    Completed,
    Failed,
    /// A run the caller stopped: a cancelled context or an expired deadline.
    /// It is not failed — nothing about the work went wrong.
    Cancelled,
    Interrupted,
    /// A status written by another build.
    Other(String),
}

impl SubagentStatus {
    /// The wire name of the status.
    pub fn as_str(&self) -> &str {
        match self {
            SubagentStatus::Running => "running",
            SubagentStatus::Completed => "completed",
            SubagentStatus::Failed => "failed",
            SubagentStatus::Cancelled => "cancelled",
            SubagentStatus::Interrupted => "interrupted",
            SubagentStatus::Other(name) => name,
        }
    }
}

impl Default for SubagentStatus {
    fn default() -> Self {
        SubagentStatus::Other(String::new())
    }
}

impl Serialize for SubagentStatus {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for SubagentStatus {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let raw = Option::<String>::deserialize(deserializer)?.unwrap_or_default();
        Ok(match raw.as_str() {
            "running" => SubagentStatus::Running,
            "completed" => SubagentStatus::Completed,
            "failed" => SubagentStatus::Failed,
            "cancelled" => SubagentStatus::Cancelled,
            "interrupted" => SubagentStatus::Interrupted,
            other => SubagentStatus::Other(other.to_string()),
        })
    }
}

/// The terminal reasons a status refines (Go: `TerminalCancelled`,
/// `TerminalDeadline`).
pub const TERMINAL_CANCELLED: &str = "cancel";
pub const TERMINAL_DEADLINE: &str = "deadline";

/// The sidecar of a persisted sub-agent transcript. It captures the execution
/// identity that must stay stable for continuation and fork.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubagentMeta {
    #[serde(rename = "ref", default)]
    pub r#ref: String,
    #[serde(
        rename = "createdAt",
        default,
        deserialize_with = "deserialize_created_at"
    )]
    pub created_at: CreatedAt,
    #[serde(
        rename = "updatedAt",
        default,
        deserialize_with = "deserialize_created_at"
    )]
    pub updated_at: CreatedAt,
    #[serde(default)]
    pub status: SubagentStatus,
    #[serde(
        rename = "terminalReason",
        default,
        skip_serializing_if = "String::is_empty"
    )]
    pub terminal_reason: String,
    /// `task` or `skill`.
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub name: String,
    /// Which execution this transcript belongs to — a different question from
    /// `parent_tool_call_id`, which names the provider-visible call it
    /// descends from.
    #[serde(
        rename = "executionId",
        default,
        skip_serializing_if = "String::is_empty"
    )]
    pub execution_id: String,
    #[serde(rename = "workspaceRoot", default)]
    pub workspace_root: String,
    #[serde(
        rename = "parentSession",
        default,
        skip_serializing_if = "String::is_empty"
    )]
    pub parent_session: String,
    #[serde(
        rename = "parentToolCallId",
        default,
        skip_serializing_if = "String::is_empty"
    )]
    pub parent_tool_call_id: String,
    #[serde(
        rename = "parentTurn",
        default,
        skip_serializing_if = "String::is_empty"
    )]
    pub parent_turn: String,
    #[serde(
        rename = "forkedFrom",
        default,
        skip_serializing_if = "String::is_empty"
    )]
    pub forked_from: String,
    #[serde(rename = "systemPromptHash", default)]
    pub system_prompt_hash: String,
    #[serde(rename = "toolScope", default)]
    pub tool_scope: Vec<String>,
    #[serde(rename = "toolSchemaHash", default)]
    pub tool_schema_hash: String,
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub effort: String,
    /// What context this run was given; `capsule_hash` is its stable identity
    /// for comparing two runs.
    #[serde(default)]
    pub capsule: ContextCapsule,
    #[serde(rename = "capsuleHash", default)]
    pub capsule_hash: String,
}

/// What a child received from its parent, item by item. Children are isolated
/// by construction, so every field is false unless the caller asked for it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct InheritedContext {
    #[serde(rename = "standingInstructions")]
    pub standing_instructions: bool,
    pub memory: bool,
    #[serde(rename = "parentConversation")]
    pub parent_conversation: bool,
    pub goal: bool,
    #[serde(rename = "plannerOutput")]
    pub planner_output: bool,
    /// The dependencies whose answers opened this run. `None` means none; an
    /// empty list is a legacy record that knew there were sources without
    /// naming them.
    #[serde(rename = "upstreamFrom")]
    pub upstream_from: Option<Vec<String>>,
}

impl InheritedContext {
    /// Whether a dependency's answer opened this run.
    pub fn has_upstream(&self) -> bool {
        self.upstream_from.is_some()
    }
}

impl<'de> Deserialize<'de> for InheritedContext {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        #[derive(Deserialize)]
        struct Plain {
            #[serde(rename = "standingInstructions", default)]
            standing_instructions: bool,
            #[serde(default)]
            memory: bool,
            #[serde(rename = "parentConversation", default)]
            parent_conversation: bool,
            #[serde(default)]
            goal: bool,
            #[serde(rename = "plannerOutput", default)]
            planner_output: bool,
            #[serde(rename = "upstreamFrom", default)]
            upstream_from: Option<Vec<String>>,
        }
        #[derive(Deserialize)]
        struct Raw {
            #[serde(flatten)]
            plain: Plain,
            /// The flag a record written before the sources were named carried.
            #[serde(default)]
            upstream: bool,
        }
        let raw = Raw::deserialize(deserializer)?;
        let mut context = InheritedContext {
            standing_instructions: raw.plain.standing_instructions,
            memory: raw.plain.memory,
            parent_conversation: raw.plain.parent_conversation,
            goal: raw.plain.goal,
            planner_output: raw.plain.planner_output,
            upstream_from: raw.plain.upstream_from,
        };
        // A record written while the field was a flag proves a dependency
        // opened the run without saying which, so it decodes to a
        // named-nothing list rather than to none.
        if raw.upstream && context.upstream_from.is_none() {
            context.upstream_from = Some(Vec::new());
        }
        Ok(context)
    }
}

/// The immutable manifest of what one child run was actually given. It holds
/// references and digests, never copied parent context.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContextCapsule {
    #[serde(
        rename = "workspaceRoot",
        default,
        skip_serializing_if = "String::is_empty"
    )]
    pub workspace_root: String,
    #[serde(rename = "systemPromptSource", default)]
    pub system_prompt_source: String,
    #[serde(rename = "systemPromptHash", default)]
    pub system_prompt_hash: String,
    #[serde(rename = "toolScope", default, skip_serializing_if = "Vec::is_empty")]
    pub tool_scope: Vec<String>,
    #[serde(
        rename = "toolSchemaHash",
        default,
        skip_serializing_if = "String::is_empty"
    )]
    pub tool_schema_hash: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub model: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub effort: String,
    #[serde(
        rename = "parentSession",
        default,
        skip_serializing_if = "String::is_empty"
    )]
    pub parent_session: String,
    #[serde(
        rename = "parentToolCallId",
        default,
        skip_serializing_if = "String::is_empty"
    )]
    pub parent_tool_call_id: String,
    #[serde(
        rename = "resumedFrom",
        default,
        skip_serializing_if = "String::is_empty"
    )]
    pub resumed_from: String,
    #[serde(default)]
    pub inherited: InheritedContext,
}

impl ContextCapsule {
    /// The stable identity of a capsule: two children with the same hash saw
    /// the same context.
    pub fn hash(&self) -> String {
        let encoded = match reasonix_contract::gojson::marshal(self) {
            Ok(encoded) => encoded,
            Err(_) => return String::new(),
        };
        let digest = sha2::Sha256::digest(encoded.as_bytes());
        digest.iter().map(|byte| format!("{byte:02x}")).collect()
    }
}

/// A persisted sub-agent transcript and its metadata pair, owned by a parent
/// session. One file may be missing after a crash.
#[derive(Debug, Clone)]
pub struct SubagentArtifact {
    pub r#ref: String,
    pub session_path: PathBuf,
    pub meta_path: PathBuf,
    pub meta: SubagentMeta,
}

/// The directory one session's sub-agent records live in.
pub fn subagents_dir(session_dir: &Path) -> PathBuf {
    session_dir.join(SUBAGENTS_DIR)
}

/// Whether a reference names a sub-agent record: the `sa_` prefix and
/// `[A-Za-z0-9_-]` only.
pub fn valid_subagent_ref(r#ref: &str) -> bool {
    if !r#ref.starts_with("sa_") {
        return false;
    }
    r#ref
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

/// The persisted sub-agent artifacts whose metadata declares the given parent
/// session owner. Storage errors are returned; an undecodable metadata file is
/// skipped, because one damaged record must not hide the others.
pub fn list_subagents_by_parent(
    session_dir: &Path,
    parent_session: &str,
) -> Result<Vec<SubagentArtifact>, std::io::Error> {
    let parent_session = parent_session.trim();
    if session_dir.as_os_str().is_empty() || parent_session.is_empty() {
        return Ok(Vec::new());
    }
    let dir = subagents_dir(session_dir);
    let entries = match std::fs::read_dir(&dir) {
        Ok(entries) => entries,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(err) => return Err(err),
    };
    let mut out = Vec::new();
    for entry in entries {
        let entry = match entry {
            Ok(entry) => entry,
            Err(_) => continue,
        };
        let name = entry.file_name().to_string_lossy().into_owned();
        if entry.file_type().map(|kind| kind.is_dir()).unwrap_or(false) {
            continue;
        }
        let Some(r#ref) = name.strip_suffix(SUBAGENT_META_SUFFIX) else {
            continue;
        };
        if !valid_subagent_ref(r#ref) {
            continue;
        }
        let meta_path = dir.join(&name);
        let data = std::fs::read(&meta_path)?;
        let text = reasonix_core::fileencoding::decode_to_utf8(&data);
        let meta: SubagentMeta = match serde_json::from_slice(&text) {
            Ok(meta) => meta,
            Err(_) => continue,
        };
        if meta.parent_session.trim() != parent_session {
            continue;
        }
        out.push(SubagentArtifact {
            r#ref: r#ref.to_string(),
            session_path: dir.join(format!("{}{SUBAGENT_TRANSCRIPT_SUFFIX}", r#ref)),
            meta_path,
            meta,
        });
    }
    Ok(out)
}

#[cfg(test)]
#[path = "subagent_records/tests.rs"]
mod tests;
