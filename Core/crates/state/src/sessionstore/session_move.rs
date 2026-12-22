//! The cross-project move (Go: `sessionstore/move.go`). A move carries the
//! conversation and the person's own labels; what the old project allowed
//! (approval mode, goal, presets) stays behind so the target's own trust and
//! write roots decide everything from then on. The original goes only after
//! the copy reads back identical.

use std::fs;
use std::io;
use std::path::Path;

use reasonix_contract::provider::{Message, Role};

use super::branch::{
    AdoptRecord, BRANCH_META_COUNTS_VERSION, BranchMeta, branch_id, load_branch_meta,
    save_branch_meta_preserve_updated,
};
use super::display_read_model::load_session_display_messages;
use super::eventlog::record::CreatedAt;
use super::path::new_session_path;
use super::session::Session;
use super::session::canonical_session_path;
use super::session::digest_session_messages;
use super::session_lease::SessionLeaseError;
use super::session_removal::try_acquire_session_removal_guard;
use super::sessionpreview::session_preview_from_messages;
use crate::store::naming;
use crate::store::remove_session_artifacts;

/// Why a conversation did not move (Go: the sentinels of `move.go` joined
/// with their causes). Each arm is an identity a caller branches on; the
/// text rides inside only because the producing layer knows it.
#[derive(Debug, thiserror::Error)]
pub enum MoveSessionError {
    /// Go `ErrSameFolder`: the destination is the folder the conversation
    /// already lives in.
    #[error("the conversation is already in that folder")]
    SameFolder,
    /// Go `agentcomposition.ErrWorkspaceBound`: a bound composition was
    /// written under its project's grant and cannot be replayed under
    /// another.
    #[error("this conversation's composition is bound to its project")]
    WorkspaceBound,
    /// Go `ErrSessionBusy` joined with the lease error naming the holder:
    /// another writer owns the transcript, so it must not be pulled out
    /// from under that work.
    #[error("the conversation is held by a window or a process")]
    Held(#[source] SessionLeaseError),
    /// Go `ErrSessionDisplayReadModelDamaged`: the record cannot be read
    /// back whole, so there is no trustworthy conversation to carry.
    #[error("this conversation's record is incomplete")]
    DisplayDamaged,
    /// Go `ErrMoveNotVerified` joined with any re-read refusal: the copy
    /// did not read back identical, so the copy was removed and the
    /// original left alone. `detail` carries the re-read's own words,
    /// empty for a plain digest mismatch.
    #[error("the moved conversation did not read back identical")]
    NotVerified(String),
    /// Go `ErrSourceNotRemoved` joined with the removal refusals: the copy
    /// arrived whole but the original could not be taken away. `path` is
    /// the arrived conversation, which Go still hands to its caller.
    #[error("the conversation arrived but its original could not be removed: {detail}")]
    SourceNotRemoved { path: String, detail: String },
    /// A store or filesystem failure with no identity a caller acts on
    /// differently (Go returns the raw error to `writeErr`).
    #[error("{0}")]
    Store(String),
}

/// Everything a conversation carries into a new home (Go `AdoptInput`). What
/// a project allowed is absent on purpose: the target decides those itself.
pub struct AdoptInput {
    pub messages: Vec<Message>,
    pub title: String,
    pub model: String,
    pub created_at: CreatedAt,
    pub updated_at: CreatedAt,
    pub pinned: bool,
    pub archived: bool,
    pub root: String,
    pub record: AdoptRecord,
}

/// Writes the messages as a new native session in `dir` (Go
/// `AdoptConversation`). Nothing is left behind when any step fails.
pub fn adopt_conversation(dir: &Path, input: AdoptInput) -> Result<String, MoveSessionError> {
    fs::create_dir_all(dir).map_err(|err| MoveSessionError::Store(err.to_string()))?;
    let path = new_session_path(dir, &input.model);
    let session = Session::new("");
    session.replace(input.messages.clone());
    session
        .save_if_absent(&path.to_string_lossy())
        .map_err(|err| MoveSessionError::Store(err.to_string()))?;
    let (preview, turns) = session_preview_from_messages(&input.messages);
    let mut created = input.created_at;
    if created.is_zero() {
        created = CreatedAt::now();
    }
    let mut updated = input.updated_at;
    if updated.is_zero() {
        updated = created;
    }
    let mut record = input.record;
    if record.at.is_zero() {
        record.at = CreatedAt::now();
    }
    let meta = BranchMeta {
        id: branch_id(&path.to_string_lossy()),
        created_at: created,
        updated_at: updated,
        custom_title: input.title,
        pinned: input.pinned,
        archived: input.archived,
        model: input.model,
        workspace_root: input.root,
        preview,
        turns,
        schema_version: BRANCH_META_COUNTS_VERSION,
        adopted: Some(record),
        ..BranchMeta::default()
    };
    if let Err(err) = save_branch_meta_preserve_updated(&path, meta) {
        let _ = remove_session_artifacts(&path, &[] as &[&Path]);
        return Err(MoveSessionError::Store(err.to_string()));
    }
    Ok(path.to_string_lossy().into_owned())
}

/// Re-homes the conversation at `src` into another project's session folder
/// (Go `MoveSession`). On `SourceNotRemoved` the arrived path rides inside
/// the error, because Go hands it back alongside the refusal.
pub fn move_session(src: &str, dst_dir: &Path, dst_root: &str) -> Result<String, MoveSessionError> {
    let src_path = Path::new(src);
    if same_dir(src_path.parent().unwrap_or(Path::new("")), dst_dir) {
        return Err(MoveSessionError::SameFolder);
    }
    let guard = match try_acquire_session_removal_guard(src) {
        Ok(guard) => guard,
        // Go wraps only the held lease as busy; any other guard failure is
        // the store's own and reaches writeErr untouched.
        Err(err @ (SessionLeaseError::Held { .. } | SessionLeaseError::HeldBare)) => {
            return Err(MoveSessionError::Held(err));
        }
        Err(err) => return Err(MoveSessionError::Store(err.to_string())),
    };
    let (msgs, intact) = match load_session_display_messages(src_path) {
        Ok((msgs, _state, intact)) => (msgs, intact),
        Err(err) => {
            guard.release();
            return Err(MoveSessionError::Store(err.to_string()));
        }
    };
    if !intact {
        guard.release();
        return Err(MoveSessionError::DisplayDamaged);
    }
    if msgs
        .iter()
        .any(|message| message.agent_composition.is_some())
    {
        guard.release();
        return Err(MoveSessionError::WorkspaceBound);
    }
    // Go ignores a missing or unreadable meta here: the labels default to
    // blank and the conversation still moves.
    let meta = load_branch_meta(src_path)
        .ok()
        .flatten()
        .unwrap_or_default();
    let carried = without_system(&msgs);
    let dst = match adopt_conversation(
        dst_dir,
        AdoptInput {
            messages: carried.clone(),
            title: meta.custom_title.clone(),
            model: meta.model.clone(),
            created_at: meta.created_at,
            updated_at: meta.updated_at,
            pinned: meta.pinned,
            archived: meta.archived,
            root: dst_root.to_owned(),
            record: AdoptRecord {
                kind: "move".to_owned(),
                from: src.to_owned(),
                from_root: meta.workspace_root.clone(),
                at: CreatedAt::now(),
            },
        },
    ) {
        Ok(dst) => dst,
        Err(err) => {
            guard.release();
            return Err(err);
        }
    };
    let dst_path = Path::new(&dst);
    // Go verifies before it releases: the re-read must be intact and its
    // digest must equal the source's, or the copy is taken back and the
    // original is left where it stands.
    let verify: Result<(), MoveSessionError> = match load_session_display_messages(dst_path) {
        Err(err) => Err(MoveSessionError::NotVerified(err.to_string())),
        Ok((_, _, false)) => Err(MoveSessionError::NotVerified(String::new())),
        Ok((back, _, true)) => {
            match (
                digest_session_messages(&carried),
                digest_session_messages(&back),
            ) {
                (Ok(want), Ok(got)) if want == got => Ok(()),
                // Go hands the source encoder's own refusal to writeErr;
                // every other verification miss is the sentinel.
                (Err(err), _) => Err(MoveSessionError::Store(err.to_string())),
                _ => Err(MoveSessionError::NotVerified(String::new())),
            }
        }
    };
    if let Err(err) = verify {
        guard.release();
        let _ = remove_session_artifacts(dst_path, &[] as &[&Path]);
        return Err(err);
    }
    if let Err(detail) = remove_whole_session(src_path) {
        guard.release();
        return Err(MoveSessionError::SourceNotRemoved { path: dst, detail });
    }
    // A lock file that survives is bookkeeping: the conversation is gone.
    let _ = guard.remove_sidecars_and_release();
    Ok(dst)
}

/// Leaves out the system messages (Go `withoutSystem`): they hold the old
/// project's own instructions, and the project that opens the conversation
/// writes its own.
fn without_system(msgs: &[Message]) -> Vec<Message> {
    msgs.iter()
        .filter(|message| message.role != Role::SYSTEM)
        .cloned()
        .collect()
}

/// Takes the conversation away with everything beside it (Go
/// `removeWholeSession`), including the directories that keep their own
/// lifecycle while it lives. Every refusal is joined; a missing artifact is
/// not one.
fn remove_whole_session(path: &Path) -> Result<(), String> {
    let mut errs: Vec<String> = Vec::new();
    if let Err(err) = remove_session_artifacts(path, &[] as &[&Path]) {
        errs.push(err.to_string());
    }
    for dir in [
        naming::session_checkpoint_dir(path),
        naming::session_jobs_dir(path),
        naming::session_inbox_dir(path),
    ] {
        if let Err(err) = fs::remove_dir_all(&dir)
            && err.kind() != io::ErrorKind::NotFound
        {
            errs.push(format!("{}: {err}", dir.display()));
        }
    }
    if errs.is_empty() {
        Ok(())
    } else {
        Err(errs.join("; "))
    }
}

/// Go `sameDir`: two spellings of one folder are one folder, and a path no
/// absolutisation can name is not a folder at all.
fn same_dir(a: &Path, b: &Path) -> bool {
    let (Ok(a), Ok(b)) = (std::path::absolute(a), std::path::absolute(b)) else {
        return false;
    };
    canonical_session_path(&a.to_string_lossy()) == canonical_session_path(&b.to_string_lossy())
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use reasonix_contract::provider::{Message, Role};

    use super::*;
    use crate::sessionstore::branch::save_branch_meta;
    use crate::sessionstore::eventlog::test_support::tempdir;
    use crate::sessionstore::session_lease::try_acquire_session_lease;

    fn msg(role: Role, content: &str) -> Message {
        Message {
            role,
            content: content.to_owned(),
            ..Message::default()
        }
    }

    fn write_source(dir: &Path, name: &str, msgs: Vec<Message>) -> PathBuf {
        let path = dir.join(name);
        let session = Session::new("");
        session.replace(msgs);
        session
            .save_if_absent(&path.to_string_lossy())
            .expect("seed transcript");
        path
    }

    fn staged_session(dir: &Path) -> PathBuf {
        let src = write_source(
            dir,
            "session.jsonl",
            vec![
                msg(Role::SYSTEM, "old project instructions"),
                msg(Role::USER, "hello"),
                msg(Role::ASSISTANT, "hi"),
            ],
        );
        for sidecar in naming::session_sidecar_files(&src) {
            // Never overwrite a sidecar the save pipeline already wrote
            // (its content is load-bearing); an empty JSON object is the
            // gentlest stand-in for the rest.
            if sidecar.exists() {
                continue;
            }
            fs::write(&sidecar, b"{}").expect("stage sidecar");
        }
        src
    }

    #[test]
    fn move_carries_the_conversation_and_leaves_authorization_behind() {
        let source = tempdir();
        let target = tempdir();
        let src = write_source(
            source.path(),
            "session.jsonl",
            vec![
                msg(Role::SYSTEM, "old project instructions"),
                msg(Role::USER, "hello"),
                msg(Role::ASSISTANT, "hi"),
                msg(Role::USER, "again"),
            ],
        );
        save_branch_meta(
            &src,
            BranchMeta {
                custom_title: "Refactor".to_owned(),
                model: "deepseek".to_owned(),
                pinned: true,
                workspace_root: source.path().to_string_lossy().into_owned(),
                ..BranchMeta::default()
            },
        )
        .expect("seed meta");
        fs::write(naming::session_goal_state(&src), b"{}").expect("stage goal");

        let dst = move_session(
            &src.to_string_lossy(),
            target.path(),
            &target.path().to_string_lossy(),
        )
        .expect("move succeeds");
        let dst_path = PathBuf::from(&dst);
        assert_eq!(dst_path.parent(), Some(target.path()));

        let (carried, _state, intact) =
            load_session_display_messages(&dst_path).expect("read the copy back");
        assert!(intact);
        assert_eq!(
            carried.iter().map(|m| m.role.clone()).collect::<Vec<_>>(),
            vec![Role::USER, Role::ASSISTANT, Role::USER]
        );
        assert_eq!(carried[0].content, "hello");

        let meta = load_branch_meta(&dst_path)
            .expect("meta reads")
            .expect("meta written");
        assert_eq!(meta.custom_title, "Refactor");
        assert_eq!(meta.model, "deepseek");
        assert!(meta.pinned);
        assert_eq!(meta.workspace_root, target.path().to_string_lossy());
        let record = meta.adopted.expect("adoption is recorded");
        assert_eq!(record.kind, "move");
        assert_eq!(record.from, src.to_string_lossy());
        assert_eq!(record.from_root, source.path().to_string_lossy());

        // What the old project allowed stays behind: the goal is not carried.
        assert!(!naming::session_goal_state(&dst_path).exists());
    }

    #[test]
    fn move_leaves_nothing_behind_at_the_source() {
        let source = tempdir();
        let target = tempdir();
        let src = staged_session(source.path());
        let sidecars = naming::session_sidecar_files(&src);

        move_session(
            &src.to_string_lossy(),
            target.path(),
            &target.path().to_string_lossy(),
        )
        .expect("move succeeds");

        assert!(!src.exists());
        for sidecar in &sidecars {
            assert!(!sidecar.exists(), "sidecar survived: {}", sidecar.display());
        }
    }

    #[test]
    fn move_removes_checkpoints_jobs_and_inbox_and_moves_none() {
        let source = tempdir();
        let target = tempdir();
        let src = write_source(
            source.path(),
            "session.jsonl",
            vec![msg(Role::USER, "hello")],
        );
        let mut staged: Vec<PathBuf> = Vec::new();
        for dir in [
            naming::session_checkpoint_dir(&src),
            naming::session_jobs_dir(&src),
            naming::session_inbox_dir(&src),
        ] {
            fs::create_dir_all(&dir).expect("stage dir");
            fs::write(dir.join("keep.json"), b"{}").expect("stage file");
            staged.push(dir);
        }
        let dst = PathBuf::from(
            move_session(
                &src.to_string_lossy(),
                target.path(),
                &target.path().to_string_lossy(),
            )
            .expect("move succeeds"),
        );

        for dir in &staged {
            assert!(!dir.exists(), "source kept its work: {}", dir.display());
        }
        let strays: Vec<String> = fs::read_dir(dst.parent().unwrap())
            .expect("read the target")
            .flatten()
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .filter(|name| {
                name.ends_with(".ckpt") || name.ends_with(".jobs") || name.ends_with(".inbox")
            })
            .collect();
        assert!(strays.is_empty(), "work moved along: {strays:?}");
    }

    #[test]
    fn move_refuses_a_session_someone_holds() {
        let source = tempdir();
        let target = tempdir();
        let src = write_source(
            source.path(),
            "session.jsonl",
            vec![msg(Role::USER, "hello")],
        );
        let lease = try_acquire_session_lease(&src.to_string_lossy()).expect("take the lease");

        let Err(MoveSessionError::Held(_)) = move_session(
            &src.to_string_lossy(),
            target.path(),
            &target.path().to_string_lossy(),
        ) else {
            panic!("a held conversation must refuse to move");
        };
        assert!(src.exists(), "the refusal left the original alone");

        lease.release();
        move_session(
            &src.to_string_lossy(),
            target.path(),
            &target.path().to_string_lossy(),
        )
        .expect("the move rides once the holder lets go");
    }

    #[test]
    fn move_refuses_the_same_folder_and_a_missing_source() {
        let source = tempdir();
        let src = write_source(
            source.path(),
            "session.jsonl",
            vec![msg(Role::USER, "hello")],
        );
        let target = tempdir();

        let Err(err) = move_session(
            &src.to_string_lossy(),
            source.path(),
            &target.path().to_string_lossy(),
        ) else {
            panic!("a folder is not moved into itself");
        };
        assert!(matches!(err, MoveSessionError::SameFolder));
        assert!(src.exists());

        let missing = source.path().join("nope.jsonl");
        let Err(err) = move_session(
            &missing.to_string_lossy(),
            target.path(),
            &target.path().to_string_lossy(),
        ) else {
            panic!("a missing conversation cannot move");
        };
        assert!(matches!(err, MoveSessionError::Store(_)));
    }

    #[test]
    fn move_reports_the_copy_when_the_refusal_outlives_it() {
        let source = tempdir();
        let target = tempdir();
        let src = write_source(
            source.path(),
            "session.jsonl",
            vec![msg(Role::USER, "hello")],
        );
        // The machine removes the transcript before its sidecars, so a
        // sidecar that resists removal leaves one refusal standing while
        // the copy is already whole — the shape of Go's ErrSourceNotRemoved.
        let stubborn = naming::session_goal_state(&src);
        fs::create_dir_all(&stubborn).expect("stage the resistant sidecar");
        fs::write(stubborn.join("blocker.json"), b"{}").expect("fill it");

        let Err(MoveSessionError::SourceNotRemoved { path, detail }) = move_session(
            &src.to_string_lossy(),
            target.path(),
            &target.path().to_string_lossy(),
        ) else {
            panic!("a survivor at the source must be named");
        };
        assert!(!detail.is_empty());
        assert!(Path::new(&path).exists(), "the arrived copy stands");
        assert!(stubborn.exists(), "the survivor is the staged sidecar");
    }
}
