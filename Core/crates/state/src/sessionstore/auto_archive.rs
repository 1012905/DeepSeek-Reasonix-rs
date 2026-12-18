//! Archiving conversations nobody has touched (Go: `auto_archive.go`).
//!
//! Inactivity is decided twice: cheaply outside the lock, then again inside
//! it. A session that stopped being inactive in between is refused with
//! `BranchMetaError::NotInactive`, and that refusal is the expected outcome
//! of a race rather than a failure to report.

use std::fs;
use std::io::ErrorKind;
use std::path::Path;
use std::time::Duration;

use chrono::Duration as ChronoDuration;

use super::branch::{
    BranchMeta, BranchMetaError, load_branch_meta, set_session_pinned, update_branch_meta,
};
use super::eventlog::record::CreatedAt;
use super::recovery_gc::session_lease_held;
use super::session::is_visible_session;
use super::session_order::session_content_mod_time;
use crate::store::{is_session_transcript_name, is_subagent_transcript_name};

/// What one sweep did (Go: the `(archived, err)` pair of `ArchiveInactiveSessions`).
#[derive(Debug, Default)]
pub struct ArchiveReport {
    /// Transcripts that moved.
    pub archived: usize,
    /// Sidecars whose write failed for a reason worth reporting.
    pub failures: Vec<BranchMetaError>,
}

/// Marks every listed conversation pinned (Go: `PinSessions`). It only adds:
/// a window lacking a pin another one made cannot remove it.
pub fn pin_sessions(paths: &[&Path]) -> Vec<BranchMetaError> {
    paths
        .iter()
        .filter_map(|path| set_session_pinned(path, true).err())
        .collect()
}

/// Archives each transcript in `dir` idle for at least `idle`, leaving
/// pinned, leased, mid-turn, subagent and superseded ones (Go:
/// `ArchiveInactiveSessions`). `hold` names paths the caller keeps for a
/// reason the store cannot see; `before_lock` is the seam that lets a test
/// sit in the window between the two inactivity checks.
pub fn archive_inactive_sessions(
    dir: &Path,
    now: CreatedAt,
    idle: Duration,
    hold: Option<&dyn Fn(&Path) -> bool>,
    before_lock: Option<&dyn Fn(&Path)>,
) -> ArchiveReport {
    if dir.as_os_str().is_empty() || idle.is_zero() {
        return ArchiveReport::default();
    }
    let idle = ChronoDuration::from_std(idle).unwrap_or(ChronoDuration::MAX);
    let mut report = ArchiveReport::default();
    let mut names: Vec<std::ffi::OsString> = match fs::read_dir(dir) {
        Ok(entries) => entries
            .filter_map(|entry| entry.ok().map(|e| e.file_name()))
            .collect(),
        Err(err) if err.kind() == ErrorKind::NotFound => return report,
        Err(err) => {
            report.failures.push(BranchMetaError::Io(err));
            return report;
        }
    };
    names.sort();
    for name in names {
        let entry_path = dir.join(&name);
        if entry_path.is_dir()
            || !is_session_transcript_name(&name)
            || is_subagent_transcript_name(&name)
        {
            continue;
        }
        let path_str = entry_path.to_string_lossy().into_owned();
        if !is_visible_session(&path_str) || hold.is_some_and(|keep| keep(&entry_path)) {
            continue;
        }
        let cheap = match load_branch_meta(&entry_path) {
            Ok(Some(meta)) => meta,
            Ok(None) => BranchMeta::default(),
            Err(_) => continue,
        };
        if !archivable(&entry_path, &cheap, now, idle) {
            continue;
        }
        if let Some(seam) = before_lock {
            seam(&entry_path);
        }
        let archived = update_branch_meta(&entry_path, false, |meta| {
            if !archivable(&entry_path, meta, now, idle) {
                return Err(BranchMetaError::NotInactive);
            }
            meta.archived = true;
            meta.auto_archived_at = now;
            Ok(())
        });
        match archived {
            Ok(_) => report.archived += 1,
            Err(BranchMetaError::NotInactive) => {}
            Err(err) => report.failures.push(err),
        }
    }
    report
}

fn archivable(path: &Path, meta: &BranchMeta, now: CreatedAt, idle: ChronoDuration) -> bool {
    !meta.archived
        && !meta.pinned
        && !meta.superseded
        && meta.in_flight_turn.is_none()
        && !meta.unread()
        && now
            .get()
            .signed_duration_since(last_activity(path, meta).get())
            >= idle
        && !session_lease_held(&path.to_string_lossy())
}

fn last_activity(path: &Path, meta: &BranchMeta) -> CreatedAt {
    match session_content_mod_time(path) {
        Some(modified) if modified.get() > meta.updated_at.get() => modified,
        _ => meta.updated_at,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sessionstore::branch::{InFlightTurnMeta, load_branch_meta, update_branch_meta};
    use crate::sessionstore::eventlog::test_support::tempdir;
    use crate::sessionstore::session_lease::try_acquire_session_lease;
    use chrono::{TimeZone, Utc};
    use std::fs::{self, FileTimes};
    use std::time::SystemTime;

    fn now() -> CreatedAt {
        CreatedAt::from_datetime(
            Utc.timestamp_opt(2_000_000, 0)
                .single()
                .expect("representable")
                .fixed_offset(),
        )
    }

    fn aged(seconds: i64) -> CreatedAt {
        CreatedAt::from_datetime(
            Utc.timestamp_opt(seconds, 0)
                .single()
                .expect("representable")
                .fixed_offset(),
        )
    }

    const IDLE: Duration = Duration::from_secs(3_600);

    fn transcript(dir: &Path, name: &str, updated_at: CreatedAt) -> std::path::PathBuf {
        let path = dir.join(name);
        fs::write(
            &path,
            b"{\"role\":\"user\",\"content\":\"ask\"}
",
        )
        .expect("write transcript");
        // An epoch mtime, so the transcript's own age cannot rescue a session
        // the sidecar says is current.
        fs::set_times(&path, FileTimes::new().set_modified(SystemTime::UNIX_EPOCH))
            .expect("age the transcript");
        update_branch_meta(&path, false, |meta| {
            meta.updated_at = updated_at;
            Ok(())
        })
        .expect("write sidecar");
        path
    }

    #[test]
    fn an_idle_transcript_archives_and_stamps_the_sweep() {
        let dir = tempdir();
        let path = transcript(dir.path(), "idle.jsonl", aged(100));
        let report = archive_inactive_sessions(dir.path(), now(), IDLE, None, None);
        assert_eq!(report.archived, 1);
        assert!(report.failures.is_empty());
        let meta = load_branch_meta(&path).expect("sidecar").expect("sidecar");
        assert!(meta.archived);
        assert_eq!(meta.auto_archived_at, now());
    }

    #[test]
    fn a_session_still_active_is_left_where_it_is() {
        let dir = tempdir();
        let path = transcript(dir.path(), "recent.jsonl", aged(1_999_000));
        let report = archive_inactive_sessions(dir.path(), now(), IDLE, None, None);
        assert_eq!(report.archived, 0);
        assert!(!load_branch_meta(&path).unwrap().unwrap().archived);
    }

    #[test]
    fn pinned_superseded_in_flight_and_unread_sessions_are_left_alone() {
        let dir = tempdir();
        for (name, mutate) in [
            (
                "pinned.jsonl",
                Box::new(|m: &mut BranchMeta| m.pinned = true) as Box<dyn Fn(&mut BranchMeta)>,
            ),
            (
                "gone.jsonl",
                Box::new(|m: &mut BranchMeta| m.superseded = true),
            ),
            (
                "unread.jsonl",
                Box::new(|m: &mut BranchMeta| m.finished_at = aged(1_999_999)),
            ),
            (
                "turn.jsonl",
                Box::new(|m: &mut BranchMeta| {
                    m.in_flight_turn = Some(InFlightTurnMeta {
                        id: "t1".to_string(),
                        ..Default::default()
                    })
                }),
            ),
        ] {
            let path = transcript(dir.path(), name, aged(100));
            update_branch_meta(&path, false, |meta| {
                mutate(meta);
                Ok(())
            })
            .expect("mutate");
            let report = archive_inactive_sessions(dir.path(), now(), IDLE, None, None);
            assert_eq!(report.archived, 0, "{name} was archived anyway");
            assert!(!load_branch_meta(&path).unwrap().unwrap().archived);
        }
    }

    #[test]
    fn a_subagent_transcript_and_a_held_path_are_not_candidates() {
        let dir = tempdir();
        let subagent = transcript(dir.path(), "subagent-abc.jsonl", aged(100));
        let held = transcript(dir.path(), "held.jsonl", aged(100));
        let report = archive_inactive_sessions(
            dir.path(),
            now(),
            IDLE,
            Some(&|path: &Path| path == held),
            None,
        );
        assert_eq!(report.archived, 0);
        assert!(!load_branch_meta(&subagent).unwrap().unwrap().archived);
        assert!(!load_branch_meta(&held).unwrap().unwrap().archived);
    }

    #[test]
    fn a_leased_session_waits_for_the_lease_to_drop() {
        let dir = tempdir();
        let path = transcript(dir.path(), "leased.jsonl", aged(100));
        let lease = try_acquire_session_lease(&path.to_string_lossy()).expect("lease");
        let report = archive_inactive_sessions(dir.path(), now(), IDLE, None, None);
        assert_eq!(report.archived, 0);
        assert!(!load_branch_meta(&path).unwrap().unwrap().archived);
        lease.release();
    }

    #[test]
    fn a_session_that_stopped_being_inactive_is_refused_and_not_reported() {
        let dir = tempdir();
        let path = transcript(dir.path(), "racing.jsonl", aged(100));
        let pin = path.clone();
        let report = archive_inactive_sessions(
            dir.path(),
            now(),
            IDLE,
            None,
            Some(&|_entry: &Path| {
                set_session_pinned(&pin, true).expect("pin");
            }),
        );
        assert_eq!(report.archived, 0);
        assert!(
            report.failures.is_empty(),
            "a lost race is an expected outcome, not a failure: {:?}",
            report.failures
        );
        assert!(!load_branch_meta(&path).unwrap().unwrap().archived);
    }

    #[test]
    fn an_absent_directory_and_a_non_positive_idle_archive_nothing() {
        let dir = tempdir();
        let missing = dir.path().join("no-such-dir");
        let absent = archive_inactive_sessions(&missing, now(), IDLE, None, None);
        assert_eq!(absent.archived, 0);
        assert!(absent.failures.is_empty());
        let populated = dir.path().join("pop");
        fs::create_dir(&populated).expect("create dir");
        transcript(&populated, "idle.jsonl", aged(100));
        assert_eq!(
            archive_inactive_sessions(&populated, now(), Duration::ZERO, None, None).archived,
            0
        );
        assert_eq!(
            archive_inactive_sessions(Path::new(""), now(), IDLE, None, None).archived,
            0
        );
    }

    #[test]
    fn pinning_only_adds_and_reports_every_path_that_failed() {
        let dir = tempdir();
        let one = transcript(dir.path(), "one.jsonl", aged(100));
        let two = transcript(dir.path(), "two.jsonl", aged(100));
        let failures = pin_sessions(&[&one, &two, Path::new("")]);
        assert_eq!(failures.len(), 1);
        assert!(load_branch_meta(&one).unwrap().unwrap().pinned);
        assert!(load_branch_meta(&two).unwrap().unwrap().pinned);
        assert_eq!(
            archive_inactive_sessions(dir.path(), now(), IDLE, None, None).archived,
            0
        );
    }
}
