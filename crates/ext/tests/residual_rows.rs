//! Residual rows for this wave, exercised through the public crate seam:
//! the receipt ledger feeding the resume policy (§18.8/§18.23), the message
//! send guard releasing through a send receipt (§18.22), and the runtime set's
//! generation guard and one-shot close (§18.24).

use reasonix_ext::effectscope::{Closer, DisposeContext, EffectClass, EffectReceipt};
use reasonix_ext::message_dedup::MessageSendGuard;
use reasonix_ext::receipt_store::{
    DEFAULT_RECEIPT_GENERATION_LIMIT, DEFAULT_RECEIPT_PER_GENERATION_LIMIT, ReceiptStore,
};
use reasonix_ext::recovery_policy::decide_resume;
use reasonix_ext::runtimeset::RuntimeSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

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
fn the_frozen_receipt_bounds_are_thirty_two_generations_and_256_each() {
    assert_eq!(DEFAULT_RECEIPT_GENERATION_LIMIT, 32);
    assert_eq!(DEFAULT_RECEIPT_PER_GENERATION_LIMIT, 256);
}

#[test]
fn an_irreversible_and_a_failed_compensation_reach_the_resume_decision() {
    let mut store = ReceiptStore::new();
    store.record(receipt(
        "submit",
        2,
        EffectClass::Irreversible,
        "not_applicable",
    ));
    store.record(receipt("write", 2, EffectClass::Compensatable, "failed"));

    let decision = decide_resume(Some(&store), 2);
    assert!(decision.allow_resume);
    assert!(!decision.clean_rollback);
    assert!(decision.has_irreversible);
    assert_eq!(decision.blocking, vec!["write".to_owned()]);
}

#[test]
fn the_send_guard_forgets_through_a_suffixed_message_sent_receipt() {
    let mut guard = MessageSendGuard::new();
    assert!(guard.try_record(2, "body"));
    assert!(!guard.try_record(2, "body"));

    let receipt = EffectReceipt {
        id: "message-sent:body#gen-2".into(),
        owner: "control".into(),
        generation: 2,
        component: String::new(),
        class: EffectClass::Irreversible,
        started_at: String::new(),
        completed_at: String::new(),
        compensation_status: "not_applicable".into(),
        error: String::new(),
    };
    guard.forget_receipt(&receipt);
    assert!(guard.is_empty());
    assert!(guard.try_record(2, "body"));
}

#[test]
fn the_runtime_set_refuses_stale_cleanup_and_closes_once_for_its_own_generation() {
    let counter = Arc::new(AtomicUsize::new(0));
    let counted: Closer = {
        let counter = Arc::clone(&counter);
        Box::new(move |_ctx: &DisposeContext| {
            counter.fetch_add(1, Ordering::SeqCst);
            Ok(())
        })
    };
    let mut set = RuntimeSet::new(9);
    set.add([counted]);

    assert!(
        !set.close_if_generation(8),
        "a stale build never closes this one"
    );
    assert_eq!(counter.load(Ordering::SeqCst), 0);
    assert!(set.close_if_generation(9));
    assert_eq!(counter.load(Ordering::SeqCst), 1);
    assert!(set.is_empty());

    set.close().unwrap();
    assert_eq!(
        counter.load(Ordering::SeqCst),
        1,
        "the second close releases nothing again"
    );
}
