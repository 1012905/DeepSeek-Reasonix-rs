//! The production driver of a controller's durable inbox queue (LEDGER
//! SESS-061).
//!
//! [`TurnController::dispatch_next_inbox_item`](crate::turns::TurnController::dispatch_next_inbox_item)
//! owns the claim, the active-id set and the TurnDone acknowledgement; the
//! composition of the turn an item runs as lives behind [`InboxTurnRunner`].
//! This is the implementor the production path uses, so a queued follow-up is
//! claimed by the turn that closes rather than left in the queue until a
//! frontend pushes it.

use std::sync::{Arc, Weak};

use reasonix_state::sessioninbox::{InboxItemMeta, PromptEnvelope};

use crate::seams::InboxTurnRunner;
use crate::turns::TurnController;

/// Runs one claimed item as the next turn of the controller that queued it.
///
/// Held weakly on purpose: an item is durable and outlives a runtime the hub
/// dropped, and resurrecting that runtime to run it would publish a controller
/// no frontend can address. The refusal is what marks the item uncertain.
pub(crate) struct ControllerInboxRunner {
    controller: Weak<TurnController>,
}

impl ControllerInboxRunner {
    pub(crate) fn bound(controller: &Arc<TurnController>) -> Arc<Self> {
        Arc::new(Self {
            controller: Arc::downgrade(controller),
        })
    }
}

impl InboxTurnRunner for ControllerInboxRunner {
    fn run_inbox_item(
        &self,
        _item_id: &str,
        _meta: &InboxItemMeta,
        envelope: &PromptEnvelope,
    ) -> Result<(), String> {
        let Some(controller) = self.controller.upgrade() else {
            return Err("the runtime that queued this item is gone".to_owned());
        };
        // `dispatch_inbox` took the admission slot for this item, so the turn
        // enters through the admitted path and closes the slot at its end.
        let runtime = tokio::runtime::Handle::try_current()
            .map_err(|_| "no tokio runtime is driving this controller".to_owned())?;
        let input = envelope.submit_text.clone();
        runtime.spawn(async move {
            controller.run_admitted(&input).await;
        });
        Ok(())
    }
}
