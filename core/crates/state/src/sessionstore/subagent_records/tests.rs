//! The sub-agent records' evidence (Go: `sessionstore/subagent_records.go`).

use std::path::Path;

use super::{
    ContextCapsule, InheritedContext, SubagentMeta, SubagentStatus, list_subagents_by_parent,
    subagents_dir, valid_subagent_ref,
};
use crate::sessionstore::eventlog::record::CreatedAt;

fn tempdir() -> tempfile::TempDir {
    let base = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../..")
        .join("target")
        .join("test-tmp");
    std::fs::create_dir_all(&base).expect("create test-tmp base");
    tempfile::Builder::new()
        .prefix(".tmpsubagents")
        .tempdir_in(&base)
        .expect("create subagent test temp dir")
}

fn meta(parent: &str) -> SubagentMeta {
    SubagentMeta {
        r#ref: "sa_1".into(),
        created_at: CreatedAt::now(),
        updated_at: CreatedAt::now(),
        status: SubagentStatus::Completed,
        terminal_reason: String::new(),
        kind: "task".into(),
        name: "research".into(),
        execution_id: "call/1".into(),
        workspace_root: "/tmp".into(),
        parent_session: parent.into(),
        parent_tool_call_id: "call/0".into(),
        parent_turn: "turn-1".into(),
        forked_from: String::new(),
        system_prompt_hash: "sha".into(),
        tool_scope: vec!["read".into()],
        tool_schema_hash: "schema".into(),
        model: "m".into(),
        effort: "low".into(),
        capsule: ContextCapsule::default(),
        capsule_hash: "cap".into(),
    }
}

fn write_meta(dir: &Path, name: &str, meta: &SubagentMeta) {
    let subagents = subagents_dir(dir);
    std::fs::create_dir_all(&subagents).expect("create subagents dir");
    let body = reasonix_contract::gojson::marshal(meta).expect("marshal meta");
    std::fs::write(subagents.join(name), body).expect("write meta");
}

#[test]
fn a_reference_names_a_sub_agent_record() {
    assert!(valid_subagent_ref("sa_abc-123_XY"));
    assert!(!valid_subagent_ref("sb_abc"));
    assert!(!valid_subagent_ref("sa_abc.def"));
    assert!(!valid_subagent_ref(""));
}

#[test]
fn the_listing_returns_only_the_records_of_one_parent() {
    let dir = tempdir();
    write_meta(dir.path(), "sa_1.meta.json", &meta("parent-a"));
    write_meta(dir.path(), "sa_2.meta.json", &meta("parent-b"));
    let listed = list_subagents_by_parent(dir.path(), "parent-a").expect("list");
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].r#ref, "sa_1");
    assert_eq!(listed[0].meta.status, SubagentStatus::Completed);
    assert!(listed[0].session_path.ends_with("subagents/sa_1.jsonl"));
}

#[test]
fn an_undecodable_record_is_skipped_and_the_others_still_list() {
    let dir = tempdir();
    write_meta(dir.path(), "sa_1.meta.json", &meta("parent-a"));
    write_meta(dir.path(), "sa_2.meta.json", &meta("parent-a"));
    let subagents = subagents_dir(dir.path());
    std::fs::write(subagents.join("sa_2.meta.json"), b"{not json").expect("write broken meta");
    let listed = list_subagents_by_parent(dir.path(), "parent-a").expect("list");
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].r#ref, "sa_1");
}

#[test]
fn a_record_with_an_invalid_reference_is_not_listed() {
    let dir = tempdir();
    write_meta(dir.path(), "nope.meta.json", &meta("parent-a"));
    let listed = list_subagents_by_parent(dir.path(), "parent-a").expect("list");
    assert!(listed.is_empty());
}

#[test]
fn a_missing_directory_lists_nothing() {
    let dir = tempdir();
    let listed = list_subagents_by_parent(dir.path(), "parent-a").expect("list");
    assert!(listed.is_empty());
    let listed = list_subagents_by_parent(Path::new(""), "parent-a").expect("list");
    assert!(listed.is_empty());
    let listed = list_subagents_by_parent(dir.path(), "  ").expect("list");
    assert!(listed.is_empty());
}

#[test]
fn a_legacy_flag_decodes_to_a_named_nothing_source_list() {
    let legacy = r#"{"standingInstructions":true,"memory":false,"parentConversation":false,
        "goal":false,"plannerOutput":false,"upstream":true}"#;
    let context: InheritedContext = serde_json::from_str(legacy).expect("decode legacy");
    assert!(context.has_upstream());
    assert_eq!(context.upstream_from, Some(Vec::new()));
    assert!(context.standing_instructions);
}

#[test]
fn a_record_without_sources_decodes_to_none() {
    let plain = r#"{"standingInstructions":false,"memory":false,"parentConversation":false,
        "goal":false,"plannerOutput":false,"upstreamFrom":null}"#;
    let context: InheritedContext = serde_json::from_str(plain).expect("decode plain");
    assert!(!context.has_upstream());
}

#[test]
fn a_capsule_hash_is_stable_and_differs_between_runs() {
    let first = ContextCapsule {
        system_prompt_source: "base".into(),
        system_prompt_hash: "sha".into(),
        ..ContextCapsule::default()
    };
    let same = ContextCapsule {
        system_prompt_source: "base".into(),
        system_prompt_hash: "sha".into(),
        ..ContextCapsule::default()
    };
    let other = ContextCapsule {
        system_prompt_source: "other".into(),
        system_prompt_hash: "sha".into(),
        ..ContextCapsule::default()
    };
    assert_eq!(first.hash(), same.hash());
    assert_ne!(first.hash(), other.hash());
    assert_eq!(first.hash().len(), 64);
}
