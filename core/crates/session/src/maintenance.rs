//! `sessions reindex|diagnose|cleanup` backend (Go
//! `internal/frontend/cli/sessions_maintenance.go`): the directory census,
//! the recovery-branch diagnostic, and the covered-branch cleanup.
//!
//! Sessions are listed straight from their directories, so reindex has no
//! catalog to rebuild and reports the directory count. Diagnose and cleanup
//! act on the recovery branches a lease conflict leaves behind; cleanup moves
//! only branches the store can prove covered by their parent or a successor.

use std::io;
use std::path::{Path, PathBuf};

use chrono::{DateTime, FixedOffset, Local};
use serde::Serialize;

use reasonix_state::sessionstore::branch::load_branch_meta;
use reasonix_state::sessionstore::recovery_gc::{
    RECOVERY_GC_GRACE_PERIOD, reclaimable_recovery_branches, session_lease_held,
    trash_covered_recovery_branch,
};
use reasonix_state::sessionstore::session_order::list_session_order;

/// The index state `sessions reindex` reports: no catalog exists, every listed
/// session is already "indexed", so `indexed == total`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct IndexStatus {
    pub state: &'static str,
    pub mode: &'static str,
    pub revision: u64,
    pub indexed: i64,
    pub total: i64,
}

/// The census `sessions diagnose|cleanup` reports (Go
/// `sessionsRecoveryReport`). The field order is the JSON key order scripts
/// read.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RecoveryReport {
    pub directories: usize,
    pub source_sessions: i64,
    pub indexed_sessions: i64,
    pub unindexed_sessions: i64,
    pub stale_directories: usize,
    pub branches: i64,
    pub cleanup_eligible: usize,
    pub moved_to_trash: usize,
    pub busy: usize,
    pub errors: Vec<String>,
    pub dry_run: bool,
}

/// Every session directory a maintenance run reads when no `--dir` pins one
/// (Go `sessionsMaintenanceDirs`): the install's catalog targets plus the
/// current workspace's store. An unresolvable state root lists nothing.
pub fn maintenance_dirs(home: &Path, state_root: &Path) -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = Vec::new();
    let mut seen: Vec<PathBuf> = Vec::new();
    let mut add = |path: PathBuf| {
        if path.as_os_str().is_empty() {
            return;
        }
        let cleaned = PathBuf::from(crate::paths::clean(&path.to_string_lossy()));
        if cleaned == Path::new(".") || seen.contains(&cleaned) {
            return;
        }
        seen.push(cleaned.clone());
        dirs.push(cleaned);
    };
    for target in crate::paths::default_session_catalog_targets(home, state_root) {
        add(target.path);
    }
    if state_root.as_os_str().is_empty() {
        return dirs;
    }
    let cwd = std::env::current_dir().ok();
    let root = cwd
        .as_deref()
        .and_then(nearest_git_root)
        .or(cwd)
        .map(|path| path.to_string_lossy().into_owned());
    if let Some(root) = root {
        add(crate::paths::session_dir_for(state_root, &root));
    }
    dirs
}

/// Go `boot.ResolveWorkspaceRoot`: the nearest ancestor carrying a `.git`
/// marker, a worktree gitfile included.
fn nearest_git_root(start: &Path) -> Option<PathBuf> {
    let mut dir = start.to_path_buf();
    loop {
        let marker = dir.join(".git");
        if marker.is_file() || marker.is_dir() {
            return Some(dir);
        }
        let parent = dir.parent()?;
        if parent == dir {
            return None;
        }
        dir = parent.to_path_buf();
    }
}

/// `sessions reindex`: count the sessions of every directory. A directory
/// that cannot be listed is the caller's to report; a missing one counts as
/// empty, as `ListSessionOrder` answers.
pub fn reindex(dirs: &[PathBuf]) -> io::Result<IndexStatus> {
    let mut total: i64 = 0;
    for dir in dirs {
        total += i64::try_from(list_session_order(dir)?.len()).unwrap_or(i64::MAX);
    }
    Ok(IndexStatus {
        state: "ready",
        mode: "directory",
        revision: 0,
        indexed: total,
        total,
    })
}

/// `sessions diagnose`: the dry-run census.
pub fn diagnose(dirs: &[PathBuf]) -> RecoveryReport {
    inspect(dirs, &Local::now().fixed_offset(), false)
}

/// `sessions cleanup --apply`: move every safe recovery branch to the
/// recoverable trash.
pub fn cleanup(dirs: &[PathBuf]) -> RecoveryReport {
    inspect(dirs, &Local::now().fixed_offset(), true)
}

/// The census core (Go `inspectSessionsDirectory`) with the clock and the
/// apply decision injected.
pub fn inspect(dirs: &[PathBuf], now: &DateTime<FixedOffset>, apply: bool) -> RecoveryReport {
    let mut report = RecoveryReport {
        dry_run: !apply,
        ..RecoveryReport::default()
    };
    for dir in dirs {
        report.directories += 1;
        inspect_directory(dir, now, apply, &mut report);
    }
    report
}

fn inspect_directory(
    dir: &Path,
    now: &DateTime<FixedOffset>,
    apply: bool,
    report: &mut RecoveryReport,
) {
    let sessions = match list_session_order(dir) {
        Ok(sessions) => sessions,
        Err(err) => {
            report.errors.push(err.to_string());
            return;
        }
    };
    report.source_sessions += i64::try_from(sessions.len()).unwrap_or(i64::MAX);
    report.indexed_sessions += i64::try_from(sessions.len()).unwrap_or(i64::MAX);
    for session in &sessions {
        if let Ok(Some(meta)) = load_branch_meta(Path::new(&session.path))
            && meta.recovered
        {
            report.branches += 1;
            if session_lease_held(&session.path) {
                report.busy += 1;
            }
        }
    }
    let candidates = match reclaimable_recovery_branches(dir, now, RECOVERY_GC_GRACE_PERIOD) {
        Ok(candidates) => candidates,
        Err(err) => {
            report.errors.push(err.to_string());
            return;
        }
    };
    report.cleanup_eligible += candidates.len();
    if !apply {
        return;
    }
    for path in candidates {
        match trash_covered_recovery_branch(&path, dir) {
            Ok(()) => report.moved_to_trash += 1,
            Err(err) if err.is_lease_held() => report.busy += 1,
            Err(err) if err.is_not_covered() => {}
            Err(err) => report.errors.push(err.to_string()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use reasonix_contract::provider::{Message, Role};
    use reasonix_state::sessionstore::Session;
    use reasonix_state::sessionstore::branch::{BranchMeta, save_branch_meta};
    use reasonix_state::sessionstore::eventlog::writer_id::digest_string;
    use reasonix_state::sessionstore::session::digest_session_messages;

    fn user(content: &str) -> Message {
        Message {
            role: Role::USER,
            content: content.to_owned(),
            ..Message::default()
        }
    }

    fn tempdir() -> tempfile::TempDir {
        crate::test_support::tempdir()
    }

    fn seed_session(dir: &Path, name: &str) -> PathBuf {
        let path = dir.join(format!("{name}.jsonl"));
        let session = Session::new("sys");
        session.add(user("hello"));
        session.save(&path.to_string_lossy()).expect("save session");
        save_branch_meta(
            &path,
            BranchMeta {
                id: name.to_owned(),
                ..BranchMeta::default()
            },
        )
        .expect("save branch meta");
        path
    }

    fn recovery_meta(branch: &Path, parent: &Path, messages: &[Message]) -> BranchMeta {
        let digest = digest_session_messages(messages).expect("digest");
        BranchMeta {
            id: branch
                .file_stem()
                .map(|stem| stem.to_string_lossy().into_owned())
                .unwrap_or_default(),
            parent_id: parent
                .file_stem()
                .map(|stem| stem.to_string_lossy().into_owned())
                .unwrap_or_default(),
            recovered: true,
            recovery_digest: digest_string(&digest),
            recovery_depth: 1,
            ..BranchMeta::default()
        }
    }

    #[test]
    fn the_report_serializes_the_reference_keys_in_order() {
        let report = RecoveryReport {
            errors: Vec::new(),
            ..RecoveryReport::default()
        };
        let json = serde_json::to_string(&report).expect("serialize");
        assert_eq!(
            json,
            "{\"directories\":0,\"sourceSessions\":0,\"indexedSessions\":0,\
             \"unindexedSessions\":0,\"staleDirectories\":0,\"branches\":0,\
             \"cleanupEligible\":0,\"movedToTrash\":0,\"busy\":0,\"errors\":[],\
             \"dryRun\":false}"
        );
    }

    #[test]
    fn reindex_counts_every_listed_session() {
        let dir = tempdir();
        seed_session(dir.path(), "20260101-000000-session");
        seed_session(dir.path(), "20260102-000000-session");
        let status = reindex(&[dir.path().to_path_buf()]).expect("reindex");
        assert_eq!(status.state, "ready");
        assert_eq!(status.mode, "directory");
        assert_eq!(status.revision, 0);
        assert_eq!(status.indexed, 2);
        assert_eq!(status.total, 2);
    }

    #[test]
    fn diagnose_counts_a_recovered_branch_without_moving_it() {
        let dir = tempdir();
        let parent = dir.path().join("parent.jsonl");
        let live = Session::new("sys");
        live.add(user("first"));
        live.save(&parent.to_string_lossy()).expect("save parent");
        let branch = dir.path().join("branch-recovery.jsonl");
        let copy = Session::new("sys");
        copy.add(user("first"));
        copy.save(&branch.to_string_lossy()).expect("save branch");
        save_branch_meta(&branch, recovery_meta(&branch, &parent, &copy.snapshot()))
            .expect("save meta");

        let now = Local::now().fixed_offset();
        let report = inspect(&[dir.path().to_path_buf()], &now, false);
        assert_eq!(report.directories, 1);
        assert_eq!(report.source_sessions, 2);
        assert_eq!(report.indexed_sessions, 2);
        assert_eq!(report.unindexed_sessions, 0);
        assert_eq!(report.stale_directories, 0);
        assert_eq!(report.branches, 1);
        assert_eq!(
            report.cleanup_eligible, 0,
            "the census honours the grace, so a fork made moments ago is nobody's to collect"
        );
        assert_eq!(report.moved_to_trash, 0);
        assert!(report.dry_run);
        assert!(report.errors.is_empty(), "{:?}", report.errors);
        assert!(branch.exists(), "diagnose must not move the branch");

        // Past the grace the same read-only census names the branch, and still
        // leaves it on its slot: the count is a forecast, never a side effect.
        let later = now
            .checked_add_signed(chrono::Duration::hours(25))
            .expect("a day ahead");
        let report = inspect(&[dir.path().to_path_buf()], &later, false);
        assert_eq!(report.cleanup_eligible, 1);
        assert_eq!(report.moved_to_trash, 0);
        assert!(branch.exists(), "diagnose must not move the branch");
    }

    #[test]
    fn cleanup_moves_the_safe_branch_to_recoverable_trash() {
        let dir = tempdir();
        let parent = dir.path().join("parent.jsonl");
        let live = Session::new("sys");
        live.add(user("first"));
        live.save(&parent.to_string_lossy()).expect("save parent");
        let branch = dir.path().join("branch-recovery.jsonl");
        let copy = Session::new("sys");
        copy.add(user("first"));
        copy.save(&branch.to_string_lossy()).expect("save branch");
        save_branch_meta(&branch, recovery_meta(&branch, &parent, &copy.snapshot()))
            .expect("save meta");

        // Go's CLI passes the day-long grace, so the clock the census reads has
        // to sit past it before the branch is anyone's to collect.
        let now = Local::now()
            .checked_add_signed(chrono::Duration::hours(25))
            .expect("a day ahead")
            .fixed_offset();
        let report = inspect(&[dir.path().to_path_buf()], &now, true);
        assert!(!report.dry_run);
        assert_eq!(report.cleanup_eligible, 1);
        assert_eq!(report.moved_to_trash, 1);
        assert!(report.errors.is_empty(), "{:?}", report.errors);
        assert!(!branch.exists(), "the covered branch moved to trash");
        assert!(
            dir.path().join(".trash").exists(),
            "cleanup keeps the branch recoverable"
        );
    }

    #[test]
    fn cleanup_spares_a_branch_the_grace_has_not_run_out() {
        let dir = tempdir();
        let parent = dir.path().join("parent.jsonl");
        let live = Session::new("sys");
        live.add(user("first"));
        live.save(&parent.to_string_lossy()).expect("save parent");
        let branch = dir.path().join("branch-recovery.jsonl");
        let copy = Session::new("sys");
        copy.add(user("first"));
        copy.save(&branch.to_string_lossy()).expect("save branch");
        save_branch_meta(&branch, recovery_meta(&branch, &parent, &copy.snapshot()))
            .expect("save meta");

        let report = inspect(
            &[dir.path().to_path_buf()],
            &Local::now().fixed_offset(),
            true,
        );
        assert_eq!(report.cleanup_eligible, 0, "a fresh fork is still wanted");
        assert_eq!(report.moved_to_trash, 0);
        assert!(branch.exists(), "the grace keeps the branch on its slot");
    }

    #[test]
    fn an_unreadable_directory_is_an_error_not_a_panic() {
        let dir = tempdir();
        let missing = dir.path().join("missing");
        let report = inspect(&[missing], &Local::now().fixed_offset(), false);
        assert_eq!(report.directories, 1);
        assert_eq!(report.source_sessions, 0);
        assert!(report.errors.is_empty(), "a missing dir lists as empty");
    }

    #[test]
    fn default_directories_dedupe_and_include_the_global_store() {
        let dir = tempdir();
        let state = dir.path();
        let dirs = maintenance_dirs(dir.path(), state);
        assert!(
            dirs.iter().any(|path| path.ends_with("sessions")),
            "{dirs:?}"
        );
    }
}
