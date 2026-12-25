//! Writing a brand-new conversation together with its branch sidecar (Go
//! `session/control/branch_save.go`). The branch is a session nobody has
//! opened yet, so a collision must not hide or clean up another session's
//! artifacts: every artifact of the target path is checked first, the write
//! is published under a fork cleanup marker, and any step that fails takes
//! the half-written branch back with it.
//!
//! Go threads a `copyCheckpoints` hook through the same routine for
//! `branchAt`; the tail fork passes a no-op, so that hook joins when the
//! checkpoint-carrying branch is ported.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use super::branch::{BranchMeta, BranchMetaError, save_branch_meta};
use super::cleanup_pending::{FORK_PENDING_OPERATION, clear_cleanup_pending};
use super::session::SaveError;
use super::session::Session;
use super::session_lease::{
    SessionLease, SessionLeaseError, WriteAuthorityError, next_session_write_generation,
    try_acquire_session_lease,
};
use super::session_order::mark_cleanup_pending;
use crate::store::naming;
use crate::store::remove_session_artifacts;

/// Why a new conversation branch was not written. Each arm is an identity a
/// caller branches on: a collision is not a busy session, and a busy session
/// is not a disk that would not write.
#[derive(Debug, thiserror::Error)]
pub enum BranchSaveError {
    /// Another runtime holds the transcript's lease (Go: the failure of
    /// `TryAcquireSessionLease`).
    #[error("the branch path is held: {0}")]
    Lease(#[from] SessionLeaseError),
    /// Go `os.ErrExist`: the path, one of its sidecars, its cleanup marker or
    /// its checkpoint directory already belongs to a session.
    #[error("a session already owns an artifact of that path")]
    Exists,
    /// The lease could not mint a write authority for this generation (Go:
    /// `IssueWriteAuthority`).
    #[error("the branch was given no write authority: {0}")]
    Authority(#[from] WriteAuthorityError),
    /// The fork cleanup marker could not be published or withdrawn (Go:
    /// `MarkCleanupPending` and `ClearCleanupPending`).
    #[error("the branch's cleanup marker failed: {0}")]
    Marker(#[source] io::Error),
    /// An artifact could not be inspected before the collision verdict.
    #[error("the branch artifacts could not be read: {0}")]
    Probe(#[source] io::Error),
    /// The transcript could not be written first-time.
    #[error(transparent)]
    Save(#[from] SaveError),
    /// The branch sidecar could not be written.
    #[error(transparent)]
    Meta(#[from] BranchMetaError),
}

/// Every path whose presence makes the branch target a collision (Go's
/// `paths` list: the transcript, the cleanup marker, the checkpoint
/// directory, then the regular-file and directory sidecars).
fn branch_artifacts(path: &Path) -> Vec<PathBuf> {
    let mut artifacts = vec![
        path.to_path_buf(),
        naming::session_cleanup_pending(path),
        naming::session_checkpoint_dir(path),
    ];
    artifacts.extend(naming::session_sidecar_files(path));
    artifacts.extend(naming::session_sidecar_dirs(path));
    artifacts
}

/// Writes `child` to the never-used path `path` with `meta`, leaving no
/// half-written branch behind when any step fails (Go
/// `saveConversationBranch`). The caller's session is the only transcript
/// written; nothing here reads or moves an existing one.
pub fn save_conversation_branch(
    path: &Path,
    child: &Session,
    meta: BranchMeta,
) -> Result<(), BranchSaveError> {
    let text = path.to_string_lossy();
    let lease = try_acquire_session_lease(&text)?;
    let written = publish_branch(&lease, path, &text, child, meta);
    lease.release();
    written
}

/// The steps taken under the branch's own lease. Every refusal after the
/// marker is published takes the half-written branch back (Go's deferred
/// `removeSessionArtifacts`).
fn publish_branch(
    lease: &SessionLease,
    path: &Path,
    text: &str,
    child: &Session,
    meta: BranchMeta,
) -> Result<(), BranchSaveError> {
    for artifact in branch_artifacts(path) {
        match fs::symlink_metadata(&artifact) {
            Ok(_) => return Err(BranchSaveError::Exists),
            Err(err) if err.kind() == io::ErrorKind::NotFound => {}
            Err(err) => return Err(BranchSaveError::Probe(err)),
        }
    }
    let authority = lease.issue_write_authority(next_session_write_generation())?;
    child.bind_write_authority(Some(Arc::new(authority)));
    mark_cleanup_pending(text, FORK_PENDING_OPERATION).map_err(BranchSaveError::Marker)?;
    if let Err(err) = child.save_if_absent(text) {
        rollback(path);
        return Err(err.into());
    }
    if let Err(err) = save_branch_meta(path, meta) {
        rollback(path);
        return Err(err.into());
    }
    match clear_cleanup_pending(text) {
        Ok(()) => Ok(()),
        Err(err) => {
            rollback(path);
            Err(BranchSaveError::Marker(err))
        }
    }
}

/// Withdraws the branch a failed write left behind (Go's deferred
/// `removeSessionArtifacts`). Go joins the removal failure with the primary
/// one; here the primary error is what a caller acts on, and a leftover marker
/// is what the cleanup sweep reclaims. The lease is released by the caller, as
/// in Go, so a removal never runs beside an open lease.
fn rollback(path: &Path) {
    let _ = remove_session_artifacts(path, &[] as &[&Path]);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sessionstore::branch::load_branch_meta;
    use crate::sessionstore::eventlog::test_support::tempdir;
    use crate::sessionstore::session::is_cleanup_pending;
    use reasonix_contract::provider::{Message, Role};

    fn branch_meta(parent: &str) -> BranchMeta {
        BranchMeta {
            parent_id: parent.to_owned(),
            mode: "agent".to_owned(),
            ..BranchMeta::default()
        }
    }

    fn child_session(content: &str) -> Session {
        let session = Session::new("");
        session.add(Message {
            role: Role::USER,
            content: content.to_owned(),
            ..Message::default()
        });
        session
    }

    #[test]
    fn the_branch_is_written_with_its_sidecar_and_no_pending_marker() {
        let dir = tempdir();
        let path = dir.path().join("child.jsonl");
        save_conversation_branch(&path, &child_session("one"), branch_meta("source"))
            .expect("branch written");

        let back = load_branch_meta(&path)
            .expect("sidecar reads")
            .expect("sidecar");
        assert_eq!(back.parent_id, "source");
        assert_eq!(back.mode, "agent");
        assert!(
            !is_cleanup_pending(&path.to_string_lossy()),
            "a landed branch is not pending cleanup"
        );
    }

    #[test]
    fn an_existing_sidecar_refuses_before_any_branch_is_written() {
        let dir = tempdir();
        let path = dir.path().join("child.jsonl");
        fs::write(naming::session_meta(&path), "{}").expect("pre-existing sidecar");

        let err = save_conversation_branch(&path, &child_session("one"), branch_meta("source"))
            .expect_err("a collision is refused");
        assert!(matches!(err, BranchSaveError::Exists), "{err:?}");
        assert!(!path.exists(), "the collision leaves no transcript behind");
    }

    #[test]
    fn the_second_writer_at_one_path_keeps_the_first_branch() {
        let dir = tempdir();
        let path = dir.path().join("child.jsonl");
        save_conversation_branch(&path, &child_session("first"), branch_meta("source"))
            .expect("first branch");
        let transcript = fs::read(&path).expect("first transcript");

        let err = save_conversation_branch(&path, &child_session("second"), branch_meta("other"))
            .expect_err("the destination is taken");
        assert!(matches!(err, BranchSaveError::Exists), "{err:?}");
        assert_eq!(fs::read(&path).expect("transcript"), transcript);
    }
}
