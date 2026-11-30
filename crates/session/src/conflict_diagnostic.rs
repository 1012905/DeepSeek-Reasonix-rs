//! The snapshot conflict diagnostic (Go:
//! `internal/session/control/snapshot_conflict_diagnostic.go`,
//! docs/contracts/session-format.md §20.6).
//!
//! The diagnostic records where two transcripts parted and what stood there.
//! No message content is recorded: the point is to tell two writers from one
//! local reshape, and content would leak the conversation into a file that
//! outlives it.

use std::collections::HashSet;
use std::fs::OpenOptions;
use std::io::Write;
use std::path::Path;
use std::sync::{Mutex, OnceLock};

use serde::{Deserialize, Serialize};

use reasonix_state::sessionstore::branch::branch_id;
use reasonix_state::sessionstore::save_conflict::SessionSnapshotConflictError;
use reasonix_state::store::naming::session_conflict_log;

/// One line of the conflict log.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SnapshotConflictDiagnostic {
    pub at: String,
    pub branch_id: String,
    pub mode: String,
    pub outcome: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub kind: String,
    #[serde(default, skip_serializing_if = "is_zero_usize")]
    pub disk_messages: usize,
    #[serde(default, skip_serializing_if = "is_zero_usize")]
    pub snapshot_messages: usize,
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub base_revision: i64,
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub disk_revision: i64,
    #[serde(
        rename = "recovery_branch_id",
        default,
        skip_serializing_if = "String::is_empty"
    )]
    pub recovery_branch_id: String,
    #[serde(
        rename = "existing_recovery",
        default,
        skip_serializing_if = "is_false"
    )]
    pub existing_recovery: bool,
    /// Where the transcripts parted, `-1` when one side is a prefix of the
    /// other. Always present: a reader must not have to guess a default.
    #[serde(rename = "diverged_at")]
    pub diverged_at: i64,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub disk_role: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub snapshot_role: String,
}

fn is_zero_usize(value: &usize) -> bool {
    *value == 0
}

fn is_zero_i64(value: &i64) -> bool {
    *value == 0
}

fn is_false(value: &bool) -> bool {
    !*value
}

/// The in-process dedup set: repeated conflict lines for the same
/// {path, outcome, disk revision} key within a process are written once.
fn dedup_set() -> &'static Mutex<HashSet<String>> {
    static DEDUP: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
    DEDUP.get_or_init(|| Mutex::new(HashSet::new()))
}

/// Records a snapshot conflict. Every error is swallowed: a diagnostic must
/// never break the save path it is describing.
pub fn append_snapshot_conflict_diagnostic(
    path: &Path,
    mode: &str,
    outcome: &str,
    conflict: Option<&SessionSnapshotConflictError>,
    recovery_path: &Path,
    existing: bool,
) {
    let path_str = path.to_string_lossy().trim().to_string();
    if path_str.is_empty() {
        return;
    }
    let disk_revision = conflict.map(|conflict| conflict.disk_revision).unwrap_or(0);
    let dedup_key = format!("{path_str}\u{0}{outcome}\u{0}{disk_revision}");
    {
        let mut set = dedup_set().lock().unwrap_or_else(|err| err.into_inner());
        if !set.insert(dedup_key) {
            return;
        }
    }
    let mut record = SnapshotConflictDiagnostic {
        at: now_rfc3339(),
        branch_id: branch_id(&path_str),
        mode: mode.to_string(),
        outcome: outcome.to_string(),
        kind: String::new(),
        disk_messages: 0,
        snapshot_messages: 0,
        base_revision: 0,
        disk_revision: 0,
        recovery_branch_id: String::new(),
        existing_recovery: false,
        diverged_at: -1,
        disk_role: String::new(),
        snapshot_role: String::new(),
    };
    if let Some(conflict) = conflict {
        record.kind = conflict.kind.as_str().to_string();
        record.disk_messages = conflict.existing_messages;
        record.snapshot_messages = conflict.snapshot_messages;
        record.base_revision = conflict.base_revision;
        record.disk_revision = conflict.disk_revision;
        record.diverged_at = conflict.diverged_at;
        record.disk_role = conflict.disk_role.clone();
        record.snapshot_role = conflict.snapshot_role.clone();
    }
    if !recovery_path.as_os_str().is_empty() {
        record.recovery_branch_id = branch_id(&recovery_path.to_string_lossy());
        record.existing_recovery = existing;
    }
    let body = match reasonix_contract::gojson::marshal(&record) {
        Ok(body) => body,
        Err(_) => return,
    };
    let log_path = session_conflict_log(path);
    if let Some(parent) = log_path.parent()
        && mkdir_all_mode(parent, 0o755).is_err()
    {
        return;
    }
    let mut options = OpenOptions::new();
    options.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o644);
    }
    let Ok(mut file) = options.open(&log_path) else {
        return;
    };
    let mut line = body;
    line.push('\n');
    let _ = file.write_all(line.as_bytes());
}

/// Creates the log's directory with the mode the Go writer uses.
fn mkdir_all_mode(dir: &Path, mode: u32) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(mode)
            .create(dir)
    }
    #[cfg(not(unix))]
    {
        let _ = mode;
        std::fs::create_dir_all(dir)
    }
}

/// The current instant in the RFC3339 shape the log's other lines carry.
fn now_rfc3339() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

#[cfg(test)]
#[path = "conflict_diagnostic_tests.rs"]
mod tests;
