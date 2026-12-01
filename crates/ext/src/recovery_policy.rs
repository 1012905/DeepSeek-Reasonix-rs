//! Resume policy (contract §18.23): what recovery may claim about one
//! generation from the receipts its ledger still holds.

use crate::receipt_store::ReceiptStore;
use serde::Serialize;

/// The product-facing recovery answer for a generation. An irreversible receipt
/// never produces `clean_rollback`, and nothing here blocks resuming the
/// session: the external work already happened whether or not it is undone.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ResumeDecision {
    pub allow_resume: bool,
    pub clean_rollback: bool,
    #[serde(rename = "hasIrreversible")]
    pub has_irreversible: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub blocking: Vec<String>,
}

/// Projects one generation's recoverability onto the resume answer. A lineage
/// with no ledger at all has no evidence against it, so it resumes clean.
pub fn decide_resume(store: Option<&ReceiptStore>, generation: u64) -> ResumeDecision {
    let Some(store) = store else {
        return ResumeDecision {
            allow_resume: true,
            clean_rollback: true,
            ..Default::default()
        };
    };
    let recovered = store.assess_recoverability(generation);
    ResumeDecision {
        allow_resume: true,
        clean_rollback: recovered.clean,
        has_irreversible: recovered.has_irreversible,
        notes: recovered.notes,
        blocking: recovered.blocking,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::effectscope::{EffectClass, EffectReceipt};
    use crate::receipt_store::ReceiptStore;

    fn receipt(id: &str, generation: u64, class: EffectClass, status: &str) -> EffectReceipt {
        EffectReceipt {
            id: id.into(),
            owner: "control".into(),
            generation,
            component: String::new(),
            class,
            started_at: String::new(),
            completed_at: String::new(),
            compensation_status: status.into(),
            error: String::new(),
        }
    }

    #[test]
    fn a_lineage_without_a_ledger_resumes_clean() {
        let decision = decide_resume(None, 3);
        assert!(decision.allow_resume && decision.clean_rollback);
        let json = serde_json::to_string(&decision).unwrap();
        assert_eq!(
            json,
            r#"{"allowResume":true,"cleanRollback":true,"hasIrreversible":false}"#
        );
    }

    #[test]
    fn a_failed_compensation_blocks_clean_rollback_and_names_the_receipt() {
        let mut store = ReceiptStore::new();
        store.record(receipt("write", 2, EffectClass::Compensatable, "failed"));
        let decision = decide_resume(Some(&store), 2);
        assert!(decision.allow_resume);
        assert!(!decision.clean_rollback);
        assert!(!decision.has_irreversible);
        assert_eq!(decision.blocking, vec!["write".to_owned()]);
        let json = serde_json::to_string(&decision).unwrap();
        assert_eq!(
            json,
            r#"{"allowResume":true,"cleanRollback":false,"hasIrreversible":false,"notes":["compensatable effect write not fully compensated"],"blocking":["write"]}"#
        );
    }

    #[test]
    fn irreversible_work_blocks_the_rollback_claim_but_never_the_resume() {
        let mut store = ReceiptStore::new();
        store.record(receipt(
            "submit",
            4,
            EffectClass::Irreversible,
            "not_applicable",
        ));
        let decision = decide_resume(Some(&store), 4);
        assert!(decision.allow_resume);
        assert!(!decision.clean_rollback);
        assert!(decision.has_irreversible);
        assert!(
            decision
                .notes
                .contains(&"irreversible effect submit cannot be rolled back".to_owned())
        );

        let mut compensated = ReceiptStore::new();
        compensated.record(receipt("write", 5, EffectClass::Compensatable, "applied"));
        let clean = decide_resume(Some(&compensated), 5);
        assert!(
            clean.clean_rollback && !clean.has_irreversible && clean.blocking.is_empty(),
            "{clean:?}"
        );
        assert!(decide_resume(Some(&compensated), 6).clean_rollback);
    }
}
