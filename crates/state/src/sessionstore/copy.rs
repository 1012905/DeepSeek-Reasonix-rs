//! Duplicating a session for `--copy` (Go `cli/session_lease.go:50-87`
//! `copySessionForWriting`). The copy is written through `save_if_absent`, so
//! it cannot replace a destination another runtime created, and it starts
//! with no lease or lock sidecars of its own; the source is only read.

use std::path::Path;

use super::branch::{
    BRANCH_META_COUNTS_VERSION, BranchMeta, BranchMetaError, branch_id, load_branch_meta,
    load_session_model, save_branch_meta,
};
use super::path::new_session_path;
use super::session::{LoadError, SaveError, Session, is_cleanup_pending, load_session};
use super::sessionpreview::session_preview_from_messages;

/// Why a session copy could not be written.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum CopySessionError {
    /// The source session could not be loaded.
    #[error("copy session: {0}")]
    Load(#[from] LoadError),
    /// The copy transcript could not be persisted.
    #[error("copy session: {0}")]
    Save(#[from] SaveError),
    /// The copy sidecar could not be persisted.
    #[error("copy session meta: {0}")]
    Meta(#[from] BranchMetaError),
    /// The source is pending cleanup and must not be duplicated.
    #[error("copy session: session is pending cleanup")]
    CleanupPending,
}

/// Duplicates the session at `src` into a fresh session file beside it and
/// returns the new path. The duplicate captures the transcript as of the load;
/// an append-only prefix, the same view a resume would see.
pub fn copy_session_for_writing(src: &str) -> Result<String, CopySessionError> {
    if is_cleanup_pending(src) {
        return Err(CopySessionError::CleanupPending);
    }
    let loaded = load_session(src)?;
    let messages = loaded.snapshot();

    let source_meta = load_branch_meta(Path::new(src))
        .ok()
        .flatten()
        .unwrap_or_default();
    let label = match load_session_model(Path::new(src)) {
        Ok(Some(model)) if !model.trim().is_empty() => model,
        _ => "session".to_owned(),
    };

    let dir = Path::new(src).parent().unwrap_or(Path::new("."));
    let new_path = new_session_path(dir, &label);

    let copy = Session::new("");
    copy.replace(messages.clone());
    copy.save_if_absent(&new_path.to_string_lossy())?;

    let (preview, turns) = session_preview_from_messages(&messages);
    let copy_title = [
        source_meta.custom_title.trim(),
        source_meta.topic_title.trim(),
    ]
    .into_iter()
    .find(|title| !title.is_empty())
    .map(|title| format!("{title} (copy)"));
    let meta = BranchMeta {
        parent_id: branch_id(src),
        preview,
        turns,
        schema_version: BRANCH_META_COUNTS_VERSION,
        model: source_meta.model.clone(),
        custom_title: copy_title.unwrap_or_default(),
        ..BranchMeta::default()
    };
    save_branch_meta(&new_path, meta)?;

    Ok(new_path.to_string_lossy().into_owned())
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use reasonix_contract::provider::{Message, Role};

    use super::*;
    use crate::sessionstore::eventlog::test_support::tempdir;

    fn user_msg(content: &str) -> Message {
        Message {
            role: Role::USER,
            content: content.to_owned(),
            ..Message::default()
        }
    }

    fn assistant_msg(content: &str) -> Message {
        Message {
            role: Role::ASSISTANT,
            content: content.to_owned(),
            ..Message::default()
        }
    }

    fn source_session(dir: &tempfile::TempDir, model: &str, title: &str) -> PathBuf {
        let path = dir.path().join("source.jsonl");
        let session = Session::new("sys");
        session.add(user_msg("hello world"));
        session.add(assistant_msg("hi"));
        session.add(user_msg("second turn"));
        session.save(path.to_str().unwrap()).unwrap();
        let meta = BranchMeta {
            model: model.to_owned(),
            custom_title: title.to_owned(),
            ..BranchMeta::default()
        };
        save_branch_meta(&path, meta).unwrap();
        path
    }

    #[test]
    fn copy_duplicates_the_transcript_and_writes_the_sidecar_beside_it() {
        let dir = tempdir();
        let src = source_session(&dir, "mimo-pro", "Refactor");

        let copied = copy_session_for_writing(src.to_str().unwrap()).unwrap();
        let copy_path = Path::new(&copied);
        assert_ne!(copy_path, src);
        assert_eq!(copy_path.parent(), src.parent());

        let loaded = load_session(&copied).unwrap();
        assert_eq!(loaded.snapshot().len(), 4);

        let meta = load_branch_meta(copy_path).unwrap().unwrap();
        assert_eq!(meta.parent_id, branch_id(src.to_str().unwrap()));
        assert_eq!(meta.model, "mimo-pro");
        assert_eq!(meta.custom_title, "Refactor (copy)");
        assert_eq!(meta.turns, 2);
        assert!(!meta.preview.is_empty());
        assert_eq!(meta.schema_version, BRANCH_META_COUNTS_VERSION);
    }

    #[test]
    fn a_missing_source_is_a_load_error() {
        let dir = tempdir();
        let missing = dir.path().join("nope.jsonl");
        let err = copy_session_for_writing(missing.to_str().unwrap()).unwrap_err();
        assert!(matches!(err, CopySessionError::Load(_)));
    }

    #[test]
    fn save_if_absent_keeps_the_destination_first_writer_wins() {
        let dir = tempdir();
        let dst = dir.path().join("dst.jsonl");
        let dst_str = dst.to_str().unwrap();

        let first = Session::new("");
        first.add(user_msg("one"));
        first.save_if_absent(dst_str).unwrap();

        let second = Session::new("");
        second.add(user_msg("two different"));
        let err = second.save_if_absent(dst_str).unwrap_err();
        assert!(matches!(err, SaveError::Exists));

        let back = load_session(dst_str).unwrap();
        let snapshot = back.snapshot();
        let contents: Vec<&str> = snapshot.iter().map(|m| m.content.as_str()).collect();
        assert!(contents.contains(&"one"));
        assert!(!contents.contains(&"two different"));
    }

    #[test]
    fn two_copies_leave_the_source_transcript_untouched() {
        let dir = tempdir();
        let src = source_session(&dir, "session", "");
        let source_before = std::fs::read_to_string(&src).unwrap();

        let first = copy_session_for_writing(src.to_str().unwrap()).unwrap();
        let second = copy_session_for_writing(src.to_str().unwrap()).unwrap();
        assert_ne!(first, second);
        assert!(Path::new(&first).exists());
        assert!(Path::new(&second).exists());
        assert_eq!(std::fs::read_to_string(&src).unwrap(), source_before);
    }

    #[test]
    fn the_copy_carries_the_source_snapshot_and_no_lock_or_lease_sidecar() {
        // session_lease.go copySessionForWriting: the duplicate captures the
        // transcript as of the load, starts with no lease or lock sidecars of
        // its own, and the source is only read.
        let dir = tempdir();
        let src = source_session(&dir, "mimo-pro", "Refactor");

        let copied = copy_session_for_writing(src.to_str().unwrap()).unwrap();
        let copy_path = Path::new(&copied);

        let source_messages: Vec<String> = load_session(src.to_str().unwrap())
            .unwrap()
            .snapshot()
            .into_iter()
            .map(|message| message.content)
            .collect();
        let copy_messages: Vec<String> = load_session(&copied)
            .unwrap()
            .snapshot()
            .into_iter()
            .map(|message| message.content)
            .collect();
        assert_eq!(copy_messages, source_messages);

        let copy_stem = copy_path
            .file_stem()
            .and_then(|stem| stem.to_str())
            .unwrap_or_default();
        for entry in std::fs::read_dir(dir.path()).unwrap().flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if !name.starts_with(copy_stem) {
                continue;
            }
            // The released `.jsonl.lock` file is retained after the unlock
            // (Go keeps lock files outliving their use); what the copy must
            // not carry over is the source's lease sidecar.
            assert!(
                !name.ends_with(".lease.lock") && !name.ends_with(".lease.json"),
                "copy must not carry a lease sidecar: {name}"
            );
        }
    }
}
