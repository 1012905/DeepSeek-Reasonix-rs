//! Wire DTOs for the hub read side (OPT-018): every shape the hub answers
//! with is declared here and nowhere else, so serve serializes the same
//! structs the read model builds.
//!
//! Field names and optionality follow the Go `encoding/json` tags they are
//! frozen from: `SessionRow` is http.md §7's `/sessions` entry
//! (serve sessions_list.go), `WorkspaceNode` is serve hub_tree_types.go's
//! `treeWorkspace`, `RuntimeSummary` is serve hub_contract.go's
//! `RuntimeView`.

use chrono::{DateTime, FixedOffset, SecondsFormat, TimeZone, Timelike, Utc};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::fmt;
use std::time::SystemTime;

/// Go `time.Time` JSON: RFC3339 with every trailing fractional zero
/// trimmed (`0.5s` renders `.5`, not `.500`) and the zero time rendered
/// `0001-01-01T00:00:00Z`. Same grammar as reasonix-state's event-log
/// record stamps.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Timestamp(DateTime<FixedOffset>);

impl Timestamp {
    /// The Go zero time (Go: `time.Time{}`).
    pub fn zero() -> Self {
        let tz = FixedOffset::east_opt(0).expect("UTC offset is representable");
        let epoch = tz
            .with_ymd_and_hms(1, 1, 1, 0, 0, 0)
            .single()
            .expect("year 1 with a zero offset is representable");
        Self(epoch)
    }

    /// Wraps a wall-clock instant (Go: a `time.Time` value).
    pub fn from_datetime(at: DateTime<FixedOffset>) -> Self {
        Self(at)
    }

    /// The instant a file's metadata reports (Go: `info.ModTime()`).
    pub fn from_system_time(at: SystemTime) -> Self {
        Self(DateTime::<Utc>::from(at).fixed_offset())
    }

    /// The underlying instant.
    pub fn get(self) -> DateTime<FixedOffset> {
        self.0
    }

    /// Whether this is the Go zero time (Go: `t.IsZero()`).
    pub fn is_zero(&self) -> bool {
        self.0 == Self::zero().0
    }

    /// Go `t.UnixNano()`.
    pub fn unix_nanos(self) -> i64 {
        self.0
            .timestamp()
            .wrapping_mul(1_000_000_000)
            .wrapping_add(i64::from(self.0.nanosecond()))
    }
}

impl Default for Timestamp {
    fn default() -> Self {
        Self::zero()
    }
}

impl fmt::Display for Timestamp {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&render_go_time(self.0))
    }
}

impl Serialize for Timestamp {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&render_go_time(self.0))
    }
}

impl<'de> Deserialize<'de> for Timestamp {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        if text.trim().is_empty() {
            return Ok(Self::zero());
        }
        DateTime::parse_from_rfc3339(&text)
            .map(Self)
            .map_err(serde::de::Error::custom)
    }
}

/// Renders `at` the way Go `encoding/json` renders a `time.Time`:
/// whole seconds, plus a trimmed fraction only when nanos are nonzero.
fn render_go_time(at: DateTime<FixedOffset>) -> String {
    let secs = at.to_rfc3339_opts(SecondsFormat::Secs, true);
    let nanos = at.nanosecond() % 1_000_000_000;
    if nanos == 0 {
        return secs;
    }
    let mut frac = format!("{nanos:09}");
    while frac.ends_with('0') {
        frac.pop();
    }
    // Splice ".frac" in front of the zone designator ("Z" is 1 char, a
    // numeric offset like +05:30 is 6).
    let zone_len = if secs.ends_with('Z') { 1 } else { 6 };
    let split = secs.len() - zone_len;
    let mut out = String::with_capacity(secs.len() + frac.len() + 1);
    out.push_str(&secs[..split]);
    out.push('.');
    out.push_str(&frac);
    out.push_str(&secs[split..]);
    out
}

/// One row of `GET /sessions` (http.md §7): `{name, path, title?, turns?,
/// current?, unread?, modified}` — the `?` fields are omitted when empty
/// exactly as Go's `omitempty` tags omit them.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SessionRow {
    pub name: String,
    pub path: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub title: String,
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub turns: i64,
    #[serde(default, skip_serializing_if = "is_false")]
    pub current: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub unread: bool,
    pub modified: Timestamp,
}

/// One folder of `GET /tree` (serve hub_tree_types.go `treeWorkspace`).
/// The progressive-listing fields (`listingState`, `countsComplete`, ...)
/// stay unlisted until that machine migrates; they are `omitempty` on the
/// wire, so their absence is shape-compatible.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceNode {
    pub root: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub workspace_roots: Vec<String>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub isolated: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub missing: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub open: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub remembered: bool,
    pub total: i64,
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub archived: i64,
    pub remaining: i64,
    pub sessions: Vec<SessionRow>,
}

/// The whole `GET /tree` body: an array of workspace nodes, never null.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct WorkspaceTreeSnapshot(pub Vec<WorkspaceNode>);

/// One entry of `GET /runtimes` (serve hub_contract.go `RuntimeView`; the
/// agent-composition attachment joins when that machine migrates).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeSummary {
    pub id: String,
    /// Route prefix of the runtime's own mux (Go `runtimePrefix + ID`).
    pub base: String,
    pub root: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub session_path: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub host: String,
    #[serde(default, skip_serializing_if = "is_false")]
    pub read_only: bool,
}

/// A runtime handle name. Go mints `"r"+seq`; only the write side mints
/// one, so a read-side build never produces a fresh ID.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct RuntimeId(pub String);

impl fmt::Display for RuntimeId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl From<String> for RuntimeId {
    fn from(id: String) -> Self {
        Self(id)
    }
}

/// `POST /runtimes` body (serve hub_contract.go `OpenRequest`). The
/// agent-composition slot is declared here so a caller naming one gets the
/// typed refusal below instead of a body decode error.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OpenRuntimeRequest {
    #[serde(default)]
    pub root: String,
    #[serde(default)]
    pub session_path: String,
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub agent_composition: String,
}

/// Typed refusal of a hub request (docs/contract.md §4.1: no machine, no
/// fake success). The variant is the identity; the message is prose. Serve
/// maps each variant to its own refusal envelope (Go: the open flow's
/// `workspace.*` codes and the 500 catch-all).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum HubRefusal {
    /// No open machine is installed on this hub: the host never provided
    /// the construction collaborators, or the binary predates the machine.
    UnsupportedInThisBuild,
    /// A required construction field is missing (Go: boot's provider
    /// config refusals). `field` names what the spec lacks.
    MissingField { field: &'static str },
    /// The resolved workspace does not exist or is not a directory
    /// (Go `workspace.folder_missing`).
    WorkspaceMissing { path: String },
    /// No workspace can be resolved from the request, the installed spec,
    /// or an open runtime (Go `workspace.none`).
    NoWorkspace,
    /// The session the request names is already driven by the named
    /// runtime. Open focuses the holder and never answers this; the
    /// identity stays for a caller that must refuse rather than focus.
    AlreadyOpen { id: String },
    /// The request names an agent composition the hub cannot apply: the
    /// composition runtime wiring (catalog, binding, registry rebuild) is
    /// not part of this build, so an open that names one is refused rather
    /// than opened on a composition nobody applied.
    CompositionUnavailable { id: String },
    /// A close named a runtime the hub does not hold (Go `errRuntimeGone`).
    RuntimeNotFound { id: String },
    /// The provider config the spec carries cannot build a client
    /// (Go: the open catch-all for a pane the kernel could not build).
    ProviderConfig { message: String },
    /// The configured wire answers a different job than a conversation
    /// (Go `config.AnswersMismatchError`): a decision-only wire refuses
    /// with `model.decision_only` instead of building a client that cannot
    /// answer.
    AnswersMismatch {
        model_ref: String,
        has: reasonix_contract::provider::Answers,
        want: reasonix_contract::provider::Answers,
    },
    /// The named existing transcript could not be loaded for resume (Go: the
    /// open-time `LoadSession` failure). No runtime was published.
    ResumeTranscript { path: String, message: String },
}

/// Typed refusal of a session-tree write verb (`Hub`'s pin, viewed, archive,
/// export, removal, and pin sync). The variant is the identity; serve maps
/// each to exactly one refusal code and never reads the message to decide.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionTreeRefusal {
    /// The path resolves to nothing, or its name is not a session transcript
    /// (Go `codeSessionBadPath`).
    BadPath,
    /// The transcript is not one this hub lists under a remembered
    /// workspace, so nothing here vouches for writing it (Go
    /// `session.outside_workspace`).
    OutsideWorkspace,
    /// The listed name is not a regular file — Go's `Lstat` arm of
    /// `exportSession`, which the same code carries with a different
    /// sentence. Kept as its own variant because the hub knows which one it
    /// hit.
    NotRegular,
    /// A runtime still holds the session and the hub cannot prove its turn
    /// is idle, so archiving would race a live writer (Go `session.running`).
    Running { runtime: String },
    /// Another process holds the removal guard of a transcript in this
    /// lineage, and the lease names it (Go `session.in_use_by`, sent with
    /// params `{pid, host}`). Not `busy.session_in_use`, which is the
    /// ACP/lease identity a different shell phrases.
    InUseBy { pid: i64, host: String },
    /// A transcript in this lineage is held with no holder this process can
    /// name, because the write in flight is this one's or the sidecar was
    /// unreadable (Go `session.in_use`, "still being written to").
    InUse,
    /// The store refused the sidecar write. `detail` is the store's own
    /// message, carried for the operator; the caller's action is the same
    /// for every one of them.
    Store(String),
    /// The title cache or the branch meta would not take the rename (Go
    /// `codeSessionTitleSaveFailed`, a coded 500 — not the store's plain
    /// one, because the shell reads the code to say the save failed).
    TitleSave(String),
    /// The transcript the request names does not exist (Go's `EvalSymlinks`
    /// miss in `titleRequest`, a plain 404 without a code).
    Missing(String),
}

/// What a cross-project move answers on success (Go `moveSessionTo`'s JSON):
/// the arrived transcript's path, and whether the original went with it —
/// `original_removed` is false exactly when the copy stands and the source
/// refused to be taken away.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionMoveTo {
    /// The destination transcript the store wrote.
    pub path: String,
    /// Whether nothing of the original is left at the source.
    pub original_removed: bool,
}

/// Typed refusal of the cross-project move (`Hub::move_session_to`). The
/// variant is the identity; serve maps each to exactly one code and status
/// and never reads the message to decide.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionMoveToRefusal {
    /// The path resolves to nothing, or its name is not a session transcript
    /// (Go `codeSessionBadPath`, carried by the tree-write family).
    BadPath,
    /// The transcript is not one this hub lists under a remembered
    /// workspace (Go `session.outside_workspace`).
    OutsideWorkspace,
    /// The target is not a project root this hub already knows; the request
    /// text is never handed to the file system (Go `workspace.unknown`).
    WorkspaceUnknown,
    /// A runtime of this hub is driving the conversation, so a window has it
    /// open and it must not be pulled out from under that work (Go
    /// `session.move_open`).
    OpenInWindow,
    /// A bound composition was written under the old project's grant and
    /// cannot be replayed under the new one (Go
    /// `agentcomposition.ErrWorkspaceBound`).
    WorkspaceBound,
    /// The target is the folder the conversation already lives in (Go
    /// `ErrSameFolder`, answered as `session.same_project`).
    SameProject,
    /// A writer in another process holds the transcript and the lease names
    /// it (Go `session.move_held_by`, sent with params `{pid, host}`).
    HeldBy { pid: i64, host: String },
    /// The transcript is held with no holder this process can name, because
    /// the write in flight is this one's or the sidecar was unreadable
    /// (Go `session.move_held`).
    Held,
    /// The record does not read back whole, so there is no trustworthy
    /// conversation to carry (Go `session.unreadable`).
    Unreadable,
    /// The store or the filesystem refused with no identity a caller acts
    /// on differently (Go's `writeErr` fallthrough, and the joined
    /// move-not-verified rollback). `detail` is the producer's own words.
    Store(String),
}

/// Typed refusal of a preset read. The store arm keeps the store's own
/// identity, because a jail refusal, a read-only scope, and a missing scope
/// are three answers with three different things to do next; serve maps each
/// variant to exactly one code and never reads a message to decide.
#[derive(Debug)]
pub enum AgentPresetRefusal {
    /// No catalog entry carries this identity (Go's handler-loop fallthrough
    /// to `agentpreset.ErrNotFound`).
    NotListed,
    /// The store itself refused (Go's `compositionError(err)` arm).
    Store(reasonix_state::agentpreset::PresetError),
}

impl fmt::Display for AgentPresetRefusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            AgentPresetRefusal::NotListed => f.write_str("agent preset not found"),
            AgentPresetRefusal::Store(error) => error.fmt(f),
        }
    }
}

impl fmt::Display for HubRefusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            HubRefusal::UnsupportedInThisBuild => {
                f.write_str("runtime open is not part of this build")
            }
            HubRefusal::MissingField { field } => {
                write!(f, "runtime open is missing {field}")
            }
            HubRefusal::WorkspaceMissing { path } => {
                write!(f, "workspace {path} does not exist or is not a directory")
            }
            HubRefusal::NoWorkspace => f.write_str("no workspace to open in — add a folder first"),
            HubRefusal::AlreadyOpen { id } => {
                write!(f, "runtime {id} is already driving this session")
            }
            HubRefusal::CompositionUnavailable { id } => {
                write!(
                    f,
                    "agent composition {id} cannot be applied to an opened runtime"
                )
            }
            HubRefusal::RuntimeNotFound { id } => {
                write!(f, "no such runtime: {id}")
            }
            HubRefusal::ProviderConfig { message } => f.write_str(message),
            HubRefusal::AnswersMismatch {
                model_ref,
                has,
                want,
            } => write!(
                f,
                "{model_ref} answers {} but this job wants {}",
                has.as_str(),
                want.as_str()
            ),
            HubRefusal::ResumeTranscript { path, message } => {
                write!(f, "could not resume transcript {path}: {message}")
            }
        }
    }
}

impl fmt::Display for SessionTreeRefusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SessionTreeRefusal::BadPath => f.write_str("the session path could not be resolved"),
            SessionTreeRefusal::OutsideWorkspace => f.write_str("path outside a known workspace"),
            SessionTreeRefusal::NotRegular => {
                f.write_str("session export requires a regular transcript")
            }
            SessionTreeRefusal::Running { runtime } => {
                write!(f, "runtime {runtime} is running; stop it first")
            }
            SessionTreeRefusal::InUseBy { pid, host } => {
                write!(
                    f,
                    "another process holds this conversation open ({pid}@{host})"
                )
            }
            SessionTreeRefusal::InUse => f.write_str("this conversation is still being written to"),
            SessionTreeRefusal::Store(detail) => f.write_str(detail),
            SessionTreeRefusal::TitleSave(detail) => {
                write!(f, "could not save session title: {detail}")
            }
            SessionTreeRefusal::Missing(detail) => f.write_str(detail),
        }
    }
}

impl fmt::Display for SessionMoveToRefusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SessionMoveToRefusal::BadPath => f.write_str("the session path could not be resolved"),
            SessionMoveToRefusal::OutsideWorkspace => f.write_str("path outside a known workspace"),
            SessionMoveToRefusal::WorkspaceUnknown => {
                f.write_str("select a known workspace to move the conversation to")
            }
            SessionMoveToRefusal::OpenInWindow => {
                f.write_str("this conversation is open in a window; close it first")
            }
            SessionMoveToRefusal::WorkspaceBound => f.write_str(
                "this conversation's composition is bound to its project; \
                 start a new conversation in the target project",
            ),
            SessionMoveToRefusal::SameProject => {
                f.write_str("the conversation is already in that project")
            }
            SessionMoveToRefusal::HeldBy { pid, host } => {
                write!(
                    f,
                    "another process holds this conversation open ({pid}@{host})"
                )
            }
            SessionMoveToRefusal::Held => {
                f.write_str("this conversation is still being written to")
            }
            SessionMoveToRefusal::Unreadable => {
                f.write_str("this conversation's record is incomplete")
            }
            SessionMoveToRefusal::Store(detail) => f.write_str(detail),
        }
    }
}

/// Typed refusal of a workspace git read (`WorkspaceGit`'s repository listing and
/// the name a request supplies). Serve maps each arm to exactly one code: a name
/// the workspace does not list and a root no search can start are different
/// things to say, and neither is a repository that failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GitReadRefusal {
    /// The name is not a repository this workspace lists (Go
    /// `gitrepos.ErrNotListed`).
    NotListed,
    /// The workspace root names no folder the OS can read, so no search could
    /// start (Go `gitrepos.Unrooted`).
    Unrooted,
}

impl fmt::Display for GitReadRefusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            GitReadRefusal::NotListed => {
                f.write_str("that repository is not part of this workspace")
            }
            GitReadRefusal::Unrooted => f.write_str("the workspace root names no folder"),
        }
    }
}

fn is_false(v: &bool) -> bool {
    !*v
}

fn is_zero_i64(v: &i64) -> bool {
    *v == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_row_omits_empty_optional_fields() {
        let row = SessionRow {
            name: "s".into(),
            path: "/d/s.jsonl".into(),
            modified: Timestamp::zero(),
            ..SessionRow::default()
        };
        let json = serde_json::to_value(&row).unwrap();
        let map = json.as_object().unwrap();
        let keys: std::collections::HashSet<&str> = map.keys().map(String::as_str).collect();
        assert_eq!(keys, ["name", "path", "modified"].into_iter().collect());
        assert_eq!(map["modified"], "0001-01-01T00:00:00Z");
    }

    #[test]
    fn session_row_carries_the_seven_frozen_fields() {
        let row = SessionRow {
            name: "s".into(),
            path: "/d/s.jsonl".into(),
            title: "t".into(),
            turns: 3,
            current: true,
            unread: true,
            modified: Timestamp::from_datetime(
                chrono::DateTime::parse_from_rfc3339("2026-01-02T03:04:05.5Z").unwrap(),
            ),
        };
        let json = serde_json::to_value(&row).unwrap();
        let map = json.as_object().unwrap();
        for key in [
            "name", "path", "title", "turns", "current", "unread", "modified",
        ] {
            assert!(map.contains_key(key), "missing {key}");
        }
        assert_eq!(map["modified"], "2026-01-02T03:04:05.5Z");
    }

    #[test]
    fn workspace_node_sessions_is_never_null() {
        let node = WorkspaceNode::default();
        let json = serde_json::to_string(&node).unwrap();
        assert!(json.contains(r#""sessions":[]"#), "{json}");
        assert!(json.contains(r#""total":0"#), "{json}");
        assert!(json.contains(r#""remaining":0"#), "{json}");
        assert!(!json.contains("workspaceRoots"), "{json}");
    }

    #[test]
    fn workspace_tree_snapshot_serializes_as_an_array() {
        let json = serde_json::to_string(&WorkspaceTreeSnapshot(vec![WorkspaceNode {
            root: "/r".into(),
            name: "r".into(),
            ..WorkspaceNode::default()
        }]))
        .unwrap();
        assert!(json.starts_with('[') && json.ends_with(']'), "{json}");
    }

    #[test]
    fn runtime_summary_uses_go_field_names() {
        let json = serde_json::to_value(RuntimeSummary {
            id: "r1".into(),
            base: "/rt/r1".into(),
            root: "/r".into(),
            name: "r".into(),
            session_path: "/d/s.jsonl".into(),
            ..RuntimeSummary::default()
        })
        .unwrap();
        let map = json.as_object().unwrap();
        for key in ["id", "base", "root", "name", "sessionPath"] {
            assert!(map.contains_key(key), "missing {key}");
        }
        assert!(!map.contains_key("host") && !map.contains_key("readOnly"));
    }

    #[test]
    fn timestamp_unix_nanos_wraps_outside_the_int64_range_like_go() {
        assert_eq!(Timestamp::zero().unix_nanos(), -6_795_364_578_871_345_152);
        let at = chrono::DateTime::parse_from_rfc3339("2500-01-01T00:00:00Z").unwrap();
        assert_eq!(
            Timestamp::from_datetime(at).unix_nanos(),
            -1_721_518_473_709_551_616
        );
    }

    #[test]
    fn timestamp_trims_fractional_zeros_like_go() {
        let at = chrono::DateTime::parse_from_rfc3339("2026-01-02T03:04:05.500Z").unwrap();
        assert_eq!(
            Timestamp::from_datetime(at).to_string(),
            "2026-01-02T03:04:05.5Z"
        );
        let at = chrono::DateTime::parse_from_rfc3339("2026-01-02T03:04:05.000000001Z").unwrap();
        assert_eq!(
            Timestamp::from_datetime(at).to_string(),
            "2026-01-02T03:04:05.000000001Z"
        );
    }
}
