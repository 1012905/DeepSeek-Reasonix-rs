//! Controller-facing rewind preview and admission seam (Go
//! `internal/session/control/rewind.go`).
//!
//! The state checkpoint [`Store`] already owns plan, coverage, conflict and
//! revision computation; this adapter exposes the controller-typed surface the
//! hub calls before committing a rewind. It mirrors the two validation gates
//! Go runs between preview and commit: the plan must still be live
//! (`UnknownOrExpiredPlan`) and the conversation must not have changed since
//! the plan was previewed (`SessionRevisionMismatch`).
//!
//! The commit half hands the prepared plan to the checkpoint transaction,
//! bridging the live session through the recovery applier. Persistence flush,
//! projection revalidation and the post-commit surface events stay with the
//! controller save seam. The undo half reverses a landed rewind through the
//! inverse transaction the store retained.

use std::path::Path;
use std::sync::Arc;

use reasonix_state::checkpoint::{
    FileRevertError, RewindError, RewindPlan, RewindResult, RewindScope, RewindUndo, Store,
    StoreError, TransactionError,
};
use reasonix_state::sessionstore::Session;

use crate::recovery_applier::SessionRewindApplier;
use crate::seams::RewindSaveSeam;

/// Why a turn-scoped preview was refused before any plan was built (Go
/// `PrepareRewind`'s gate arms). Go hands these to `writeErr`, which reaches
/// the client as an untranslated plain-text 500; here each arm carries an
/// identity because a caller must tell a busy runtime from an uncheckpointed
/// one. `Store::prepare_rewind` is infallible — its own failures are plan
/// fields (`can_files`, `disabled_reason`, `conflicts`), not refusals.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RewindPrepareRefusal {
    /// The runtime holds no checkpoint handle (Go: `checkpoints unavailable`).
    CheckpointsUnavailable,
    /// A turn owns the session, so no boundary is stable to preview (Go:
    /// `errTurnRunningRotation`, wording "cannot rewind while a turn is running").
    TurnRunning,
}

/// Why a prepared plan was refused at the controller boundary. The identity
/// is the variant, never a sentence (Go's typed admission errors).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RewindRefusal {
    /// The plan id is unknown or has expired (Go: `UnknownOrExpiredPlan`).
    UnknownOrExpiredPlan,
    /// The conversation revision changed after the plan was previewed (Go:
    /// `SessionRevisionMismatch`).
    SessionRevisionMismatch,
}

impl From<RewindError> for RewindRefusal {
    fn from(err: RewindError) -> Self {
        match err {
            RewindError::UnknownOrExpiredPlan => Self::UnknownOrExpiredPlan,
            RewindError::SessionRevisionMismatch => Self::SessionRevisionMismatch,
        }
    }
}

/// Why a prepared plan could not be committed (the execution half of the
/// rewind boundary). The gate-level identities mirror [`RewindRefusal`]; the
/// operational variants identify the busy/conflict conditions the transaction
/// engine refused on. The opaque `Other` carries the engine's message for the
/// cases the controller does not classify further.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RewindCommitRefusal {
    /// The plan id is unknown or has expired (Go: `UnknownOrExpiredPlan`).
    UnknownOrExpiredPlan,
    /// The conversation revision changed after the plan was previewed (Go:
    /// `SessionRevisionMismatch`).
    SessionRevisionMismatch,
    /// The workspace mutation barrier is busy (Go: `BarrierBusy`).
    BarrierBusy,
    /// An active background writer prevents the rewind (Go: `ActiveWriters`).
    ActiveWriters,
    /// The workspace token changed after the plan was previewed.
    WorkspaceTokenMismatch,
    /// The revert found file conflicts (Go: precheck/undo conflicts).
    FileConflicts,
    /// The plan is disabled for its scope.
    PlanDisabled,
    /// A turn owns the session, so no conversation boundary is stable to restore
    /// to (Go: `errTurnRunningRotation`).
    TurnRunning,
    /// The transaction id names no live undo offer: it was consumed, invalidated by
    /// a newer turn or transcript swap, or never recorded.
    UndoNotAvailable { transaction_id: String },
    /// An inverse transaction is recorded and awaiting recovery, which freezes the
    /// rewind boundary until it settles.
    UndoRecoveryPending,
    /// Any other transaction-engine refusal the controller does not classify.
    Other(String),
}

impl From<RewindRefusal> for RewindCommitRefusal {
    fn from(refusal: RewindRefusal) -> Self {
        match refusal {
            RewindRefusal::UnknownOrExpiredPlan => Self::UnknownOrExpiredPlan,
            RewindRefusal::SessionRevisionMismatch => Self::SessionRevisionMismatch,
        }
    }
}

impl From<TransactionError> for RewindCommitRefusal {
    fn from(err: TransactionError) -> Self {
        match &err {
            TransactionError::Rewind(RewindError::UnknownOrExpiredPlan) => {
                Self::UnknownOrExpiredPlan
            }
            TransactionError::Rewind(RewindError::SessionRevisionMismatch) => {
                Self::SessionRevisionMismatch
            }
            TransactionError::BarrierBusy => Self::BarrierBusy,
            TransactionError::ActiveWriters => Self::ActiveWriters,
            TransactionError::WorkspaceTokenMismatch { .. } => Self::WorkspaceTokenMismatch,
            TransactionError::PrecheckConflicts(_) | TransactionError::UndoFileConflicts(_) => {
                Self::FileConflicts
            }
            TransactionError::PlanDisabled => Self::PlanDisabled,
            TransactionError::UndoNotAvailable { transaction_id } => Self::UndoNotAvailable {
                transaction_id: transaction_id.clone(),
            },
            TransactionError::Store(StoreError::UndoRecoveryPending) => Self::UndoRecoveryPending,
            _ => Self::Other(err.to_string()),
        }
    }
}

impl From<FileRevertError> for RewindCommitRefusal {
    fn from(err: FileRevertError) -> Self {
        match err {
            FileRevertError::UnknownOrExpiredPlan => Self::UnknownOrExpiredPlan,
            FileRevertError::Rejected { .. } => Self::FileConflicts,
            FileRevertError::Transaction(tx) => Self::from(tx),
        }
    }
}

/// Controller-side handle over one session's checkpoint [`Store`].
#[derive(Clone, Debug)]
pub struct RewindController {
    store: Arc<Store>,
}

impl RewindController {
    /// Builds the handle over a workspace root and its checkpoint directory.
    /// `checkpoint_dir` is `None` for an in-memory session with no persisted
    /// checkpoints.
    pub fn new(root: &Path, checkpoint_dir: Option<&Path>) -> Self {
        Self {
            store: Arc::new(Store::new(checkpoint_dir, root)),
        }
    }

    /// Wraps a store the controller already owns, so prepare and commit share
    /// the same in-memory plan registry (Go: one `checkpoints.storeRef()`).
    pub fn from_store(store: Arc<Store>) -> Self {
        Self { store }
    }

    /// Previews a rewind to `turn` in `scope`, recording the current session
    /// revision and the conversation boundary the truncate would reach (Go
    /// `PrepareRewind`). The returned plan carries the per-scope feasibility
    /// flags (`can_files`, `can_conversation`) and any conflicts.
    pub fn prepare(
        &self,
        turn: i64,
        scope: RewindScope,
        session_revision: i64,
        boundary: i64,
        has_boundary: bool,
    ) -> RewindPlan {
        self.store
            .prepare_rewind(turn, scope, session_revision, boundary, has_boundary)
    }

    /// Re-checks the plan against the current revision before commit. Refuses
    /// with the typed identity when the plan is stale or the conversation has
    /// moved on (Go `validatePlanSessionRevision`).
    pub fn validate(&self, plan_id: &str, current_revision: i64) -> Result<(), RewindRefusal> {
        self.store
            .validate_plan_session_revision(plan_id, current_revision)
            .map_err(RewindRefusal::from)
    }

    /// Commits a prepared rewind against the live session (Go `CommitRewind` /
    /// `UndoRewind` execution half). Re-validates the plan against the current
    /// revision, bridges the live session to the checkpoint transaction through
    /// [`SessionRewindApplier`], and hands the revert to the store. The
    /// conversation truncate, checkpoint prune and compensation restore run
    /// inside the transaction; the save seam retains the superseded version,
    /// re-validates the projection and flushes the rewritten transcript.
    ///
    /// `conversation_forward` is the pre-rewind log the transaction keeps for
    /// compensation restore; `current_revision` is the revision the preview
    /// was taken at; `save` is the controller save seam (`None` for a
    /// persisted-less in-memory session).
    pub fn commit(
        &self,
        plan_id: &str,
        current_revision: i64,
        session: Arc<Session>,
        conversation_forward: &[u8],
        save: Option<Arc<dyn RewindSaveSeam>>,
    ) -> Result<RewindResult, RewindCommitRefusal> {
        self.validate(plan_id, current_revision)?;
        let applier = SessionRewindApplier::with_save(session, Some(self.store.clone()), save);
        self.store
            .commit_rewind(
                plan_id,
                current_revision,
                conversation_forward,
                Some(&applier),
                None,
            )
            .map_err(RewindCommitRefusal::from)
    }

    /// Reverses a landed rewind (Go `UndoRewind`'s execution half). The store
    /// validates the retained inverse by transaction id, so a consumed or
    /// invalidated offer is refused before a byte moves, and the same session
    /// bridge the commit ran through restores the cut conversation and flushes it.
    pub fn undo(
        &self,
        transaction_id: &str,
        session: Arc<Session>,
        save: Option<Arc<dyn RewindSaveSeam>>,
    ) -> Result<RewindResult, RewindCommitRefusal> {
        let applier = SessionRewindApplier::with_save(session, Some(self.store.clone()), save);
        self.store
            .undo_rewind(transaction_id, Some(&applier), None)
            .map_err(RewindCommitRefusal::from)
    }

    /// The rewind the session can still undo (Go `storeRef().AvailableUndo()`),
    /// absent when no landed transaction retains a reversible one. The store
    /// owns every eligibility rule, including the pending-transaction gate.
    pub fn available_undo(&self) -> Option<RewindUndo> {
        self.store.available_undo()
    }

    /// Borrows the underlying store for the execution slice.
    pub fn store(&self) -> &Store {
        &self.store
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tempdir() -> tempfile::TempDir {
        let base = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../..")
            .join("target")
            .join("test-tmp");
        std::fs::create_dir_all(&base).expect("create test-tmp base");
        tempfile::Builder::new()
            .prefix(".tmprewind")
            .tempdir_in(&base)
            .expect("create rewind test temp dir")
    }

    #[test]
    fn conversation_scope_requires_a_boundary_to_be_admitted() {
        let dir = tempdir();
        let controller = RewindController::new(dir.path(), None);

        let without_boundary = controller.prepare(3, RewindScope::Conversation, 1, 0, false);
        assert!(
            !without_boundary.can_conversation,
            "a rewind across the turn boundary is refused when no boundary exists"
        );

        let with_boundary = controller.prepare(3, RewindScope::Conversation, 1, 2, true);
        assert!(
            with_boundary.can_conversation,
            "conversation truncate is admitted when a boundary exists"
        );
    }

    #[test]
    fn validate_rejects_an_unknown_or_expired_plan() {
        let dir = tempdir();
        let controller = RewindController::new(dir.path(), None);

        let refusal = controller.validate("plan-does-not-exist", 1).unwrap_err();
        assert_eq!(refusal, RewindRefusal::UnknownOrExpiredPlan);
    }

    #[test]
    fn validate_rejects_a_revision_mismatch_after_preview() {
        let dir = tempdir();
        let controller = RewindController::new(dir.path(), None);
        let plan = controller.prepare(3, RewindScope::Code, 7, 0, false);

        // The preview was taken at revision 7; the conversation moved to 9.
        let refusal = controller.validate(&plan.plan_id, 9).unwrap_err();
        assert_eq!(refusal, RewindRefusal::SessionRevisionMismatch);
    }

    #[test]
    fn validate_accepts_a_plan_still_on_the_previewed_revision() {
        let dir = tempdir();
        let controller = RewindController::new(dir.path(), None);
        let plan = controller.prepare(3, RewindScope::Code, 7, 0, false);

        controller
            .validate(&plan.plan_id, 7)
            .expect("the plan still matches the previewed revision");
    }

    #[test]
    fn commit_rejects_an_unknown_plan_before_executing() {
        let dir = tempdir();
        let controller = RewindController::new(dir.path(), None);
        let session = Arc::new(Session::new("system"));

        let refusal = controller
            .commit("plan-does-not-exist", 1, session, b"", None)
            .unwrap_err();
        assert_eq!(refusal, RewindCommitRefusal::UnknownOrExpiredPlan);
    }

    #[test]
    fn commit_rejects_a_revision_mismatch_after_preview() {
        let dir = tempdir();
        let controller = RewindController::new(dir.path(), None);
        let plan = controller.prepare(3, RewindScope::Code, 7, 0, false);
        let session = Arc::new(Session::new("system"));

        let refusal = controller
            .commit(&plan.plan_id, 9, session, b"", None)
            .unwrap_err();
        assert_eq!(refusal, RewindCommitRefusal::SessionRevisionMismatch);
    }

    #[test]
    fn transaction_errors_map_to_the_controller_typed_refusals() {
        let cases: Vec<(TransactionError, RewindCommitRefusal)> = vec![
            (
                TransactionError::Rewind(RewindError::UnknownOrExpiredPlan),
                RewindCommitRefusal::UnknownOrExpiredPlan,
            ),
            (
                TransactionError::Rewind(RewindError::SessionRevisionMismatch),
                RewindCommitRefusal::SessionRevisionMismatch,
            ),
            (
                TransactionError::BarrierBusy,
                RewindCommitRefusal::BarrierBusy,
            ),
            (
                TransactionError::ActiveWriters,
                RewindCommitRefusal::ActiveWriters,
            ),
            (
                TransactionError::WorkspaceTokenMismatch {
                    expected: "a".into(),
                    actual: "b".into(),
                },
                RewindCommitRefusal::WorkspaceTokenMismatch,
            ),
            (
                TransactionError::PrecheckConflicts(Vec::new()),
                RewindCommitRefusal::FileConflicts,
            ),
            (
                TransactionError::PlanDisabled,
                RewindCommitRefusal::PlanDisabled,
            ),
        ];
        for (error, expected) in cases {
            assert_eq!(RewindCommitRefusal::from(error), expected);
        }
    }
}
