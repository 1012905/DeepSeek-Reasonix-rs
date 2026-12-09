//! Rebuilds a run graph from durable facts (Go: `internal/state/execgraph`).
//!
//! The graph a process draws lives in its event stream and dies with it. What
//! outlives the process is the execution journal — how each delegation entered
//! orchestration, waited, started and was released — and the sub-agent store's
//! record of what happened to the children that ran. This module folds those
//! two, plus the set of executions this process still owns, into the same
//! vocabulary the live graph is drawn in.
//!
//! Two states are deliberately not reconstructed. An execution that was running
//! or waiting when its owner disappeared is not put back as running or queued —
//! the owner is gone, and a graph that showed either would be describing work
//! nobody is doing.

use std::collections::HashMap;

use reasonix_contract::agentgraph::{Delta, Edge, Graph, Node};

use crate::execjournal::Entry;

#[cfg(test)]
mod tests;

/// Child terminals, as the sub-agent store spells them.
pub const CHILD_COMPLETED: &str = "completed";
pub const CHILD_FAILED: &str = "failed";
pub const CHILD_CANCELLED: &str = "cancelled";

/// The node kinds the graph vocabulary names.
pub const KIND_GROUP: &str = "group";
pub const KIND_EXTERNAL: &str = "external";

/// The node states the graph vocabulary names.
pub const STATE_PENDING: &str = "pending";
pub const STATE_QUEUED: &str = "queued";
pub const STATE_RUNNING: &str = "running";
pub const STATE_COMPLETED: &str = "completed";
pub const STATE_ADOPTED: &str = "adopted";
pub const STATE_FAILED: &str = "failed";
pub const STATE_CANCELLED: &str = "cancelled";
pub const STATE_SKIPPED: &str = "skipped";

/// The edge kinds the graph vocabulary names.
pub const EDGE_SPAWN: &str = "spawn";
pub const EDGE_DEPENDS: &str = "depends";
pub const EDGE_CONTEXT: &str = "context";
pub const EDGE_ADOPT: &str = "adopt";

/// What the store kept about one child that actually ran, joined to the
/// journal by the execution it ran for.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ChildOutcome {
    pub execution: String,
    pub r#ref: String,
    pub status: String,
}

/// An execution whose owner disappeared. Started separates the two kinds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Interruption {
    pub execution: String,
    pub started: bool,
}

/// The graph the durable facts justify, and the executions no live state could
/// honestly be assigned to.
#[derive(Debug, Clone, Default)]
pub struct RebuildResult {
    pub graph: Graph,
    pub interrupted: Vec<Interruption>,
    /// The executions whose opening predates the worker record: empty because
    /// nothing was written, which a reader must not present as an inheritance.
    pub legacy_identity: Vec<String>,
}

/// Folds the durable facts into a graph. Order is deterministic: nodes follow
/// the order the executions were opened in, and edges follow their nodes.
pub fn rebuild(
    entries: &[Entry],
    children: &[ChildOutcome],
    owned: Option<&dyn Fn(&str) -> bool>,
) -> RebuildResult {
    let owned = owned.unwrap_or(&|_: &str| false);
    let mut by_execution: HashMap<&str, &ChildOutcome> = HashMap::new();
    for child in children {
        if !child.execution.is_empty() {
            by_execution.insert(child.execution.as_str(), child);
        }
    }
    let answered = answered_set(entries, &by_execution);

    let mut out = RebuildResult::default();
    for entry in entries {
        let child = by_execution
            .get(entry.id.as_str())
            .copied()
            .cloned()
            .unwrap_or_default();
        let (state, cut) = resolve_state(entry, &child.status, owned(&entry.id));
        if cut {
            out.interrupted.push(Interruption {
                execution: entry.id.clone(),
                started: entry.started(),
            });
        }
        if entry.worker.is_none() {
            out.legacy_identity.push(entry.id.clone());
        }
        let mut delta = Delta::default();
        delta.nodes.push(node_for(entry, &child, state));
        apply_delta(&mut out.graph, delta);
        apply_delta(&mut out.graph, edges_for(entry, &answered));
    }
    out
}

/// Decides what a node stands at, and whether the execution behind it was cut.
/// The order is the order of authority: an adoption declared itself at the
/// opening, the store owns what happened to anything that ran, and only what
/// neither of them settles is read off the lifecycle.
fn resolve_state(entry: &Entry, terminal: &str, live: bool) -> (&'static str, bool) {
    if entry.disposition == crate::execjournal::DISPOSITION_ADOPTED {
        return (STATE_ADOPTED, false);
    }
    if let Some(state) = terminal_state(terminal) {
        return (state, false);
    }
    if entry.settled_at.is_zero() {
        if !live {
            // Running or waiting with no owner. Neither state may be put back:
            // both describe work someone is doing, and nobody is.
            return ("", true);
        }
        if entry.started() {
            return (STATE_RUNNING, false);
        }
        if entry.queued() {
            return (STATE_QUEUED, false);
        }
        return (STATE_PENDING, false);
    }
    // Settled with nothing in the store: it never ran. Reaching the scheduler
    // and being released without admission is a cancellation; never reaching it
    // is a branch the orchestration cut.
    if entry.queued() {
        return (STATE_CANCELLED, false);
    }
    (STATE_SKIPPED, false)
}

fn terminal_state(status: &str) -> Option<&'static str> {
    match status {
        CHILD_COMPLETED => Some(STATE_COMPLETED),
        CHILD_FAILED => Some(STATE_FAILED),
        CHILD_CANCELLED => Some(STATE_CANCELLED),
        _ => None,
    }
}

/// Which executions hold an answer a dependent may start from. An adoption
/// says so on its own opening; everything else is the store's.
fn answered_set<'a>(
    entries: &'a [Entry],
    children: &HashMap<&'a str, &'a ChildOutcome>,
) -> HashMap<&'a str, bool> {
    let mut out = HashMap::new();
    for entry in entries {
        let completed = children
            .get(entry.id.as_str())
            .map(|child| child.status == CHILD_COMPLETED)
            .unwrap_or(false);
        out.insert(
            entry.id.as_str(),
            entry.disposition == crate::execjournal::DISPOSITION_ADOPTED || completed,
        );
    }
    out
}

fn node_for(entry: &Entry, child: &ChildOutcome, state: &'static str) -> Node {
    Node {
        id: entry.id.clone(),
        parent_id: entry.group.clone(),
        kind: entry.kind.clone(),
        state: state.to_string(),
        label: entry.name.clone(),
        grant: entry.grant.clone(),
        wait: entry.cause.clone(),
        r#ref: child.r#ref.clone(),
        model: entry
            .worker
            .as_ref()
            .map(|worker| worker.model.clone())
            .unwrap_or_default(),
        effort: entry
            .worker
            .as_ref()
            .map(|worker| worker.effort.clone())
            .unwrap_or_default(),
        queued_at: milli(entry.queued_at),
        started_at: milli(entry.started_at),
        ended_at: milli(entry.settled_at),
        ..Node::default()
    }
}

/// Draws everything the opening implies. Spawn and depends are stated
/// outright; adopt names the source the reuse came from; context is derived,
/// because an upstream that answered delivered its answer to whatever started
/// behind it.
fn edges_for(entry: &Entry, answered: &HashMap<&str, bool>) -> Delta {
    let mut delta = Delta::default();
    if !entry.group.is_empty() {
        delta.nodes.push(Node {
            id: entry.group.clone(),
            kind: KIND_GROUP.to_string(),
            ..Node::default()
        });
        delta.edges.push(Edge {
            from: entry.group.clone(),
            to: entry.id.clone(),
            kind: EDGE_SPAWN.to_string(),
        });
    }
    if !entry.adopted_from.is_empty() {
        delta.nodes.push(Node {
            id: entry.adopted_from.clone(),
            kind: KIND_EXTERNAL.to_string(),
            state: STATE_COMPLETED.to_string(),
            ..Node::default()
        });
        delta.edges.push(Edge {
            from: entry.adopted_from.clone(),
            to: entry.id.clone(),
            kind: EDGE_ADOPT.to_string(),
        });
    }
    for up in &entry.depends_on {
        delta.edges.push(Edge {
            from: up.clone(),
            to: entry.id.clone(),
            kind: EDGE_DEPENDS.to_string(),
        });
        if entry.started() && answered.get(up.as_str()).copied().unwrap_or(false) {
            delta.edges.push(Edge {
                from: up.clone(),
                to: entry.id.clone(),
                kind: EDGE_CONTEXT.to_string(),
            });
        }
    }
    delta
}

/// Folds one delta into the graph, mirroring Go `agentgraph.Graph.Apply`: a
/// node named again updates the one already there, and a repeated edge is the
/// same edge.
fn apply_delta(graph: &mut Graph, delta: Delta) {
    for node in delta.nodes {
        upsert(graph, node);
    }
    for edge in delta.edges {
        link(graph, edge);
    }
}

fn upsert(graph: &mut Graph, node: Node) {
    if node.id.is_empty() {
        return;
    }
    if let Some(existing) = graph.nodes.iter_mut().find(|n| n.id == node.id) {
        *existing = merge(existing.clone(), node);
        return;
    }
    graph.nodes.push(node);
}

/// Keeps what the graph already knew wherever the update says nothing, so an
/// outcome-only update cannot blank the identity an earlier delta declared.
fn merge(old: Node, update: Node) -> Node {
    let mut out = update;
    out.parent_id = or_text(&out.parent_id, &old.parent_id);
    out.kind = or_text(&out.kind, &old.kind);
    out.state = or_text(&out.state, &old.state);
    out.label = or_text(&out.label, &old.label);
    out.profile = or_text(&out.profile, &old.profile);
    out.model = or_text(&out.model, &old.model);
    out.effort = or_text(&out.effort, &old.effort);
    out.r#ref = or_text(&out.r#ref, &old.r#ref);
    out.err = or_text(&out.err, &old.err);
    out.grant = or_text(&out.grant, &old.grant);
    out.wait = or_text(&out.wait, &old.wait);
    out.queued_at = or_stamp(out.queued_at, old.queued_at);
    out.started_at = or_stamp(out.started_at, old.started_at);
    out.ended_at = or_stamp(out.ended_at, old.ended_at);
    out
}

fn link(graph: &mut Graph, edge: Edge) {
    if edge.from.is_empty() || edge.to.is_empty() || edge.kind.is_empty() || edge.from == edge.to {
        return;
    }
    if !graph.edges.contains(&edge) {
        graph.edges.push(edge);
    }
}

fn or_text(update: &str, old: &str) -> String {
    if update.is_empty() {
        old.to_string()
    } else {
        update.to_string()
    }
}

fn or_stamp(update: i64, old: i64) -> i64 {
    if update != 0 { update } else { old }
}

/// Renders a timestamp the way the graph carries them, keeping zero as zero:
/// the graph reads an absent stamp as "not learned yet".
fn milli(at: crate::sessionstore::eventlog::record::CreatedAt) -> i64 {
    if at.is_zero() {
        return 0;
    }
    at.get().timestamp_millis()
}
