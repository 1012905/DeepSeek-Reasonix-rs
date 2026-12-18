//! Whether a session is waiting to be read (Go: `session_unread.go`).
//!
//! The pair of stamps is the whole state: `finished_at` moves when a turn
//! ends, `viewed_at` when the person looks. A stamp never precedes
//! `viewed_at`, so a clock that ran backwards cannot hide a finished turn.

use std::path::Path;

use chrono::{Duration, Utc};

use super::branch::{BranchMeta, BranchMetaError, load_branch_meta_retry, update_branch_meta};
use super::eventlog::record::CreatedAt;
use super::listing::session_artifacts_have_content;

impl BranchMeta {
    /// Reports a turn that finished after the person last looked (Go:
    /// `BranchMeta.Unread`).
    pub fn unread(&self) -> bool {
        self.finished_at.get() > self.viewed_at.get()
    }
}

/// Stamps the end of a turn (Go: `RecordSessionFinished`). `unread` false is
/// a turn the person ended themselves: they were there, so the stamp
/// advances `viewed_at` too.
pub fn record_session_finished(
    session_path: &Path,
    at: CreatedAt,
    unread: bool,
) -> Result<(), BranchMetaError> {
    if session_path.as_os_str().is_empty() || !session_artifacts_have_content(session_path) {
        return Ok(());
    }
    update_branch_meta(session_path, false, |meta| {
        let mut at = at.get().with_timezone(&Utc).fixed_offset();
        if at <= meta.viewed_at.get() {
            at = meta.viewed_at.get() + Duration::nanoseconds(1);
        }
        if at > meta.finished_at.get() {
            meta.finished_at = CreatedAt::from_datetime(at);
        }
        if !unread {
            meta.viewed_at = meta.finished_at;
        }
        Ok(())
    })?;
    Ok(())
}

/// Records that the person has seen the session as it stands (Go:
/// `MarkSessionViewed`). A session that is not unread, or has no sidecar, is
/// left untouched, so opening one costs no write.
pub fn mark_session_viewed(session_path: &Path, at: CreatedAt) -> Result<(), BranchMetaError> {
    if session_path.as_os_str().is_empty() {
        return Ok(());
    }
    // The unlocked pre-check can meet a sidecar mid-replace.
    let (found, unread) = match load_branch_meta_retry(session_path) {
        Ok(Some(meta)) => (true, meta.unread()),
        Ok(None) => (false, false),
        Err(err) => return Err(err),
    };
    if !found || !unread {
        return Ok(());
    }
    update_branch_meta(session_path, false, |meta| {
        let mut at = at.get().with_timezone(&Utc).fixed_offset();
        if at < meta.finished_at.get() {
            at = meta.finished_at.get();
        }
        if at > meta.viewed_at.get() {
            meta.viewed_at = CreatedAt::from_datetime(at);
        }
        Ok(())
    })?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sessionstore::branch::{branch_meta_path, load_branch_meta, save_branch_meta};
    use crate::sessionstore::eventlog::test_support::tempdir;
    use std::fs;
    use std::fs::FileTimes;
    use std::time::SystemTime;

    fn session_file(dir: &Path, name: &str) -> std::path::PathBuf {
        let path = dir.join(name);
        fs::write(&path, b"{}\n").expect("write session transcript");
        path
    }

    fn stamp(seconds: i64) -> CreatedAt {
        use chrono::TimeZone;
        CreatedAt::from_datetime(
            Utc.timestamp_opt(seconds, 0)
                .single()
                .expect("timestamp is representable")
                .fixed_offset(),
        )
    }

    #[test]
    fn a_missing_or_empty_session_path_records_nothing() -> Result<(), BranchMetaError> {
        let dir = tempdir();
        record_session_finished(Path::new(""), stamp(100), true)?;
        record_session_finished(&dir.path().join("never-saved.jsonl"), stamp(100), true)?;
        assert!(load_branch_meta(&dir.path().join("never-saved.jsonl"))?.is_none());
        Ok(())
    }

    #[test]
    fn an_unread_turn_stays_unread_until_it_is_viewed() -> Result<(), BranchMetaError> {
        let dir = tempdir();
        let path = session_file(dir.path(), "unread.jsonl");
        record_session_finished(&path, stamp(100), true)?;
        let meta = load_branch_meta(&path)?.expect("sidecar");
        assert!(meta.unread());
        assert!(meta.viewed_at.is_zero());

        mark_session_viewed(&path, stamp(120))?;
        let meta = load_branch_meta(&path)?.expect("sidecar");
        assert!(!meta.unread());
        assert_eq!(meta.viewed_at.get().timestamp(), 120);
        Ok(())
    }

    #[test]
    fn a_turn_the_person_ended_is_not_left_unread() -> Result<(), BranchMetaError> {
        let dir = tempdir();
        let path = session_file(dir.path(), "attended.jsonl");
        record_session_finished(&path, stamp(300), false)?;
        let meta = load_branch_meta(&path)?.expect("sidecar");
        assert!(!meta.unread());
        assert_eq!(meta.viewed_at, meta.finished_at);
        Ok(())
    }

    #[test]
    fn a_clock_that_ran_backwards_cannot_hide_the_finished_turn() -> Result<(), BranchMetaError> {
        let dir = tempdir();
        let path = session_file(dir.path(), "backwards.jsonl");
        save_branch_meta(
            &path,
            BranchMeta {
                viewed_at: stamp(500),
                ..BranchMeta::default()
            },
        )?;
        record_session_finished(&path, stamp(400), true)?;
        let meta = load_branch_meta(&path)?.expect("sidecar");
        assert!(meta.unread());
        assert_eq!(meta.finished_at.get().timestamp(), 500);
        assert!(meta.finished_at.get() > stamp(500).get());
        Ok(())
    }

    #[test]
    fn viewing_moves_forward_only_and_clamps_to_the_finished_turn() -> Result<(), BranchMetaError> {
        let dir = tempdir();
        let path = session_file(dir.path(), "clamp.jsonl");
        record_session_finished(&path, stamp(1000), true)?;
        mark_session_viewed(&path, stamp(900))?;
        let meta = load_branch_meta(&path)?.expect("sidecar");
        assert_eq!(meta.viewed_at, meta.finished_at);
        mark_session_viewed(&path, stamp(800))?;
        let again = load_branch_meta(&path)?.expect("sidecar");
        assert_eq!(again.viewed_at, meta.viewed_at);
        assert!(!again.unread());
        Ok(())
    }

    #[test]
    fn viewing_a_read_session_costs_no_write() -> Result<(), BranchMetaError> {
        let dir = tempdir();
        let path = session_file(dir.path(), "seen.jsonl");
        record_session_finished(&path, stamp(100), false)?;
        let meta_path = branch_meta_path(&path);
        fs::set_times(
            &meta_path,
            FileTimes::new().set_modified(SystemTime::UNIX_EPOCH),
        )
        .expect("age the sidecar");
        let before = fs::read(&meta_path).expect("read sidecar");
        mark_session_viewed(&path, stamp(200))?;
        assert_eq!(before, fs::read(&meta_path).expect("read sidecar"));
        Ok(())
    }
}
