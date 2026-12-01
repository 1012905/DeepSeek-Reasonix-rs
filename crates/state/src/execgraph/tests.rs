//! The run-graph rebuild's evidence (Go: `execgraph/rebuild_test.go`).

use reasonix_contract::agentgraph::Graph;

use super::{
    CHILD_CANCELLED, CHILD_COMPLETED, CHILD_FAILED, ChildOutcome, EDGE_ADOPT, EDGE_CONTEXT,
    EDGE_DEPENDS, EDGE_SPAWN, STATE_ADOPTED, STATE_CANCELLED, STATE_COMPLETED, STATE_FAILED,
    STATE_PENDING, STATE_QUEUED, STATE_RUNNING, STATE_SKIPPED, rebuild,
};
use crate::execjournal::{DISPOSITION_ADOPTED, Entry, WorkerSpec};

fn entry(id: &str) -> Entry {
    Entry {
        id: id.to_string(),
        ..Entry::default()
    }
}

fn started(id: &str) -> Entry {
    Entry {
        id: id.to_string(),
        started_at: crate::sessionstore::eventlog::record::CreatedAt::now(),
        ..Entry::default()
    }
}

fn queued(id: &str, cause: &str) -> Entry {
    Entry {
        id: id.to_string(),
        queued_at: crate::sessionstore::eventlog::record::CreatedAt::now(),
        cause: cause.to_string(),
        ..Entry::default()
    }
}

fn settled(id: &str) -> Entry {
    Entry {
        id: id.to_string(),
        settled_at: crate::sessionstore::eventlog::record::CreatedAt::now(),
        ..Entry::default()
    }
}

fn node_state(graph: &Graph, id: &str) -> String {
    graph
        .nodes
        .iter()
        .find(|node| node.id == id)
        .map(|node| node.state.clone())
        .unwrap_or_default()
}

fn edge_kinds(graph: &Graph, from: &str, to: &str) -> Vec<String> {
    graph
        .edges
        .iter()
        .filter(|edge| edge.from == from && edge.to == to)
        .map(|edge| edge.kind.clone())
        .collect()
}

#[test]
fn a_child_that_completed_answers_its_dependents() {
    let entries = vec![
        Entry {
            id: "call/up".into(),
            group: "call".into(),
            ..entry("call/up")
        },
        Entry {
            id: "call/down".into(),
            group: "call".into(),
            depends_on: vec!["call/up".into()],
            ..started("call/down")
        },
    ];
    let children = vec![ChildOutcome {
        execution: "call/up".into(),
        r#ref: "sa_1".into(),
        status: CHILD_COMPLETED.into(),
    }];
    let result = rebuild(&entries, &children, Some(&|_: &str| true));
    assert_eq!(node_state(&result.graph, "call/up"), STATE_COMPLETED);
    assert_eq!(node_state(&result.graph, "call/down"), STATE_RUNNING);
    let kinds = edge_kinds(&result.graph, "call/up", "call/down");
    assert!(kinds.contains(&EDGE_DEPENDS.to_string()));
    assert!(kinds.contains(&EDGE_CONTEXT.to_string()));
}

#[test]
fn a_child_that_failed_is_failed() {
    let entries = vec![entry("call/a")];
    let children = vec![ChildOutcome {
        execution: "call/a".into(),
        r#ref: "sa_1".into(),
        status: CHILD_FAILED.into(),
    }];
    let result = rebuild(&entries, &children, None);
    assert_eq!(node_state(&result.graph, "call/a"), STATE_FAILED);
}

#[test]
fn a_cancelled_child_is_cancelled() {
    let entries = vec![entry("call/a")];
    let children = vec![ChildOutcome {
        execution: "call/a".into(),
        r#ref: "sa_1".into(),
        status: CHILD_CANCELLED.into(),
    }];
    let result = rebuild(&entries, &children, None);
    assert_eq!(node_state(&result.graph, "call/a"), STATE_CANCELLED);
}

#[test]
fn an_adopted_opening_is_adopted_and_never_interrupted() {
    let entries = vec![Entry {
        id: "call/a".into(),
        disposition: DISPOSITION_ADOPTED.into(),
        adopted_from: "sa_src".into(),
        ..entry("call/a")
    }];
    let result = rebuild(&entries, &[], None);
    assert_eq!(node_state(&result.graph, "call/a"), STATE_ADOPTED);
    assert!(result.interrupted.is_empty());
    let kinds = edge_kinds(&result.graph, "sa_src", "call/a");
    assert!(kinds.contains(&EDGE_ADOPT.to_string()));
}

#[test]
fn an_open_execution_with_no_owner_is_an_interruption_with_no_state() {
    let entries = vec![started("call/a")];
    let result = rebuild(&entries, &[], None);
    assert_eq!(result.interrupted.len(), 1);
    assert!(result.interrupted[0].started);
    assert_eq!(node_state(&result.graph, "call/a"), "");
}

#[test]
fn an_open_execution_this_process_owns_is_running() {
    let entries = vec![started("call/a")];
    let result = rebuild(&entries, &[], Some(&|_: &str| true));
    assert!(result.interrupted.is_empty());
    assert_eq!(node_state(&result.graph, "call/a"), STATE_RUNNING);
}

#[test]
fn a_queued_execution_this_process_owns_is_queued() {
    let entries = vec![queued("call/a", "slots")];
    let result = rebuild(&entries, &[], Some(&|_: &str| true));
    assert_eq!(node_state(&result.graph, "call/a"), STATE_QUEUED);
    assert_eq!(result.graph.nodes[0].wait, "slots");
}

#[test]
fn an_execution_that_never_started_and_is_live_is_pending() {
    let entries = vec![entry("call/a")];
    let result = rebuild(&entries, &[], Some(&|_: &str| true));
    assert_eq!(node_state(&result.graph, "call/a"), STATE_PENDING);
}

#[test]
fn a_settled_execution_with_nothing_in_the_store_never_ran() {
    let entries = vec![settled("call/a")];
    let result = rebuild(&entries, &[], Some(&|_: &str| true));
    assert_eq!(node_state(&result.graph, "call/a"), STATE_SKIPPED);

    let entries = vec![{
        let mut e = queued("call/a", "slots");
        e.settled_at = crate::sessionstore::eventlog::record::CreatedAt::now();
        e
    }];
    let result = rebuild(&entries, &[], Some(&|_: &str| true));
    assert_eq!(node_state(&result.graph, "call/a"), STATE_CANCELLED);
}

#[test]
fn an_opening_without_a_worker_record_is_legacy_identity() {
    let entries = vec![entry("call/a")];
    let result = rebuild(&entries, &[], Some(&|_: &str| true));
    assert_eq!(result.legacy_identity, vec!["call/a".to_string()]);

    let entries = vec![Entry {
        id: "call/b".into(),
        worker: Some(WorkerSpec::default()),
        ..entry("call/b")
    }];
    let result = rebuild(&entries, &[], Some(&|_: &str| true));
    assert!(result.legacy_identity.is_empty());
}

#[test]
fn a_group_becomes_a_node_with_a_spawn_edge() {
    let entries = vec![Entry {
        id: "call/a".into(),
        group: "call".into(),
        ..entry("call/a")
    }];
    let result = rebuild(&entries, &[], Some(&|_: &str| true));
    assert!(result.graph.nodes.iter().any(|node| node.id == "call"));
    assert_eq!(
        edge_kinds(&result.graph, "call", "call/a"),
        vec![EDGE_SPAWN.to_string()]
    );
}

#[test]
fn the_worker_identity_comes_only_from_the_opening() {
    let entries = vec![Entry {
        id: "call/a".into(),
        worker: Some(WorkerSpec {
            model: "m".into(),
            effort: "low".into(),
        }),
        ..entry("call/a")
    }];
    let children = vec![ChildOutcome {
        execution: "call/a".into(),
        r#ref: "sa_1".into(),
        status: CHILD_COMPLETED.into(),
    }];
    let result = rebuild(&entries, &children, None);
    let node = result
        .graph
        .nodes
        .iter()
        .find(|n| n.id == "call/a")
        .unwrap();
    assert_eq!(node.model, "m");
    assert_eq!(node.effort, "low");
    assert_eq!(node.r#ref, "sa_1");
}
