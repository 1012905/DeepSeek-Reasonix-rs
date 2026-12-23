//! The interrupted-execution context and the execution-graph snapshot
//! (Go: `internal/session/control/execution.go`, `execution_graph.go`,
//! docs/contracts/session-format.md §20.4).

use std::collections::BTreeSet;
use std::path::Path;

use reasonix_contract::agentgraph::Graph;
use reasonix_state::execgraph::{self, ChildOutcome};
use reasonix_state::execjournal::{self, Entry};
use reasonix_state::sessionstore::subagent_records::{SubagentArtifact, list_subagents_by_parent};

/// The run graph as the session's durable facts justify it, recomputed on
/// demand. It is the authority a reader starts from; the delta stream is a
/// low-latency projection of the same facts, not a history to replay.
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct ExecutionGraphSnapshot {
    pub graph: Graph,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub interruptions: Vec<ExecutionInterruption>,
    /// The executions whose worker layer was never recorded. Their model and
    /// effort read empty for a different reason than an inheritance does.
    #[serde(
        rename = "identityUnknown",
        default,
        skip_serializing_if = "Vec::is_empty"
    )]
    pub identity_unknown: Vec<String>,
}

/// One execution the host found open with nobody running it.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ExecutionInterruption {
    pub execution: String,
    pub kind: String,
}

/// Rebuilds the run graph from what survived: the journal for how each
/// delegation entered orchestration, the sub-agent store for what happened to
/// the ones that ran, and this process's own claims for what is still live.
pub fn execution_graph(session_path: &Path, session_dir: &Path) -> ExecutionGraphSnapshot {
    let session_path = session_path.to_string_lossy().into_owned();
    if session_path.trim().is_empty() {
        return ExecutionGraphSnapshot::default();
    }
    let path = Path::new(&session_path);
    let history = execjournal::history(path);
    let children = execution_children(session_dir, &session_path, &history);
    let rebuilt = execgraph::rebuild(
        &history,
        &children,
        Some(&|id: &str| execjournal::live(path, id)),
    );
    let mut out = ExecutionGraphSnapshot {
        graph: rebuilt.graph,
        identity_unknown: rebuilt.legacy_identity,
        ..ExecutionGraphSnapshot::default()
    };
    for interruption in rebuilt.interrupted {
        let kind = if interruption.started {
            execjournal::INTERRUPTED_DURING_EXECUTION
        } else {
            execjournal::INTERRUPTED_BEFORE_START
        };
        out.interruptions.push(ExecutionInterruption {
            execution: interruption.execution,
            kind: kind.to_string(),
        });
    }
    out
}

/// Maps the store's records onto the fold's input, on a join key that is
/// resolved rather than assumed. An unreadable store, and a record nothing
/// places, both leave outcomes unknown rather than borrowed.
fn execution_children(
    session_dir: &Path,
    session_path: &str,
    history: &[Entry],
) -> Vec<ChildOutcome> {
    let artifacts: Vec<SubagentArtifact> =
        match list_subagents_by_parent(session_dir, &parent_session_of(session_path)) {
            Ok(artifacts) => artifacts,
            Err(_) => return Vec::new(),
        };
    let opened: BTreeSet<&str> = history.iter().map(|entry| entry.id.as_str()).collect();
    artifacts
        .into_iter()
        .map(|artifact| {
            let identity = resolve_execution_identity(&artifact, &opened);
            ChildOutcome {
                execution: identity,
                r#ref: artifact.r#ref,
                status: artifact.meta.status.as_str().to_string(),
            }
        })
        .collect()
}

/// The execution a sub-agent record belongs to. A record that names its
/// execution says so; a record written before the two were told apart falls
/// back to the provider-visible call it descends from, and only when that
/// call is an execution the journal opened.
fn resolve_execution_identity(artifact: &SubagentArtifact, opened: &BTreeSet<&str>) -> String {
    let recorded = artifact.meta.execution_id.trim();
    if !recorded.is_empty() {
        return recorded.to_string();
    }
    let parent = artifact.meta.parent_tool_call_id.trim();
    if parent.is_empty() || !opened.contains(parent) {
        return String::new();
    }
    parent.to_string()
}

/// The id a child records for its parent: the transcript's stem, which is how
/// the store's records join the journal's executions.
pub(crate) fn parent_session_of(path: &str) -> String {
    let base = path.rsplit(['/', '\\']).next().unwrap_or(path);
    base.strip_suffix(".jsonl").unwrap_or(base).to_string()
}

/// The delegations this session recorded and never settled, with no owner
/// left in this process: durable evidence that work was opened and cut, never
/// a handle to resume it.
pub fn interrupted_executions(session_path: &Path) -> Vec<Entry> {
    execjournal::interrupted(session_path)
}

/// What the host owes the next request about delegations that did not finish.
/// It states provenance, not a continuation.
pub fn interrupted_execution_context(session_path: &Path) -> Option<String> {
    let interrupted = interrupted_executions(session_path);
    if interrupted.is_empty() {
        return None;
    }
    Some(interrupted_execution_block(&interrupted))
}

/// Renders them for the model. Every entry is named, because a block that
/// says work was cut without saying which leaves the model to guess at scope.
pub fn interrupted_execution_block(interrupted: &[Entry]) -> String {
    let mut block = String::new();
    block.push_str("<interrupted-execution>\n");
    block
        .push_str("A previous run opened delegated work and ended before that work was settled.\n");
    for item in interrupted {
        block.push_str("\n- ");
        block.push_str(&item.id);
        let name = item.name.trim();
        if !name.is_empty() {
            block.push_str(": ");
            block.push_str(name);
        }
        if !item.grant.is_empty() {
            block.push_str(" (");
            block.push_str(&item.grant);
            block.push(')');
        }
        block.push_str(" — ");
        block.push_str(item.interruption());
        if !item.depends_on.is_empty() && !item.started() {
            block.push_str(", which declared it may not start before ");
            block.push_str(&item.depends_on.join(", "));
        }
        if !item.started() && item.queued() {
            block.push_str("; it was ready and the scheduler first refused it: ");
            block.push_str(&item.cause);
        }
    }
    block.push_str("\n\nNone can be resumed and none were restarted. One marked ");
    block.push_str(execjournal::INTERRUPTED_BEFORE_START);
    block.push_str(" never reached a slot, so nothing it would have done was done. One marked ");
    block.push_str(execjournal::INTERRUPTED_DURING_EXECUTION);
    block.push_str(" was executing: whatever it had already written stands, and whatever it had ");
    block.push_str("not is simply undone. Treat this as context for what may be half-finished, ");
    block.push_str("not as work to continue: anything still wanted has to be delegated again.\n");
    block.push_str("</interrupted-execution>");
    block
}

#[cfg(test)]
mod tests;
