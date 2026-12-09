//! Checkpoint transaction -> live session bridge (Go
//! `internal/session/control/rewind.go:30-89` `conversationApplier`).
//!
//! The checkpoint undo/rewind transactions revert files through the state
//! machine; this applier is the controller-side half that rewrites the live
//! conversation log and prunes the per-session checkpoints to match. It
//! implements the state [`ConversationApplier`] trait the transaction engine
//! calls back into during truncate, restore and compensation.
//!
//! The controller save seam ([`RewindSaveSeam`]) keeps the cut conversation as
//! a superseded version, re-validates the projection, and flushes the
//! rewritten transcript (Go `keepSupersededVersion`, `RevalidateProjection`,
//! `SnapshotRewrite`, `DropVersionMatching`). A `None` seam keeps the
//! in-memory-only behaviour of earlier waves.

use std::sync::Arc;

use reasonix_contract::provider::Message;
use reasonix_state::checkpoint::{
    ConversationApplier, ConversationError, ConversationPhase, Store,
};
use reasonix_state::sessionstore::Session;

use crate::seams::RewindSaveSeam;

/// Bridges checkpoint transactions to one controller's live session.
pub struct SessionRewindApplier {
    session: Arc<Session>,
    store: Option<Arc<Store>>,
    save: Option<Arc<dyn RewindSaveSeam>>,
}

impl SessionRewindApplier {
    /// Builds the bridge over the live session and its checkpoint store. The
    /// store is `None` for an in-memory session with no persisted checkpoints;
    /// checkpoint prune/restore then degrade to a no-op. The save seam is
    /// `None` when the controller has no persisted session path to flush to.
    pub fn new(session: Arc<Session>, store: Option<Arc<Store>>) -> Self {
        Self {
            session,
            store,
            save: None,
        }
    }

    /// Attach the controller save seam that retains, flushes and prunes
    /// superseded versions around the rewrite.
    pub fn with_save(
        session: Arc<Session>,
        store: Option<Arc<Store>>,
        save: Option<Arc<dyn RewindSaveSeam>>,
    ) -> Self {
        Self {
            session,
            store,
            save,
        }
    }
}

impl ConversationApplier for SessionRewindApplier {
    fn apply_conversation_truncate(
        &self,
        boundary: i64,
        forward: &[u8],
    ) -> Result<(), ConversationError> {
        let msgs = self.session.snapshot();
        let boundary = usize::try_from(boundary).map_err(|_| {
            ConversationError::external(
                ConversationPhase::ApplyConversationTruncate,
                "negative truncate boundary",
            )
        })?;
        if boundary > msgs.len() {
            return Err(ConversationError::external(
                ConversationPhase::ApplyConversationTruncate,
                "conversation rewound past this point",
            ));
        }

        // Keep the conversation about to be cut before the prefix replaces it
        // (Go keepSupersededVersion). Best-effort: a retained version failure
        // must not refuse the rewrite.
        if let Some(seam) = &self.save {
            seam.keep_superseded(&msgs);
        }

        self.session
            .rewrite(msgs[..boundary].to_vec(), "rewind_truncate");

        // Re-validate the projection, then flush the rewrite. If the flush
        // fails the transaction restores the pre-truncate log through the
        // compensation path (Go RestoreConversation on persist error).
        let Some(seam) = &self.save else {
            return Ok(());
        };
        if let Err(error) = seam.revalidate_and_flush() {
            let forward = if forward.is_empty() {
                serde_json::to_vec(&msgs).unwrap_or_default()
            } else {
                forward.to_vec()
            };
            let _ = self.restore_conversation(&forward);
            return Err(ConversationError::external(
                ConversationPhase::ApplyConversationTruncate,
                format!("persist conversation after rewind: {error}"),
            ));
        }
        Ok(())
    }

    fn restore_conversation(&self, forward: &[u8]) -> Result<(), ConversationError> {
        let msgs: Vec<Message> = serde_json::from_slice(forward).map_err(|source| {
            ConversationError::external(ConversationPhase::RestoreConversation, source)
        })?;
        self.session.rewrite(msgs.clone(), "rewind_restore");

        let Some(seam) = &self.save else {
            return Ok(());
        };
        if let Err(error) = seam.revalidate_and_flush() {
            return Err(ConversationError::external(
                ConversationPhase::RestoreConversation,
                format!("restore conversation: {error}"),
            ));
        }
        // The restore made the retained version redundant; drop the one
        // that matches the restored log (Go DropVersionMatching).
        seam.drop_restored_version(&msgs);
        Ok(())
    }

    fn truncate_checkpoints(&self, from_turn: i64) -> Result<(), ConversationError> {
        match &self.store {
            Some(store) => store.truncate_from(from_turn).map_err(|source| {
                ConversationError::external(ConversationPhase::TruncateCheckpoints, source)
            }),
            None => Ok(()),
        }
    }

    fn restore_checkpoints(&self, backup: &[u8]) -> Result<(), ConversationError> {
        let store = self.store.as_ref().ok_or_else(|| {
            ConversationError::external(
                ConversationPhase::RestoreCheckpoints,
                "checkpoints unavailable",
            )
        })?;
        store.restore_checkpoint_backup(backup).map_err(|source| {
            ConversationError::external(ConversationPhase::RestoreCheckpoints, source)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use reasonix_contract::provider::Role;

    fn user(content: &str) -> Message {
        Message {
            role: Role::USER,
            content: content.to_owned(),
            ..Default::default()
        }
    }

    fn assistant(content: &str) -> Message {
        Message {
            role: Role::ASSISTANT,
            content: content.to_owned(),
            ..Default::default()
        }
    }

    fn seeded_session() -> Arc<Session> {
        let session = Arc::new(Session::new("system"));
        session.rewrite(vec![user("u1"), assistant("a1"), user("u2")], "seed");
        session
    }

    #[test]
    fn truncate_beyond_the_conversation_is_rejected() {
        let applier = SessionRewindApplier::new(seeded_session(), None);

        let err = applier
            .apply_conversation_truncate(5, &[])
            .expect_err("a boundary past the log must refuse");
        assert_eq!(err.phase(), ConversationPhase::ApplyConversationTruncate);
    }

    #[test]
    fn truncate_keeps_the_prefix_and_restore_brings_the_log_back() {
        let session = seeded_session();
        let applier = SessionRewindApplier::new(session.clone(), None);

        let forward = serde_json::to_vec(&session.snapshot()).unwrap();
        applier
            .apply_conversation_truncate(1, &forward)
            .expect("truncate to the first message");
        assert_eq!(session.snapshot().len(), 1);

        applier
            .restore_conversation(&forward)
            .expect("restore the pre-truncate log");
        let restored = session.snapshot();
        assert_eq!(restored.len(), 3);
        assert_eq!(
            restored
                .iter()
                .map(|m| m.content.clone())
                .collect::<Vec<_>>(),
            vec!["u1", "a1", "u2"]
        );
    }

    #[test]
    fn checkpoint_truncate_delegates_to_the_store() {
        let dir = tempfile::tempdir().expect("tmp dir");
        let store = Arc::new(Store::new(Some(dir.path()), dir.path()));
        let applier = SessionRewindApplier::new(seeded_session(), Some(store));

        applier
            .truncate_checkpoints(2)
            .expect("prune checkpoints from turn 2");
    }

    #[test]
    fn checkpoint_restores_from_the_backup_when_a_store_is_present() {
        let dir = tempfile::tempdir().expect("tmp dir");
        let store = Arc::new(Store::new(Some(dir.path()), dir.path()));
        let applier = SessionRewindApplier::new(seeded_session(), Some(store));

        applier
            .restore_checkpoints(b"[]")
            .expect("restore an empty checkpoint backup");
    }

    #[test]
    fn checkpoint_restore_without_a_store_is_rejected() {
        let applier = SessionRewindApplier::new(seeded_session(), None);

        let err = applier
            .restore_checkpoints(b"[]")
            .expect_err("restore needs a checkpoint store");
        assert_eq!(err.phase(), ConversationPhase::RestoreCheckpoints);
    }

    #[test]
    fn the_restored_log_still_admits_a_further_truncate() {
        let session = seeded_session();
        let applier = SessionRewindApplier::new(session.clone(), None);

        let forward = serde_json::to_vec(&session.snapshot()).unwrap();
        applier
            .apply_conversation_truncate(1, &forward)
            .expect("truncate");
        applier.restore_conversation(&forward).expect("restore");

        // A second rewind over the restored log must still apply.
        applier
            .apply_conversation_truncate(2, &forward)
            .expect("further truncate after restore");
        assert_eq!(session.snapshot().len(), 2);
    }
}
