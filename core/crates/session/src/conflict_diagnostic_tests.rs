//! The snapshot conflict diagnostic's evidence (Go:
//! `session/control/snapshot_conflict_diagnostic.go`).

use std::path::Path;

use reasonix_state::sessionstore::save_conflict::{
    SessionSnapshotConflictError, SessionSnapshotConflictKind,
};

use super::append_snapshot_conflict_diagnostic;

fn tempdir() -> tempfile::TempDir {
    let base = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../..")
        .join("target")
        .join("test-tmp");
    std::fs::create_dir_all(&base).expect("create test-tmp base");
    tempfile::Builder::new()
        .prefix(".tmpconflict")
        .tempdir_in(&base)
        .expect("create conflict test temp dir")
}

fn conflict(kind: SessionSnapshotConflictKind, diverged_at: i64) -> SessionSnapshotConflictError {
    SessionSnapshotConflictError {
        path: "session.jsonl".into(),
        kind,
        existing_messages: 7,
        snapshot_messages: 5,
        base_revision: 3,
        disk_revision: 4,
        diverged_at,
        disk_role: "assistant".into(),
        snapshot_role: "tool".into(),
    }
}

fn read_lines(path: &Path) -> Vec<String> {
    let log = reasonix_state::store::naming::session_conflict_log(path);
    match std::fs::read_to_string(&log) {
        Ok(text) => text
            .lines()
            .filter(|line| !line.trim().is_empty())
            .map(|line| line.to_string())
            .collect(),
        Err(_) => Vec::new(),
    }
}

#[test]
fn a_conflict_is_recorded_with_its_divergence_and_roles() {
    let dir = tempdir();
    let path = dir.path().join("session.jsonl");
    std::fs::write(&path, b"").expect("write transcript");
    append_snapshot_conflict_diagnostic(
        &path,
        "save",
        "refused",
        Some(&conflict(SessionSnapshotConflictKind::Diverged, 2)),
        &dir.path().join("recovery.jsonl"),
        false,
    );
    let lines = read_lines(&path);
    assert_eq!(lines.len(), 1);
    let record: serde_json::Value = serde_json::from_str(&lines[0]).expect("decode record");
    assert_eq!(record["mode"], "save");
    assert_eq!(record["outcome"], "refused");
    assert_eq!(record["kind"], "diverged");
    assert_eq!(record["diverged_at"], 2);
    assert_eq!(record["disk_role"], "assistant");
    assert_eq!(record["snapshot_role"], "tool");
    assert_eq!(record["disk_messages"], 7);
    assert_eq!(record["snapshot_messages"], 5);
    assert_eq!(record["base_revision"], 3);
    assert_eq!(record["disk_revision"], 4);
    assert_eq!(record["recovery_branch_id"], "recovery");
    assert!(record.get("existing_recovery").is_none());
}

#[test]
fn a_repeated_conflict_for_the_same_revision_is_written_once() {
    let dir = tempdir();
    let path = dir.path().join("session.jsonl");
    std::fs::write(&path, b"").expect("write transcript");
    let conflict = conflict(SessionSnapshotConflictKind::Diverged, 2);
    append_snapshot_conflict_diagnostic(
        &path,
        "save",
        "refused",
        Some(&conflict),
        &dir.path().join("recovery.jsonl"),
        false,
    );
    append_snapshot_conflict_diagnostic(
        &path,
        "save",
        "refused",
        Some(&conflict),
        &dir.path().join("recovery.jsonl"),
        false,
    );
    assert_eq!(read_lines(&path).len(), 1);
}

#[test]
fn a_conflict_without_a_conflict_error_still_records_the_line() {
    let dir = tempdir();
    let path = dir.path().join("session.jsonl");
    std::fs::write(&path, b"").expect("write transcript");
    append_snapshot_conflict_diagnostic(
        &path,
        "save",
        "recovered",
        None,
        &dir.path().join("recovery.jsonl"),
        true,
    );
    let lines = read_lines(&path);
    assert_eq!(lines.len(), 1);
    let record: serde_json::Value = serde_json::from_str(&lines[0]).expect("decode record");
    assert_eq!(record["diverged_at"], -1);
    assert_eq!(record["existing_recovery"], true);
    assert!(record.get("kind").is_none());
}

#[test]
fn a_blank_path_records_nothing() {
    let dir = tempdir();
    append_snapshot_conflict_diagnostic(
        Path::new(""),
        "save",
        "refused",
        None,
        &dir.path().join("recovery.jsonl"),
        false,
    );
    assert!(read_lines(&dir.path().join("session.jsonl")).is_empty());
}
