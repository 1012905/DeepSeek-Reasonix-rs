//! Message send guard (contract §18.22): one irreversible send receipt per
//! (generation, message) pair inside one runtime lineage.

use crate::effectscope::EffectReceipt;
use std::collections::BTreeSet;

/// The receipt-ID prefix that marks a send, shared with the recording owner.
const SEND_PREFIX: &str = "message-sent:";

/// Suppresses a second user-visible send of the same message in the same
/// generation. Retention is bounded by the receipt ledger, not by this store:
/// a key lives exactly as long as the receipt that justified it.
#[derive(Debug, Default)]
pub struct MessageSendGuard {
    seen: BTreeSet<String>,
}

impl MessageSendGuard {
    /// An empty guard.
    pub fn new() -> Self {
        Self::default()
    }

    /// Whether this is the first observation of `message_id` in `generation`.
    /// An unlabelled message has no identity to deduplicate, so it always
    /// passes instead of colliding with every other unlabelled send.
    pub fn try_record(&mut self, generation: u64, message_id: &str) -> bool {
        if message_id.is_empty() {
            return true;
        }
        self.seen.insert(format!("{generation}:{message_id}"))
    }

    /// Drops one message key.
    pub fn forget(&mut self, generation: u64, message_id: &str) {
        if message_id.is_empty() {
            return;
        }
        self.seen.remove(&format!("{generation}:{message_id}"));
    }

    /// Drops the key a leaving receipt carried. A send across a generation
    /// boundary is stored under the `#gen-<gen>` suffix, so the ID alone does
    /// not name the message; the component does when it was recorded.
    pub fn forget_receipt(&mut self, receipt: &EffectReceipt) {
        let Some(rest) = receipt.id.strip_prefix(SEND_PREFIX) else {
            return;
        };
        let message_id = if receipt.component.is_empty() {
            let suffix = format!("#gen-{}", receipt.generation);
            rest.strip_suffix(suffix.as_str()).unwrap_or(rest)
        } else {
            receipt.component.as_str()
        };
        self.forget(receipt.generation, message_id);
    }

    /// How many keys are held.
    pub fn len(&self) -> usize {
        self.seen.len()
    }

    /// Whether nothing is suppressed.
    pub fn is_empty(&self) -> bool {
        self.seen.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::effectscope::EffectClass;

    fn receipt(id: &str, generation: u64, component: &str) -> EffectReceipt {
        EffectReceipt {
            id: id.into(),
            owner: "control".into(),
            generation,
            component: component.into(),
            class: EffectClass::Irreversible,
            started_at: String::new(),
            completed_at: String::new(),
            compensation_status: "not_applicable".into(),
            error: String::new(),
        }
    }

    #[test]
    fn a_second_send_of_one_message_is_suppressed_only_within_its_generation() {
        let mut guard = MessageSendGuard::new();
        assert!(guard.try_record(4, "m1"));
        assert!(!guard.try_record(4, "m1"));
        assert!(guard.try_record(5, "m1"), "a new generation may re-send");
        assert_eq!(guard.len(), 2);
        guard.forget(4, "m1");
        assert!(guard.try_record(4, "m1"));
    }

    #[test]
    fn an_unlabelled_message_carries_no_key_to_suppress() {
        let mut guard = MessageSendGuard::new();
        assert!(guard.try_record(1, ""));
        assert!(guard.try_record(1, ""));
        assert!(guard.is_empty(), "nothing was recorded to suppress with");
        guard.forget(1, "");
        assert!(guard.is_empty());
    }

    #[test]
    fn a_leaving_send_receipt_forgets_the_key_it_recorded() {
        let mut guard = MessageSendGuard::new();
        assert!(guard.try_record(7, "body"));
        guard.forget_receipt(&receipt("message-sent:body", 7, ""));
        assert!(guard.is_empty(), "the receipt took its key with it");
        assert!(guard.try_record(7, "body"));

        guard.forget_receipt(&receipt("other:1", 7, ""));
        assert_eq!(guard.len(), 1, "a foreign receipt forgets nothing");

        let mut by_component = MessageSendGuard::new();
        assert!(by_component.try_record(9, "component-id"));
        by_component.forget_receipt(&receipt("message-sent:tail", 9, "component-id"));
        assert!(
            by_component.is_empty(),
            "the component names the key when the ID does not"
        );

        let mut suffixed = MessageSendGuard::new();
        assert!(suffixed.try_record(3, "suffixed"));
        suffixed.forget_receipt(&receipt("message-sent:suffixed#gen-3", 3, ""));
        assert!(suffixed.is_empty(), "the generation suffix is stripped");
    }

    #[test]
    fn a_component_on_the_receipt_wins_over_the_stripped_suffix() {
        // Go TestMessageDedupReceiptComponent: the message ID itself carries a
        // `#gen-2` literal, and the non-empty receipt component names the key
        // instead of the suffix-trimmed ID.
        let mut guard = MessageSendGuard::new();
        assert!(guard.try_record(2, "m#gen-2"));
        guard.forget_receipt(&receipt("message-sent:m#gen-2#gen-2", 2, "m#gen-2"));
        assert!(
            guard.try_record(2, "m#gen-2"),
            "the non-empty component forgets the recorded pair"
        );
    }
}
