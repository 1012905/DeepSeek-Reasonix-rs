//! The interrupted-execution context and the execution-graph snapshot's
//! evidence (Go: `session/control/execution_test.go`, `execution_graph.go`).

use std::path::Path;

use reasonix_state::execjournal::{self, Opening, WorkerSpec};
use reasonix_state::sessionstore::subagent_records::{
    ContextCapsule, SubagentMeta, SubagentStatus, subagents_dir,
};

use super::{execution_graph, interrupted_execution_block, interrupted_execution_context};

fn tempdir() -> tempfile::TempDir {
    let base = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../..")
        .join("target")
        .join("test-tmp");
    std::fs::create_dir_all(&base).expect("create test-tmp base");
    tempfile::Builder::new()
        .prefix(".tmpexecution")
        .tempdir_in(&base)
        .expect("create execution test temp dir")
}

fn session_path(dir: &Path) -> std::path::PathBuf {
    dir.join("session.jsonl")
}

fn write_subagent_meta(
    dir: &Path,
    r#ref: &str,
    parent_session: &str,
    execution_id: &str,
    status: SubagentStatus,
) {
    let subagents = subagents_dir(dir);
    std::fs::create_dir_all(&subagents).expect("create subagents dir");
    let meta = SubagentMeta {
        r#ref: r#ref.to_string(),
        created_at: reasonix_state::sessionstore::eventlog::record::CreatedAt::now(),
        updated_at: reasonix_state::sessionstore::eventlog::record::CreatedAt::now(),
        status,
        terminal_reason: String::new(),
        kind: "task".into(),
        name: "child".into(),
        execution_id: execution_id.to_string(),
        workspace_root: String::new(),
        parent_session: parent_session.to_string(),
        parent_tool_call_id: String::new(),
        parent_turn: String::new(),
        forked_from: String::new(),
        system_prompt_hash: String::new(),
        tool_scope: Vec::new(),
        tool_schema_hash: String::new(),
        model: String::new(),
        effort: String::new(),
        capsule: ContextCapsule::default(),
        capsule_hash: String::new(),
    };
    let body = reasonix_contract::gojson::marshal(&meta).expect("marshal meta");
    std::fs::write(subagents.join(format!("{}.meta.json", r#ref)), body).expect("write meta");
}

#[test]
fn an_interrupted_execution_names_itself_and_its_interruption() {
    let dir = tempdir();
    let path = session_path(dir.path());
    execjournal::open(
        &path,
        &Opening {
            id: "call/a".into(),
            name: "research".into(),
            grant: "read".into(),
            ..Opening::default()
        },
    )
    .expect("open");
    execjournal::disown(&path);
    let context = interrupted_execution_context(&path).expect("a context block");
    assert!(context.starts_with("<interrupted-execution>\n"));
    assert!(context.contains("- call/a: research (read) — interrupted-before-start"));
    assert!(context.ends_with("</interrupted-execution>"));
    assert!(context.contains("anything still wanted has to be delegated again"));
}

#[test]
fn an_execution_that_reached_a_slot_says_so() {
    let dir = tempdir();
    let path = session_path(dir.path());
    execjournal::open(
        &path,
        &Opening {
            id: "call/ran".into(),
            ..Opening::default()
        },
    )
    .expect("open");
    execjournal::start(&path, "call/ran").expect("start");
    execjournal::disown(&path);
    let context = interrupted_execution_context(&path).expect("a context block");
    assert!(context.contains("interrupted-during-execution"));
}

#[test]
fn a_dependency_and_a_refusal_are_named_in_the_block() {
    let dir = tempdir();
    let path = session_path(dir.path());
    execjournal::open(
        &path,
        &Opening {
            id: "call/a".into(),
            depends_on: vec!["call/up".into()],
            ..Opening::default()
        },
    )
    .expect("open");
    execjournal::queue(&path, "call/a", "slots").expect("queue");
    execjournal::disown(&path);
    let block = interrupted_execution_block(&execjournal::interrupted(&path));
    assert!(block.contains("which declared it may not start before call/up"));
    assert!(block.contains("it was ready and the scheduler first refused it: slots"));
}

#[test]
fn no_interruption_means_no_context_block() {
    let dir = tempdir();
    let path = session_path(dir.path());
    assert!(interrupted_execution_context(&path).is_none());
}

#[test]
fn the_graph_joins_the_journal_to_the_sub_agent_store() {
    let dir = tempdir();
    let path = session_path(dir.path());
    execjournal::open(
        &path,
        &Opening {
            id: "call/a".into(),
            group: "call".into(),
            worker: Some(WorkerSpec {
                model: "m".into(),
                effort: "low".into(),
            }),
            ..Opening::default()
        },
    )
    .expect("open");
    write_subagent_meta(
        dir.path(),
        "sa_1",
        "session",
        "call/a",
        SubagentStatus::Completed,
    );
    let snapshot = execution_graph(&path, dir.path());
    assert_eq!(snapshot.graph.nodes.len(), 2);
    let worker = snapshot
        .graph
        .nodes
        .iter()
        .find(|node| node.id == "call/a")
        .expect("the execution node");
    assert_eq!(worker.state, "completed");
    assert_eq!(worker.model, "m");
    assert_eq!(worker.r#ref, "sa_1");
    assert!(snapshot.interruptions.is_empty());
    assert!(snapshot.identity_unknown.is_empty());
}

#[test]
fn an_execution_with_no_owner_is_reported_as_an_interruption() {
    let dir = tempdir();
    let path = session_path(dir.path());
    execjournal::open(
        &path,
        &Opening {
            id: "call/a".into(),
            ..Opening::default()
        },
    )
    .expect("open");
    execjournal::disown(&path);
    let snapshot = execution_graph(&path, dir.path());
    assert_eq!(snapshot.interruptions.len(), 1);
    assert_eq!(snapshot.interruptions[0].execution, "call/a");
    assert_eq!(snapshot.interruptions[0].kind, "interrupted-before-start");
    assert_eq!(snapshot.identity_unknown, vec!["call/a".to_string()]);
}

#[test]
fn a_record_that_names_no_execution_leaves_the_outcome_unknown() {
    let dir = tempdir();
    let path = session_path(dir.path());
    execjournal::open(
        &path,
        &Opening {
            id: "call/a".into(),
            ..Opening::default()
        },
    )
    .expect("open");
    write_subagent_meta(dir.path(), "sa_1", "session", "", SubagentStatus::Completed);
    // The record names no execution and no parent call: the outcome stays
    // unknown rather than borrowed.
    let snapshot = execution_graph(&path, dir.path());
    let worker = snapshot
        .graph
        .nodes
        .iter()
        .find(|node| node.id == "call/a")
        .expect("the execution node");
    assert_eq!(worker.state, "pending");
    assert!(worker.r#ref.is_empty());
}
