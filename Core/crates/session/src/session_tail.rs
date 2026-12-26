//! Forking the newest part of a history too large to open (Go
//! `internal/session/control/session_tail.go`).
//!
//! The store already reads a tail without touching the source; this is the
//! half that turns it into a session the person can carry on in, so an
//! oversized transcript stays whole while the work moves to its tail.

use std::path::Path;

use reasonix_state::sessionstore::branch::{
    BRANCH_META_COUNTS_VERSION, BranchMeta, branch_id, load_branch_meta,
};
use reasonix_state::sessionstore::branch_save::{BranchSaveError, save_conversation_branch};
use reasonix_state::sessionstore::dag::DagError;
use reasonix_state::sessionstore::eventlog::replay::ReplayError;
use reasonix_state::sessionstore::eventlog::{
    SESSION_TAIL_BUDGET_BYTES, SessionReplayLimitError, SessionReplayLimits,
};
use reasonix_state::sessionstore::path::new_session_path;
use reasonix_state::sessionstore::session::Session;
use reasonix_state::sessionstore::session_tail::{
    SessionTail, SessionTailError, load_session_tail_with_limits, note_omitted_history,
};
use reasonix_state::sessionstore::sessionpreview::session_preview_from_messages;

use crate::controller::Controller;
use crate::turns::TurnController;

/// The controller facts a fork writes with (the Go `Controller` fields
/// `ForkSessionTail` reads). They are passed in so the fork is one store-level
/// path both a live runtime and a test can drive.
pub struct ForkOrigin<'a> {
    /// Where new transcripts land (Go `SessionDir`); empty persists nothing.
    pub session_dir: &'a str,
    /// The name new transcript files carry (Go `Label`).
    pub label: &'a str,
    pub workspace_root: &'a str,
    pub model: &'a str,
    pub agent_preset: &'a str,
}

/// Go `control.ErrBranchUnavailable`: a cut the conversation cannot be made
/// for. The reason renders from the variant, so a caller never matches text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BranchUnavailable {
    /// New sessions land in no folder, so there is nothing to fork one into.
    NotPersisted,
    /// No turn boundary was recorded for the turn, so where it ends is unknown.
    NoLiveBoundary,
    /// The recorded boundary is past the message log: a compaction took the
    /// turn the cut was asked for.
    CompactedPast,
    /// Go `ErrBranchStale`, which is one of these: the boundary survives and no
    /// longer names the turn it was recorded against.
    Stale,
}

impl std::fmt::Display for BranchUnavailable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotPersisted => f.write_str("sessions are not persisted here"),
            Self::NoLiveBoundary => f.write_str("no live boundary names that turn"),
            Self::CompactedPast => f.write_str("the conversation was compacted past it"),
            Self::Stale => f.write_str("the recorded boundary no longer names that turn"),
        }
    }
}

/// Why a tail did not become a session (Go: the errors `ForkSessionTail`
/// answers with, which the route maps onto distinct refusal codes).
#[derive(Debug)]
pub enum ForkSessionTailError {
    /// The conversation cannot be cut here at all.
    BranchUnavailable(BranchUnavailable),
    /// Go `sessionstore.ErrSessionReplayLimitExceeded`: the history is beyond
    /// even a partial read, so 413 is the answer, not 500.
    ReplayLimit(SessionReplayLimitError),
    /// Any other reason the tail could not be read.
    Tail(SessionTailError),
    /// The tail was read and the new session was not written.
    /// Boxed so the refusal stays smaller than the transcript it refuses.
    Branch(Box<BranchSaveError>),
}

impl std::fmt::Display for ForkSessionTailError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::BranchUnavailable(reason) => {
                write!(f, "this point cannot be branched: {reason}")
            }
            Self::ReplayLimit(err) => write!(f, "{err}"),
            Self::Tail(err) => write!(f, "{err}"),
            Self::Branch(err) => write!(f, "{err}"),
        }
    }
}

impl std::error::Error for ForkSessionTailError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::BranchUnavailable(_) => None,
            Self::ReplayLimit(err) => Some(err),
            Self::Tail(err) => Some(err),
            Self::Branch(err) => Some(err),
        }
    }
}

/// Carries the replay-limit identity out of a tail read instead of burying it
/// in the read's own error, in whichever of the two log forms tripped it.
fn tail_refusal(err: SessionTailError) -> ForkSessionTailError {
    match err {
        SessionTailError::Replay(ReplayError::Limit(limit)) => {
            ForkSessionTailError::ReplayLimit(limit)
        }
        SessionTailError::Log {
            source: DagError::Limit(limit),
            ..
        } => ForkSessionTailError::ReplayLimit(limit),
        other => ForkSessionTailError::Tail(other),
    }
}

/// Copies the newest part of the history at `source_path` into a new session
/// and answers with its path and how many messages were left out (Go
/// `ForkSessionTail`). The source is only read.
pub fn fork_session_tail(
    origin: &ForkOrigin<'_>,
    source_path: &Path,
) -> Result<(String, usize), ForkSessionTailError> {
    fork_session_tail_with_limits(
        origin,
        source_path,
        &SessionReplayLimits::default(),
        SESSION_TAIL_BUDGET_BYTES,
    )
}

/// The same fork under explicit replay budgets, the controller-level twin of
/// the store's `load_session_tail_with_limits`.
pub fn fork_session_tail_with_limits(
    origin: &ForkOrigin<'_>,
    source_path: &Path,
    limits: &SessionReplayLimits,
    budget: i64,
) -> Result<(String, usize), ForkSessionTailError> {
    if origin.session_dir.is_empty() {
        return Err(ForkSessionTailError::BranchUnavailable(
            BranchUnavailable::NotPersisted,
        ));
    }
    let tail = load_session_tail_with_limits(source_path, limits, budget).map_err(tail_refusal)?;
    let SessionTail {
        mut messages,
        dropped,
    } = tail;
    if dropped > 0 {
        note_omitted_history(&mut messages, dropped);
    }
    let (preview, turns) = session_preview_from_messages(&messages);
    let child = Session::new("");
    child.replace(messages);

    let path = new_session_path(origin.session_dir, origin.label);
    let mut meta = BranchMeta {
        parent_id: branch_id(&source_path.to_string_lossy()),
        workspace_root: origin.workspace_root.to_owned(),
        preview,
        turns,
        schema_version: BRANCH_META_COUNTS_VERSION,
        model: origin.model.to_owned(),
        agent_preset: origin.agent_preset.to_owned(),
        mode: "agent".to_owned(),
        ..BranchMeta::default()
    };
    // A source's own labels carry over; its run identity only when it recorded
    // one, because a blank model means the sidecar predates the fork's runtime.
    if let Ok(Some(source)) = load_branch_meta(source_path) {
        meta.name = source.name;
        meta.workspace_root = source.workspace_root;
        if !source.model.is_empty() {
            meta.model = source.model;
            meta.agent_preset = source.agent_preset;
            meta.mode = source.mode;
        }
    }
    // The tail fork carries no checkpoints (Go passes a no-op): the history it
    // dropped was never recorded as a turn boundary here.
    save_conversation_branch(&path, &child, meta, || Ok(()))
        .map_err(|err| ForkSessionTailError::Branch(Box::new(err)))?;
    Ok((path.to_string_lossy().into_owned(), dropped))
}

impl TurnController {
    /// Forks the tail of `source_path` under this runtime's own folder, label,
    /// model and role setting (Go `Controller.ForkSessionTail`). The caller
    /// keeps the source untouched; the mount owns the serialization Go holds
    /// with `bindMu`.
    pub fn fork_session_tail(
        &self,
        source_path: &Path,
    ) -> Result<(String, usize), ForkSessionTailError> {
        let session_dir = self.session_dir();
        let model = self.model_ref();
        let agent_preset = self.agent_preset();
        fork_session_tail(
            &ForkOrigin {
                session_dir: &session_dir,
                label: self.label(),
                workspace_root: &self.workspace_root(),
                model: &model,
                agent_preset: &agent_preset,
            },
            source_path,
        )
    }
}
