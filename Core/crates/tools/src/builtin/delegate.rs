//! TOOL-039: delegation tools (docs/contracts/tools.md §3.4,
//! Go `internal/runtime/delegation/spawn.go` and `subagent_result.go`).
//!
//! `spawn_agents` fans independent tasks out to fresh sub-agent sessions;
//! `read_subagent_result` pages through a completed child's final answer by
//! UTF-8 byte offset. The real child loop, persisted transcript store and
//! parent-session lineage check live behind seams the host assembly binds;
//! this slice ships the cards, argument contract, validation, result shape
//! and pagination rendering.

#![forbid(unsafe_code)]

use std::any::Any;
use std::sync::Arc;

use serde::Deserialize;
use serde::Serialize;
use serde_json::{Map, Value};

use reasonix_contract::process::{Cause, Class, Kind, Process, State, process_id};
use reasonix_contract::provider::Message;

use crate::abi::{CallContext, Capability, CapabilitySet, PlanModeClassifier, Tool, ToolResult};
use crate::registry::CapabilityAliased;

/// `spawn_agents`, the tool name the model calls (Go `SpawnToolName`).
pub const SPAWN_TOOL_NAME: &str = "spawn_agents";
/// `read_subagent_result`, the paged reader tool name.
pub const SUBAGENT_RESULT_TOOL_NAME: &str = "read_subagent_result";

const MAX_SPAWN_TASKS: usize = 8;
const SPAWN_HEAD_BUDGET: usize = 8000;
const SPAWN_HEAD_MIN: usize = 600;
const SPAWN_HEAD_MAX: usize = 2000;
const SPAWN_TITLE_RUNES: usize = 80;

/// Go `subagentResultDefaultBytes`: 12 KiB.
pub const SUBAGENT_RESULT_DEFAULT_BYTES: usize = 12 * 1024;
/// Go `subagentResultMaxBytes`: 24 KiB.
pub const SUBAGENT_RESULT_MAX_BYTES: usize = 24 * 1024;

/// A sub-agent launch request (Go `delegation.RunSpec` reduced to the fields
/// this slice passes to the runner seam).
#[derive(Debug, Clone, Default)]
pub struct RunSpec {
    pub title: String,
    pub task: String,
    pub kind: String,
    pub name: String,
    pub tools: Vec<String>,
    pub index: usize,
}

/// A finished child's outcome (Go `delegation.RunOutput`).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct RunOutput {
    pub reference: String,
    pub answer: String,
    pub read: Vec<String>,
    pub wrote: Vec<String>,
}

/// Why a delegation call produced no result the model can act on. The variant
/// is the identity a caller branches on (Go `ErrSubagentNotOwned`,
/// `errLineageUnproven` and the store's own sentinels); the rendering carries
/// that identity across the model-visible boundary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DelegationError {
    /// No runner is bound, so no child can start.
    RunnerUnavailable,
    /// No store is bound, so no archived answer can be read.
    StoreUnavailable,
    /// The turn has no persisted parent session to own a child record.
    ParentSessionUnbound,
    /// The narrowed child registry ended up empty.
    NoChildTools,
    /// The host could not build the child's runtime.
    ChildSetup { detail: String },
    /// The child's own turn failed; `code` names that failure.
    ChildFailed { reference: String, code: String },
    /// The thread running task `index` stopped before returning.
    ChildThreadLost { index: usize },
    /// The reference does not match the `sa_` record grammar.
    InvalidReference { reference: String },
    /// The reference is held by a child still running in this process.
    AlreadyRunning { reference: String },
    /// No record under the parent owns that reference.
    NotFound { reference: String },
    /// The record belongs to another lineage or workspace; `refusal` is which.
    NotOwned {
        reference: String,
        refusal: OwnershipRefusal,
    },
    /// The child has not settled into a readable state.
    NotSettled { reference: String, status: String },
    /// The record's metadata is present but undecodable.
    CorruptRecord { reference: String },
    /// The record could not be read from storage.
    RecordUnreadable { reference: String },
    /// The child transcript could not be loaded.
    TranscriptUnreadable { reference: String },
    /// A settled child left no final answer.
    NoAnswer { reference: String },
    /// A record could not be written or settled.
    RecordWriteFailed { detail: String },
}

/// Why an ownership check refused a read. Go folds all four into
/// `ErrSubagentNotOwned` and separates them only in prose
/// (`subagent_view.go:90-110`); the variant is the identity the host branches
/// on, so the distinction survives into the record and the rendering.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OwnershipRefusal {
    /// The record's owner is proven to sit outside this session's ancestry.
    OutsideLineage,
    /// A hop cannot be followed: no sidecar, an id that is not a bare session
    /// name, or a sidecar declaring a different id than its own file.
    LineageUnproven,
    /// The stored chain revisits a session id, so it establishes nothing.
    LineageCycle,
    /// Lineage holds and the record ran in another workspace.
    OtherWorkspace,
}

impl DelegationError {
    /// The dotted code carried beside every rendering of this error.
    pub fn code(&self) -> &'static str {
        match self {
            DelegationError::RunnerUnavailable => "delegation.runner_unavailable",
            DelegationError::StoreUnavailable => "delegation.store_unavailable",
            DelegationError::ParentSessionUnbound => "delegation.parent_session_unbound",
            DelegationError::NoChildTools => "delegation.no_child_tools",
            DelegationError::ChildSetup { .. } => "delegation.child_setup",
            DelegationError::ChildFailed { .. } => "delegation.child_failed",
            DelegationError::ChildThreadLost { .. } => "delegation.child_thread_lost",
            DelegationError::InvalidReference { .. } => "subagent.invalid_ref",
            DelegationError::AlreadyRunning { .. } => "subagent.already_running",
            DelegationError::NotFound { .. } => "subagent.not_found",
            DelegationError::NotOwned { .. } => "subagent.not_owned",
            DelegationError::NotSettled { .. } => "subagent.not_settled",
            DelegationError::CorruptRecord { .. } => "subagent.corrupt_record",
            DelegationError::RecordUnreadable { .. } => "subagent.record_unreadable",
            DelegationError::TranscriptUnreadable { .. } => "subagent.transcript_unreadable",
            DelegationError::NoAnswer { .. } => "subagent.no_answer",
            DelegationError::RecordWriteFailed { .. } => "delegation.record_write_failed",
        }
    }

    /// The record a failed run left behind, when the failure names one. A child
    /// that started and stopped is still readable by reference, so the spawn
    /// card carries it beside the error.
    pub fn record_reference(&self) -> Option<&str> {
        match self {
            DelegationError::ChildFailed { reference, .. } if !reference.is_empty() => {
                Some(reference)
            }
            _ => None,
        }
    }
}

impl std::fmt::Display for DelegationError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            DelegationError::RunnerUnavailable => {
                write!(
                    f,
                    "{}: sub-agents are not available in this session",
                    self.code()
                )
            }
            DelegationError::StoreUnavailable => write!(
                f,
                "{}: subagent result storage is not available in this session",
                self.code()
            ),
            DelegationError::ParentSessionUnbound => write!(
                f,
                "{}: subagent result retrieval requires a persisted parent session",
                self.code()
            ),
            DelegationError::NoChildTools => {
                write!(f, "{}: sub-agent has no tools available", self.code())
            }
            DelegationError::ChildSetup { detail } => {
                write!(f, "{}: {}", self.code(), detail)
            }
            DelegationError::ChildFailed { reference, code } => write!(
                f,
                "{}: sub-agent {reference} stopped before answering (cause={code})",
                self.code()
            ),
            DelegationError::ChildThreadLost { index } => write!(
                f,
                "{}: task {} stopped its sub-agent thread before answering",
                self.code(),
                index + 1
            ),
            DelegationError::InvalidReference { reference } => {
                write!(
                    f,
                    "{}: invalid subagent reference {reference:?}",
                    self.code()
                )
            }
            DelegationError::AlreadyRunning { reference } => write!(
                f,
                "{}: subagent reference {reference} is already running; retry after it finishes",
                self.code()
            ),
            DelegationError::NotFound { reference } => {
                write!(f, "{}: no subagent record {reference}", self.code())
            }
            DelegationError::NotOwned { reference, refusal } => {
                let why = match refusal {
                    OwnershipRefusal::OutsideLineage => {
                        "is outside the current conversation lineage"
                    }
                    OwnershipRefusal::LineageUnproven => {
                        "ownership could not be verified: session lineage not established"
                    }
                    OwnershipRefusal::LineageCycle => {
                        "ownership could not be verified: session lineage not established (cycle)"
                    }
                    OwnershipRefusal::OtherWorkspace => "belongs to a different workspace",
                };
                write!(f, "{}: {reference:?} {why}", self.code())
            }
            DelegationError::NotSettled { reference, status } => write!(
                f,
                "{}: subagent reference {reference} is {status}; only completed results can be read",
                self.code()
            ),
            DelegationError::CorruptRecord { reference } => {
                write!(f, "{}: subagent metadata {reference}", self.code())
            }
            DelegationError::RecordUnreadable { reference } => {
                write!(f, "{}: load subagent metadata {reference}", self.code())
            }
            DelegationError::TranscriptUnreadable { reference } => {
                write!(f, "{}: load subagent transcript {reference}", self.code())
            }
            DelegationError::NoAnswer { reference } => write!(
                f,
                "{}: subagent reference {reference} has no final assistant answer",
                self.code()
            ),
            DelegationError::RecordWriteFailed { detail } => {
                write!(f, "{}: {}", self.code(), detail)
            }
        }
    }
}

impl std::error::Error for DelegationError {}

/// Launches one sub-agent task. The host assembly wires this over the agent's
/// sub-agent machinery; `None` keeps the card registered but execution fails
/// closed with the unavailable identity (Go `Runner`). The context is the
/// parent call's: it carries the persisted parent session a record is owned by
/// and the progress channel a child reports through.
pub trait DelegationRunner: Send + Sync {
    fn run(&self, ctx: &CallContext, spec: &RunSpec) -> Result<RunOutput, DelegationError>;
}

/// Display profile the host reads for a delegated step (Go `event.Profile`
/// reduced to name/count).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ProfileMeta {
    pub name: String,
    pub count: usize,
}

#[derive(Deserialize, Default)]
struct SpawnTaskInput {
    #[serde(default)]
    title: String,
    #[serde(default)]
    task: String,
    #[serde(default)]
    tools: Vec<String>,
}

#[derive(Serialize, Default)]
struct SpawnResult {
    title: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    r#ref: String,
    chars: usize,
    #[serde(skip_serializing_if = "String::is_empty")]
    head: String,
    #[serde(skip_serializing_if = "is_false")]
    more: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    read: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    wrote: Vec<String>,
    #[serde(skip_serializing_if = "String::is_empty")]
    error: String,
}

/// The `spawn_agents` tool.
#[derive(Clone, Default)]
pub struct SpawnTool {
    runner: Option<Arc<dyn DelegationRunner>>,
}

impl SpawnTool {
    /// Binds the optional runner seam.
    pub fn new(runner: Option<Arc<dyn DelegationRunner>>) -> Self {
        Self { runner }
    }

    /// The delegation profile resolved from raw args (Go `ResolveProfile`).
    pub fn resolve_profile(args: &Value) -> Option<ProfileMeta> {
        let tasks: Vec<Value> = args
            .get("tasks")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        Some(ProfileMeta {
            name: SPAWN_TOOL_NAME.to_owned(),
            count: tasks.len(),
        })
    }
}

const SPAWN_SCHEMA: &str = r#"{
"type":"object",
"properties":{
  "tasks":{
    "type":"array",
    "minItems":1,
    "maxItems":8,
    "description":"Independent tasks to run at the same time.",
    "items":{
      "type":"object",
      "properties":{
        "title":{"type":"string","description":"Short label for the task, shown to the user."},
        "task":{"type":"string","description":"What to find out. Be specific about the evidence or summary to return."},
        "tools":{"type":"array","items":{"type":"string"},"description":"Optional narrowing of the sub-agent tools: any of read_file, write_file, bash."}
      },
      "required":["title","task"],
      "additionalProperties":false
    }
  }
},
"required":["tasks"],
"additionalProperties":false
}"#;

impl Tool for SpawnTool {
    fn name(&self) -> &str {
        SPAWN_TOOL_NAME
    }

    fn description(&self) -> &str {
        "Run independent tasks in parallel, each in its own fresh session that does not see this conversation. A sub-agent has three tools: read_file, write_file and bash. In plan mode it can only read. Give each task a short title and a self-contained task. Every sub-agent's full answer is archived; you get back its title, a reference, and the opening of its answer. When an answer is cut off, read the rest with read_subagent_result using the reference. Each result also lists the files the sub-agent read and wrote, so you can open the exact ones yourself. Do not delegate reading a file you are about to edit: read it yourself. Use sub-agents for broad searches, for questions that need only a conclusion, and for independent work that can run in parallel. Sub-agents cannot start sub-agents."
    }

    fn schema(&self) -> Value {
        serde_json::from_str(SPAWN_SCHEMA).expect("the spawn_agents schema is valid JSON")
    }

    fn execute(&self, ctx: &CallContext, args: &Value) -> ToolResult {
        let Some(runner) = &self.runner else {
            return Err(Box::new(DelegationError::RunnerUnavailable));
        };
        let tasks = parse_spawn_tasks(args)?;
        if tasks.is_empty() {
            return Err(Box::new(std::io::Error::other("tasks must not be empty")));
        }
        if tasks.len() > MAX_SPAWN_TASKS {
            return Err(Box::new(std::io::Error::other(format!(
                "at most {MAX_SPAWN_TASKS} tasks per call"
            ))));
        }
        for (i, task) in tasks.iter().enumerate() {
            if task.task.trim().is_empty() {
                return Err(Box::new(std::io::Error::other(format!(
                    "task {} has no task text",
                    i + 1
                ))));
            }
        }
        let head = (SPAWN_HEAD_BUDGET / tasks.len()).clamp(SPAWN_HEAD_MIN, SPAWN_HEAD_MAX);
        // Go `Spawner.Execute` fans every task out at once and indexes its
        // results; a serial loop would make the card's "at the same time"
        // promise false no matter how fast each child runs.
        let results = std::thread::scope(|scope| {
            let spawned = tasks
                .iter()
                .enumerate()
                .map(|(index, task)| {
                    let runner = runner.clone();
                    (
                        task.title.clone(),
                        scope.spawn(move || run_one(&runner, ctx, index, task, head)),
                    )
                })
                .collect::<Vec<_>>();
            spawned
                .into_iter()
                .enumerate()
                .map(|(index, (title, handle))| {
                    handle.join().unwrap_or_else(|_| SpawnResult {
                        title: truncate_runes(title.trim(), SPAWN_TITLE_RUNES),
                        error: DelegationError::ChildThreadLost { index }.to_string(),
                        ..Default::default()
                    })
                })
                .collect::<Vec<_>>()
        });
        let body = serde_json::to_string(&serde_json::json!({ "agents": results }))
            .map_err(|e| Box::new(std::io::Error::other(format!("encode spawn results: {e}"))))?;
        Ok(body)
    }

    fn read_only(&self) -> bool {
        false
    }

    fn capabilities(&self) -> CapabilitySet {
        CapabilitySet::default()
            .with(
                "plan_mode_safe",
                Arc::new(SpawnPlanSafe) as Arc<dyn PlanModeClassifier>,
            )
            .with(
                "capability_aliased",
                Arc::new(SpawnAliases) as Arc<dyn CapabilityAliased>,
            )
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

struct SpawnPlanSafe;
impl Capability for SpawnPlanSafe {}
impl PlanModeClassifier for SpawnPlanSafe {
    fn plan_mode_safe(&self) -> bool {
        true
    }
}

struct SpawnAliases;
impl Capability for SpawnAliases {}
impl CapabilityAliased for SpawnAliases {
    fn capability_aliases(&self) -> Vec<String> {
        vec!["task:subagent".to_owned()]
    }
}

fn parse_spawn_tasks(
    args: &Value,
) -> Result<Vec<SpawnTaskInput>, Box<dyn std::error::Error + Send + Sync>> {
    let root = args.as_object().ok_or_else(|| {
        std::io::Error::other("arguments must be {tasks: [{title, task}]}: not an object")
    })?;
    reject_unknown(root, &["tasks"])?;
    let tasks = root.get("tasks").and_then(Value::as_array).ok_or_else(|| {
        std::io::Error::other("arguments must be {tasks: [{title, task}]}: tasks is required")
    })?;
    let mut out = Vec::with_capacity(tasks.len());
    for raw in tasks {
        let item = raw.as_object().ok_or_else(|| {
            std::io::Error::other(
                "arguments must be {tasks: [{title, task}]}: each task must be an object",
            )
        })?;
        reject_unknown(item, &["title", "task", "tools"])?;
        let task: SpawnTaskInput = serde_json::from_value(raw.clone()).map_err(|e| {
            std::io::Error::other(format!(
                "arguments must be {{tasks: [{{title, task}}]}}: {e}"
            ))
        })?;
        out.push(task);
    }
    Ok(out)
}

fn is_false(b: &bool) -> bool {
    !b
}

fn reject_unknown(
    map: &Map<String, Value>,
    allowed: &[&str],
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    for key in map.keys() {
        if !allowed.contains(&key.as_str()) {
            return Err(Box::new(std::io::Error::other(format!(
                "invalid args: unknown field {key:?}"
            ))));
        }
    }
    Ok(())
}

fn run_one(
    runner: &Arc<dyn DelegationRunner>,
    ctx: &CallContext,
    index: usize,
    task: &SpawnTaskInput,
    head: usize,
) -> SpawnResult {
    let title = truncate_runes(task.title.trim(), SPAWN_TITLE_RUNES);
    let mut result = SpawnResult {
        title,
        ..Default::default()
    };
    let spec = RunSpec {
        title: result.title.clone(),
        task: task.task.clone(),
        kind: "task".to_owned(),
        name: result.title.clone(),
        tools: task.tools.clone(),
        index,
    };
    match runner.run(ctx, &spec) {
        Ok(output) => {
            result.r#ref = output.reference;
            let answer = output.answer.trim().to_owned();
            result.chars = answer.chars().count();
            result.head = truncate_runes(&answer, head);
            result.more = result.chars > head;
            result.read = output.read;
            result.wrote = output.wrote;
        }
        Err(err) => {
            // Go assigns `res.Ref` before the error check: a child that stopped
            // after its record opened still has an archive the parent can read.
            result.r#ref = err.record_reference().unwrap_or_default().to_owned();
            result.error = err.to_string();
        }
    }
    result
}

fn truncate_runes(s: &str, n: usize) -> String {
    if s.chars().count() <= n {
        return s.to_owned();
    }
    s.chars().take(n).collect()
}

/// A persisted sub-agent result reader (Go `SubagentStore.ReadResult`). The
/// store enforces parent lineage and workspace match before returning the
/// answer; the seam only exposes the final text and status.
pub trait SubagentResultStore: Send + Sync {
    fn read_result(
        &self,
        reference: &str,
        parent_session: &str,
        workspace_root: &str,
    ) -> Result<(String, String), DelegationError>;
}

// ---------------------------------------------------------------------------
// The run registry (Go `subagent_view.go`, `process.go`).
// ---------------------------------------------------------------------------

/// How a reader is told one run stands (Go `delegation.RunState`). Running means
/// this process is executing it; the other four are what a record says, and a
/// word no build names keeps its own spelling.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RunState {
    Running,
    Completed,
    Failed,
    Cancelled,
    Interrupted,
    Other(String),
}

impl Default for RunState {
    /// Go's zero: no word has been read yet, which is how
    /// `sessionstore.SubagentStatus` defaults the same record field.
    fn default() -> Self {
        RunState::Other(String::new())
    }
}

impl RunState {
    pub fn as_str(&self) -> &str {
        match self {
            RunState::Running => "running",
            RunState::Completed => "completed",
            RunState::Failed => "failed",
            RunState::Cancelled => "cancelled",
            RunState::Interrupted => "interrupted",
            RunState::Other(name) => name,
        }
    }

    /// Go `RunState.ProcessClass` (`process.go:6-23`): a word outside the five
    /// has no class, and an unclassifiable row is not live work.
    pub fn as_process(&self) -> Option<Class> {
        let state = match self {
            RunState::Running => State::Running,
            RunState::Completed => State::Completed,
            RunState::Failed => State::Failed,
            RunState::Cancelled => State::Stopped,
            RunState::Interrupted => State::Interrupted,
            RunState::Other(_) => return None,
        };
        Some(Class {
            state,
            cause: Cause::None,
        })
    }
}

/// Go `infoOf`'s one correction (`subagent_view.go:111-121`): a record claiming
/// a run this process does not hold was left by an owner that is gone.
pub fn run_state_of(status: &str, held: bool) -> RunState {
    let status = status.trim();
    let stated = match status {
        "running" => RunState::Running,
        "completed" => RunState::Completed,
        "failed" => RunState::Failed,
        "cancelled" => RunState::Cancelled,
        "interrupted" => RunState::Interrupted,
        other => return RunState::Other(other.to_owned()),
    };
    if stated == RunState::Running && !held {
        return RunState::Interrupted;
    }
    stated
}

/// One sub-agent run as a reader sees it (Go `delegation.RunInfo`, with the
/// timestamps already in the milliseconds every frontend row carries).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SubagentRun {
    pub reference: String,
    pub name: String,
    pub kind: String,
    pub model: String,
    pub effort: String,
    pub state: RunState,
    pub parent_session: String,
    /// The workspace the record says the child worked in (`meta.workspaceRoot`).
    pub parent_workspace: String,
    pub parent_turn: String,
    /// The parent's transcript call that spawned the run, which is how a card
    /// and a row are known to be the same run.
    pub parent_call: String,
    pub started_at_ms: i64,
    pub updated_at_ms: i64,
}

impl SubagentRun {
    /// The `/processes` row for this run, or none when it has settled or its
    /// state has no class (`process_view.go:33-48`).
    pub fn process(&self) -> Option<Process> {
        let class = self.state.as_process()?;
        if class.state.terminal() {
            return None;
        }
        Some(Process {
            id: process_id(Kind::Subagent, &self.reference),
            kind: Kind::Subagent,
            parent: if self.parent_turn.is_empty() {
                String::new()
            } else {
                format!("turn:{}", self.parent_turn)
            },
            name: self.name.clone(),
            state: class.state,
            cause: class.cause,
            started_at_ms: self.started_at_ms,
        })
    }
}

/// The sub-agent half of the live-work panel, in the order the runs started
/// (`process_view.go:33-48`); the job rows come first and are the table's own.
pub fn run_processes(runs: &[SubagentRun]) -> Vec<Process> {
    runs.iter().filter_map(SubagentRun::process).collect()
}

/// The scope rule Go `Runs` and `LiveRuns` share (`subagent_view.go:124-178`):
/// no parent means no rows, a named workspace excludes runs that worked
/// elsewhere, and the newest start answers first.
pub fn listed_runs(
    parent_session: &str,
    workspace_root: &str,
    runs: &[SubagentRun],
) -> Vec<SubagentRun> {
    let parent = parent_session.trim();
    if parent.is_empty() {
        return Vec::new();
    }
    let workspace = workspace_root.trim();
    let mut listed: Vec<SubagentRun> = runs
        .iter()
        .filter(|run| {
            run.parent_session.trim() == parent
                && (workspace.is_empty() || run.parent_workspace.trim() == workspace)
        })
        .cloned()
        .collect();
    // Go sorts with an unstable sort; ties keep the record order here so a
    // refresh of two runs started together cannot swap.
    listed.sort_by_key(|row| std::cmp::Reverse(row.started_at_ms));
    listed
}

/// Go `defaultTranscriptPage`: one read's worth of messages (`subagent_view.go:39`).
pub const TRANSCRIPT_PAGE_DEFAULT: usize = 500;
/// Go `subagentPageMax`: the ceiling no request may raise (`subagents.go:14`).
pub const TRANSCRIPT_PAGE_MAX: usize = 2000;

/// The window a transcript read answers with: a negative start is the beginning,
/// an unset limit is the page default, and no limit crosses the ceiling
/// (`subagents.go:67-70`, `subagent_view.go:187-192`).
pub fn transcript_window(after: i64, limit: i64) -> (usize, usize) {
    let limit = if limit <= 0 {
        TRANSCRIPT_PAGE_DEFAULT
    } else {
        (limit.max(0) as usize).min(TRANSCRIPT_PAGE_MAX)
    };
    (after.max(0) as usize, limit)
}

/// Whether a page is being written now (Go `subagent_view.go:198-201`): the
/// record's own word rather than the corrected state, because a run is marked
/// complete a moment before its owner lets go of it.
pub fn transcript_is_live(status: &str, live_session: bool) -> bool {
    live_session && status.trim() == RunState::Running.as_str()
}

/// One page of a run's conversation (Go `delegation.RunTranscript`).
#[derive(Debug, Clone)]
pub struct SubagentRunTranscript {
    pub run: SubagentRun,
    pub messages: Vec<Message>,
    pub after: usize,
    /// Where the following page starts.
    pub next: usize,
    /// How many messages exist now.
    pub total: usize,
    pub live: bool,
}

impl SubagentRunTranscript {
    /// Builds the page from what was read, so the indices come from the same
    /// read as the messages and never from a second look.
    pub fn page(
        run: SubagentRun,
        after: usize,
        total: usize,
        live: bool,
        messages: Vec<Message>,
    ) -> Self {
        let next = after + messages.len();
        Self {
            run,
            messages,
            after,
            next,
            total,
            live,
        }
    }
}

/// The registry a frontend reads delegated runs from. `HubDelegation` is the
/// only object that knows which references this process holds, so it is the
/// producer; `None` at the mount keeps the listings empty rather than invented.
pub trait SubagentRunRegistry: Send + Sync {
    /// Every run the conversation spawned, newest first (Go `Runs`).
    fn runs(
        &self,
        parent_session: &str,
        workspace_root: &str,
    ) -> Result<Vec<SubagentRun>, DelegationError>;
    /// Only the runs this process is executing now (Go `LiveRuns`), which is
    /// what a panel polls and must not cost the whole store.
    fn live_runs(
        &self,
        parent_session: &str,
        workspace_root: &str,
    ) -> Result<Vec<SubagentRun>, DelegationError>;
    /// One page of a run's conversation after the owner check (Go `Transcript`).
    fn transcript(
        &self,
        reference: &str,
        parent_session: &str,
        workspace_root: &str,
        after: i64,
        limit: i64,
    ) -> Result<SubagentRunTranscript, DelegationError>;
}

/// Call-context binding carrying the persisted parent session (Go
/// `agent.ParentSession(ctx)`).
pub struct ParentSessionBinding {
    pub session: String,
}

/// Reads the parent session off the call context, when the host bound one.
/// Production installs one composite `CallBindings` value, so that shape is
/// read first; the standalone binding stays valid for hosts carrying only the
/// session (Go's independent context values).
pub fn parent_session_from(ctx: &CallContext) -> Option<String> {
    let value = ctx.value()?;
    if let Some(bindings) = value.downcast_ref::<crate::CallBindings>() {
        return bindings.parent_session.clone();
    }
    value
        .downcast_ref::<ParentSessionBinding>()
        .map(|b| b.session.clone())
}

/// The provider-visible id of the call being executed (Go `parentID` from
/// `agent.CallContext(ctx)`), read off the composite bindings the loop installs.
/// A standalone `ParentSessionBinding` names no call, so it carries none.
pub fn parent_call_id_from(ctx: &CallContext) -> Option<String> {
    ctx.value()?
        .downcast_ref::<crate::CallBindings>()
        .and_then(|bindings| bindings.parent_tool_call_id.clone())
}

/// The id of the turn the call runs inside (Go `delegation.TurnIdentity(ctx)`),
/// read off the composite bindings the loop installs. A standalone
/// `ParentSessionBinding` names no turn, so it carries none.
pub fn parent_turn_from(ctx: &CallContext) -> Option<String> {
    ctx.value()?
        .downcast_ref::<crate::CallBindings>()
        .and_then(|bindings| bindings.parent_turn.clone())
}

/// A capability marker for byte-offset paged readers (Go `tool.Paged`).
pub trait PagedTool: Capability {
    fn paged(&self) -> bool;
}

/// The `read_subagent_result` tool.
#[derive(Clone, Default)]
pub struct SubagentResultTool {
    store: Option<Arc<dyn SubagentResultStore>>,
    workspace_root: String,
}

impl SubagentResultTool {
    /// Binds the optional store seam and workspace root for the lineage check.
    pub fn new(store: Option<Arc<dyn SubagentResultStore>>, workspace_root: String) -> Self {
        Self {
            store,
            workspace_root,
        }
    }
}

const RESULT_SCHEMA: &str = r#"{"type":"object","properties":{"ref":{"type":"string","description":"The sa_... value from a Subagent reference line."},"offset_bytes":{"type":"integer","description":"UTF-8 byte offset to start reading from. Omit for the beginning; use next_offset_bytes from the previous page.","minimum":0},"limit_bytes":{"type":"integer","description":"Maximum UTF-8 bytes to return. Defaults to 12288 and is capped at 24576.","minimum":1,"maximum":24576}},"required":["ref"]}"#;

impl Tool for SubagentResultTool {
    fn name(&self) -> &str {
        SUBAGENT_RESULT_TOOL_NAME
    }

    fn description(&self) -> &str {
        // Surface 7 of the legacy-name contract: the description still names
        // the legacy delegation sources (`task`, `parallel_tasks`, `fleet`),
        // so it is held to the one recognized constant rather than a second
        // copy of the sentence.
        crate::builtin::legacy_names::READ_SUBAGENT_RESULT_DESCRIPTION
    }

    fn schema(&self) -> Value {
        serde_json::from_str(RESULT_SCHEMA).expect("the result schema is valid JSON")
    }

    fn execute(&self, ctx: &CallContext, args: &Value) -> ToolResult {
        let root = args
            .as_object()
            .ok_or_else(|| std::io::Error::other("invalid args: not an object"))?;
        reject_unknown(root, &["ref", "offset_bytes", "limit_bytes"])?;

        let reference = root
            .get("ref")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim()
            .to_owned();
        if reference.is_empty() {
            return Err(Box::new(std::io::Error::other("ref is required")));
        }
        let offset = root
            .get("offset_bytes")
            .and_then(Value::as_i64)
            .unwrap_or(0);
        if offset < 0 {
            return Err(Box::new(std::io::Error::other(
                "offset_bytes must be non-negative",
            )));
        }
        let mut limit = root.get("limit_bytes").and_then(Value::as_i64).unwrap_or(0);
        if limit == 0 {
            limit = SUBAGENT_RESULT_DEFAULT_BYTES as i64;
        }
        if limit < 1 || limit > SUBAGENT_RESULT_MAX_BYTES as i64 {
            return Err(Box::new(std::io::Error::other(format!(
                "limit_bytes must be between 1 and {SUBAGENT_RESULT_MAX_BYTES}"
            ))));
        }

        let Some(store) = &self.store else {
            return Err(Box::new(DelegationError::StoreUnavailable));
        };
        let Some(parent_session) = parent_session_from(ctx) else {
            return Err(Box::new(DelegationError::ParentSessionUnbound));
        };

        let (answer, status) =
            store.read_result(&reference, &parent_session, &self.workspace_root)?;
        let offset = offset as usize;
        let limit = limit as usize;
        if offset > answer.len() {
            return Err(Box::new(std::io::Error::other(format!(
                "offset_bytes {offset} exceeds result size {}",
                answer.len()
            ))));
        }
        if offset < answer.len() && !answer.is_char_boundary(offset) {
            return Err(Box::new(std::io::Error::other(format!(
                "offset_bytes {offset} is not at a UTF-8 character boundary; use next_offset_bytes from the previous page"
            ))));
        }
        let mut end = (offset + limit).min(answer.len());
        while end > offset && end < answer.len() && !answer.is_char_boundary(end) {
            end -= 1;
        }

        let mut body = format!(
            "Subagent result {reference} (status={status}, bytes {offset}-{end} of {}):\n",
            answer.len()
        );
        body.push_str(&answer[offset..end]);
        if end < answer.len() {
            body.push_str(&format!(
                "\n\nMore remains. Call read_subagent_result with ref=\"{reference}\" and offset_bytes={end}."
            ));
        } else {
            body.push_str("\n\nEnd of subagent result.");
        }
        Ok(body)
    }

    fn read_only(&self) -> bool {
        true
    }

    fn capabilities(&self) -> CapabilitySet {
        CapabilitySet::default()
            .with(
                "plan_mode_safe",
                Arc::new(ResultPlanSafe) as Arc<dyn PlanModeClassifier>,
            )
            .with("paged", Arc::new(ResultPaged) as Arc<dyn PagedTool>)
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

struct ResultPlanSafe;
impl Capability for ResultPlanSafe {}
impl PlanModeClassifier for ResultPlanSafe {
    fn plan_mode_safe(&self) -> bool {
        true
    }
}

struct ResultPaged;
impl Capability for ResultPaged {}
impl PagedTool for ResultPaged {
    fn paged(&self) -> bool {
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::abi::CallContext;

    #[derive(Default)]
    struct StubRunner {
        outputs: Vec<RunOutput>,
    }

    impl DelegationRunner for StubRunner {
        fn run(&self, _ctx: &CallContext, spec: &RunSpec) -> Result<RunOutput, DelegationError> {
            Ok(self.outputs.get(spec.index).cloned().unwrap_or_default())
        }
    }

    #[test]
    fn spawn_card_flags_and_alias_match_go() {
        let tool = SpawnTool::default();
        assert_eq!(tool.name(), SPAWN_TOOL_NAME);
        assert!(!tool.read_only());
        assert!(
            tool.capabilities()
                .get::<dyn PlanModeClassifier>()
                .unwrap()
                .plan_mode_safe()
        );
        assert_eq!(
            tool.capabilities()
                .get::<dyn CapabilityAliased>()
                .unwrap()
                .capability_aliases(),
            vec!["task:subagent".to_owned()]
        );
    }

    #[test]
    fn spawn_without_runner_fails_closed() {
        let tool = SpawnTool::default();
        let args = serde_json::json!({ "tasks": [{ "title": "t", "task": "find x" }] });
        let err = tool.execute(&CallContext::new(), &args).unwrap_err();
        assert!(err.to_string().contains("sub-agents are not available"));
    }

    #[test]
    fn spawn_validates_shape_budget_and_result_shape() {
        let runner = Arc::new(StubRunner {
            outputs: vec![RunOutput {
                reference: "sa_1".to_owned(),
                answer: "hello world".to_owned(),
                read: vec!["a.rs".to_owned()],
                wrote: vec![],
            }],
        });
        let tool = SpawnTool::new(Some(runner));

        let empty = tool.execute(&CallContext::new(), &serde_json::json!({ "tasks": [] }));
        assert!(
            empty
                .unwrap_err()
                .to_string()
                .contains("tasks must not be empty")
        );

        let over_tasks: Vec<Value> = (0..9)
            .map(|_| serde_json::json!({ "title": "t", "task": "x" }))
            .collect();
        let over = tool.execute(
            &CallContext::new(),
            &serde_json::json!({ "tasks": over_tasks }),
        );
        assert!(over.unwrap_err().to_string().contains("at most 8 tasks"));

        let no_text = tool.execute(
            &CallContext::new(),
            &serde_json::json!({ "tasks": [{ "title": "t", "task": "  " }] }),
        );
        assert!(
            no_text
                .unwrap_err()
                .to_string()
                .contains("task 1 has no task text")
        );

        let unknown = tool.execute(
            &CallContext::new(),
            &serde_json::json!({ "tasks": [{ "title": "t", "task": "x" }], "bogus": 1 }),
        );
        assert!(unknown.unwrap_err().to_string().contains("unknown field"));

        let ok = tool
            .execute(
                &CallContext::new(),
                &serde_json::json!({ "tasks": [{ "title": "t", "task": "find x" }] }),
            )
            .unwrap();
        let body: Value = serde_json::from_str(&ok).unwrap();
        let agent = &body["agents"][0];
        assert_eq!(agent["title"], "t");
        assert_eq!(agent["ref"], "sa_1");
        assert_eq!(agent["chars"], 11);
        assert!(!agent["more"].as_bool().unwrap_or(false));
        assert_eq!(agent["read"][0], "a.rs");
    }

    #[test]
    fn head_budget_scales_with_task_count() {
        // 8 tasks: 8000/8 = 1000, inside [600, 2000].
        assert_eq!((8000 / 8).clamp(600, 2000), 1000);
        // 1 task: 8000 clamped to 2000.
        assert_eq!(8000usize.clamp(600, 2000), 2000);
    }

    struct StubStore {
        answer: String,
        status: String,
    }

    impl SubagentResultStore for StubStore {
        fn read_result(
            &self,
            _reference: &str,
            _parent_session: &str,
            _workspace_root: &str,
        ) -> Result<(String, String), DelegationError> {
            Ok((self.answer.clone(), self.status.clone()))
        }
    }

    fn ctx_with_session() -> CallContext {
        CallContext::new().with_value(Arc::new(ParentSessionBinding {
            session: "parent-1".to_owned(),
        }))
    }

    #[test]
    fn result_tool_reads_pages_and_renders_boundaries() {
        let store = Arc::new(StubStore {
            answer: "héllo world".to_owned(),
            status: "completed".to_owned(),
        });
        let tool = SubagentResultTool::new(Some(store), String::new());
        let page = tool
            .execute(
                &ctx_with_session(),
                &serde_json::json!({ "ref": "sa_1", "limit_bytes": 4 }),
            )
            .unwrap();
        assert!(page.starts_with("Subagent result sa_1 (status=completed, bytes 0-4 of 12):"));
        assert!(page.contains("More remains"));
        assert!(page.contains("offset_bytes=4"));

        let tail = tool
            .execute(
                &ctx_with_session(),
                &serde_json::json!({ "ref": "sa_1", "offset_bytes": 4 }),
            )
            .unwrap();
        assert!(tail.ends_with("End of subagent result."));
    }

    #[test]
    fn result_tool_refuses_bad_args_and_missing_seams() {
        let tool = SubagentResultTool::default();
        let no_ref = tool.execute(&ctx_with_session(), &serde_json::json!({}));
        assert!(no_ref.unwrap_err().to_string().contains("ref is required"));

        let negative = tool.execute(
            &ctx_with_session(),
            &serde_json::json!({ "ref": "sa_1", "offset_bytes": -1 }),
        );
        assert!(negative.unwrap_err().to_string().contains("non-negative"));

        let limit = tool.execute(
            &ctx_with_session(),
            &serde_json::json!({ "ref": "sa_1", "limit_bytes": 99999 }),
        );
        assert!(
            limit
                .unwrap_err()
                .to_string()
                .contains("between 1 and 24576")
        );

        let no_store = SubagentResultTool::default();
        let err = no_store
            .execute(&ctx_with_session(), &serde_json::json!({ "ref": "sa_1" }))
            .unwrap_err();
        assert!(err.to_string().contains("storage is not available"));

        let store = Arc::new(StubStore {
            answer: "x".to_owned(),
            status: "completed".to_owned(),
        });
        let no_parent = SubagentResultTool::new(Some(store), String::new())
            .execute(&CallContext::new(), &serde_json::json!({ "ref": "sa_1" }));
        assert!(
            no_parent
                .unwrap_err()
                .to_string()
                .contains("persisted parent session")
        );
    }

    #[test]
    fn result_tool_rejects_offset_past_end_and_half_character() {
        let store = Arc::new(StubStore {
            answer: "héllo".to_owned(),
            status: "completed".to_owned(),
        });
        let tool = SubagentResultTool::new(Some(store), String::new());
        let past = tool.execute(
            &ctx_with_session(),
            &serde_json::json!({ "ref": "sa_1", "offset_bytes": 100 }),
        );
        assert!(
            past.unwrap_err()
                .to_string()
                .contains("exceeds result size")
        );

        // 'é' spans bytes 1..3; offset 2 sits mid-character.
        let half = tool.execute(
            &ctx_with_session(),
            &serde_json::json!({ "ref": "sa_1", "offset_bytes": 2 }),
        );
        assert!(
            half.unwrap_err()
                .to_string()
                .contains("UTF-8 character boundary")
        );
    }
}
