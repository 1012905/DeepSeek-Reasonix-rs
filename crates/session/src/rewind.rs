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
//! Execution — the file revert, conversation truncate, checkpoint prune and the
//! surface events a committed rewind emits — is the next slice. This vertebra
//! only selects the snapshot and admits or refuses the plan at the controller
//! boundary.

use std::path::Path;
use std::sync::Arc;

use reasonix_state::checkpoint::{RewindError, RewindPlan, RewindScope, Store};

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
            .join("../..")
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
}
