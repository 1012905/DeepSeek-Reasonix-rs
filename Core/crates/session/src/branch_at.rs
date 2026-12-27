//! Cutting a new session out of the middle of a conversation (Go
//! `internal/session/control/branch_at.go`).
//!
//! A rewind destroys the source; a branch leaves it whole and running, so the
//! cut has to be provable against what the checkpoint store recorded rather
//! than against the transcript's current length. Go holds one rotation lease
//! from the boundary lookup through the write; this build has no rotation
//! concept, so the admission phase is the reading, and a cut taken while a turn
//! runs goes through the closed-turn arm, which trusts only a boundary it can
//! name the prompt of.
//!
//! The two cuts Go's nullable turn argument separates are not both offered
//! here: the route requires a turn, so the tip cut and the session swap that
//! follows it belong to Go's `Branch` verb, which has no caller in this tree.

use std::collections::BTreeMap;
use std::path::Path;

use reasonix_contract::provider::{Message, Role};
use reasonix_state::checkpoint::Meta as CheckpointMeta;
use reasonix_state::checkpoint::Store;
use reasonix_state::sessionstore::branch::{
    BRANCH_META_COUNTS_VERSION, BranchMeta, branch_id, rename_session,
};
use reasonix_state::sessionstore::branch_save::{BranchSaveError, save_conversation_branch};
use reasonix_state::sessionstore::path::new_session_path;
use reasonix_state::sessionstore::preview::{strip_transient_user_blocks, user_message_text};
use reasonix_state::sessionstore::session::inherit_compaction_state;
use reasonix_state::sessionstore::session::{SaveError, Session};
use reasonix_state::sessionstore::sessionpreview::session_preview_from_messages;
use reasonix_state::store::naming;

use crate::controller::Controller;
use crate::session_tail::{BranchUnavailable, ForkOrigin};
use crate::turns::TurnController;

/// Why a branch was not written (Go's `ErrBranchUnavailable`,
/// `ErrBranchStale` and `ErrTurnRunning` sentinels plus the store failures
/// underneath them). The variant is the identity a caller branches on; the
/// mounted route projects each one onto its own dotted code.
#[derive(Debug)]
pub enum BranchAtError {
    /// The conversation cannot be cut at this point. `turn` is the one asked
    /// for, carried so the refusal names it without the caller re-deriving it.
    Unavailable {
        turn: i64,
        reason: BranchUnavailable,
    },
    /// Go `ErrTurnRunning`: a turn owns the session and this cut would land
    /// inside it, or a background job of this session has not finished.
    TurnRunning,
    /// The branch transcript, sidecar or copied checkpoints did not land.
    Save(Box<BranchSaveError>),
    /// The source transcript could not be persisted before the cut, so the
    /// branch would copy a history that exists only in memory.
    Persist(SaveError),
}

impl BranchAtError {
    fn unavailable(turn: i64, reason: BranchUnavailable) -> Self {
        Self::Unavailable { turn, reason }
    }
}

impl std::fmt::Display for BranchAtError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unavailable { turn, reason } => {
                write!(f, "this point cannot be branched: {reason} (turn {turn})")
            }
            Self::TurnRunning => f.write_str("a turn of this session is still running"),
            Self::Save(err) => write!(f, "{err}"),
            Self::Persist(err) => write!(f, "{err}"),
        }
    }
}

impl std::error::Error for BranchAtError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Save(err) => Some(err.as_ref()),
            Self::Persist(err) => Some(err),
            Self::Unavailable { .. } | Self::TurnRunning => None,
        }
    }
}

impl TurnController {
    /// Copies the conversation as it stood at the end of `turn` into a new
    /// session beside the source and answers with its path (Go
    /// `Controller.BranchAt`). The source keeps its own transcript and path:
    /// adopting the branch is Go's `Branch` verb, not this call.
    pub fn branch_at(&self, turn: i64, name: &str) -> Result<String, BranchAtError> {
        let session_dir = self.session_dir();
        let model = self.model_ref();
        let agent_preset = self.agent_preset();
        let workspace_root = self.workspace_root();
        let origin = ForkOrigin {
            session_dir: &session_dir,
            label: self.label(),
            workspace_root: &workspace_root,
            model: &model,
            agent_preset: &agent_preset,
        };
        if session_dir.is_empty() {
            return Err(BranchAtError::unavailable(
                turn,
                BranchUnavailable::NotPersisted,
            ));
        }
        let source_path = self.session_path();
        // Go's rotation gate stops a turn starting while this runs; the nearest
        // reading this build has is the admission phase, and the closed-turn arm
        // is what a running turn leaves available.
        if self.running() {
            return self.branch_closed_turn(turn, name, &origin, &source_path);
        }
        let jobs_busy = self
            .job_table()
            .is_some_and(|table| table.has_unfinished_for_session(&branch_id(&source_path)));
        if jobs_busy {
            return Err(BranchAtError::TurnRunning);
        }
        let store = self.checkpoint_store();
        let bounds = store.as_ref().map_or_else(BTreeMap::new, |s| s.bounds());
        let src = self.session().snapshot();
        let tip = i64::try_from(src.len()).unwrap_or(i64::MAX);
        let (_, end) = cut_of_turn(&bounds, turn, tip)
            .map_err(|reason| BranchAtError::unavailable(turn, reason))?;
        // The cut is durable before it is copied, so the branch cannot name a
        // transcript the source has not committed (Go orders it the same way).
        self.snapshot().map_err(BranchAtError::Persist)?;
        let end = usize::try_from(end).unwrap_or(src.len());
        create_branch_prefix(
            &origin,
            Path::new(&source_path),
            store.as_deref(),
            &src[..end],
            name,
            crate::plan_mode::branch_mode(self.plan_mode()),
        )
    }

    /// The arm a running turn leaves: the requested turn is closed, so its cut
    /// is where the *next* recorded turn starts, and it is trusted only while
    /// the message there is that turn's own prompt. The newest turn is refused
    /// because its end is still moving; reading the live transcript without
    /// persisting it is deliberate, since the running turn owns the write.
    fn branch_closed_turn(
        &self,
        turn: i64,
        name: &str,
        origin: &ForkOrigin<'_>,
        source_path: &str,
    ) -> Result<String, BranchAtError> {
        let store = self.checkpoint_store();
        let bounds = store.as_ref().map_or_else(BTreeMap::new, |s| s.bounds());
        let src = self.session().snapshot();
        let tip = i64::try_from(src.len()).unwrap_or(i64::MAX);
        let (_, end) = match cut_of_turn(&bounds, turn, tip) {
            // Nothing is recorded for this turn, so nothing here can be
            // verified against a transcript that is still being written.
            Err(_) => return Err(BranchAtError::TurnRunning),
            Ok(cut) => cut,
        };
        if end >= tip {
            return Err(BranchAtError::TurnRunning);
        }
        let index = usize::try_from(end).unwrap_or(src.len());
        let checkpoints = store.as_ref().map_or_else(Vec::new, |s| s.list());
        if !names_user_message(&bounds, &checkpoints, end, &src[index]) {
            return Err(BranchAtError::unavailable(turn, BranchUnavailable::Stale));
        }
        create_branch_prefix(
            origin,
            Path::new(source_path),
            store.as_deref(),
            &src[..index],
            name,
            crate::plan_mode::branch_mode(self.plan_mode()),
        )
    }
}

/// Writes `src` as a new session under `origin`'s folder (Go
/// `createBranchPrefix`), the one writer every cut goes through. The source
/// keeps its own transcript, boundaries and sidecars: what travels is the
/// prefix, the boundaries inside it, and a projection fold only while the
/// prefix still covers it.
fn create_branch_prefix(
    origin: &ForkOrigin<'_>,
    source_path: &Path,
    store: Option<&Store>,
    src: &[Message],
    name: &str,
    mode: &str,
) -> Result<String, BranchAtError> {
    let name = name.trim();
    let (preview, turns) = session_preview_from_messages(src);
    let child = Session::new("");
    child.replace(src.to_vec());
    let path = new_session_path(origin.session_dir, origin.label);
    let meta = BranchMeta {
        name: name.to_owned(),
        parent_id: branch_id(&source_path.to_string_lossy()),
        workspace_root: origin.workspace_root.to_owned(),
        preview,
        turns,
        schema_version: BRANCH_META_COUNTS_VERSION,
        model: origin.model.to_owned(),
        agent_preset: origin.agent_preset.to_owned(),
        mode: mode.to_owned(),
        ..BranchMeta::default()
    };
    let cut = i64::try_from(src.len()).unwrap_or(i64::MAX);
    let destination = naming::session_checkpoint_dir(&path);
    let child_id = branch_id(&path.to_string_lossy());
    let source = source_path.to_string_lossy().into_owned();
    let messages = src.to_vec();
    save_conversation_branch(&path, &child, meta, || {
        if let Some(store) = store
            && let Err(err) = store.copy_conversation_prefix_to(&destination, &child_id, cut)
        {
            return Err(Box::new(err.into()));
        }
        // A fold travels only while its digest ends inside the branch, so
        // history after the cut can never leak into its summary.
        inherit_compaction_state(&source, &path, &messages);
        if !name.is_empty()
            && let Err(err) = rename_session(&path, name)
        {
            return Err(Box::new(err.into()));
        }
        Ok(())
    })
    .map_err(|err| BranchAtError::Save(Box::new(err)))
    .map(|()| path.to_string_lossy().into_owned())
}

/// Where `turn`'s messages stop and where they started: the start of the next
/// recorded turn, or `tip` when it is the newest (Go
/// `checkpointManager.endOfTurn`). Two refusals come out of one fold: a turn
/// with no recorded boundary, and a boundary the transcript no longer reaches
/// because a compaction swallowed the turn it named.
fn cut_of_turn(
    bounds: &BTreeMap<i64, i64>,
    turn: i64,
    tip: i64,
) -> Result<(i64, i64), BranchUnavailable> {
    let Some((start, end)) = end_of_turn(bounds, turn, tip) else {
        return Err(BranchUnavailable::NoLiveBoundary);
    };
    if start > tip {
        return Err(BranchUnavailable::CompactedPast);
    }
    Ok((start, end))
}

fn end_of_turn(bounds: &BTreeMap<i64, i64>, turn: i64, tip: i64) -> Option<(i64, i64)> {
    let start = *bounds.get(&turn)?;
    let end = bounds
        .values()
        .filter(|bound| **bound > start && **bound < tip)
        .copied()
        .min()
        .unwrap_or(tip);
    Some((start, end))
}

/// Whether the message at `index` is the prompt the turn starting there
/// recorded (Go `checkpointManager.namesUserMessage`). This is what a boundary
/// is checked against before it is trusted to cut a transcript that is still
/// being written: a rewrite or a compaction can leave that index holding a
/// different message, and a cut there would split a turn in half.
fn names_user_message(
    bounds: &BTreeMap<i64, i64>,
    checkpoints: &[CheckpointMeta],
    index: i64,
    msg: &Message,
) -> bool {
    // Two turns can record one boundary; the earlier one owns it.
    let Some(turn) = bounds
        .iter()
        .filter(|(_, bound)| **bound == index)
        .map(|(turn, _)| *turn)
        .min()
    else {
        return false;
    };
    if msg.role != Role::USER {
        return false;
    }
    checkpoints
        .iter()
        .find(|meta| meta.turn == turn)
        .is_some_and(|meta| {
            user_message_text(msg) == strip_transient_user_blocks(&meta.prompt).trim()
        })
}
