//! Inbox admission composition-mutation mutex and failure rollback (Go
//! `EnqueueInbox`'s `compositionMutationMu` guard, inbox.go:321; the
//! transaction rollback half of inbox.go:371-377). Concurrent enqueues take
//! one critical section at a time; a rejected admission leaves the prior
//! queue intact with no partial item.

use std::sync::Arc;
use std::time::Duration;

use reasonix_agent::approval::Policy;
use reasonix_agent::config::AgentConfig;
use reasonix_agent::sink::Discard;
use reasonix_provider::config::{ClientConfig, build_client};
use reasonix_session::turns::{InboxRefusal, TurnController, TurnControllerParts};
use reasonix_state::sessioninbox::{EnqueueRequest, INTENT_FOLLOWUP, ORIGIN_USER};
use reasonix_tools::Registry;

fn build_controller() -> Arc<TurnController> {
    let mut cfg = ClientConfig::new("relay", "http://127.0.0.1:0", "m");
    cfg.api_key = "k".to_owned();
    let provider: std::sync::Arc<dyn reasonix_provider::Provider> =
        std::sync::Arc::new(build_client(&cfg).expect("build client"));
    TurnController::new(TurnControllerParts {
        config: AgentConfig {
            model_ref: "relay/m".to_owned(),
            system_prompt: "test kernel".to_owned(),
            retry_backoff: Some(Duration::ZERO),
            ..AgentConfig::default()
        },
        provider,
        registry: Arc::new(Registry::new()),
        sink: Arc::new(Discard),
        workspace_root: "C:\\work\\proj".to_owned(),
        session_dir: String::new(),
        label: "m".to_owned(),
        approval: None,
        policy: Policy::default(),
        memory: None,
    })
}

fn followup(text: &str) -> EnqueueRequest {
    EnqueueRequest {
        intent: INTENT_FOLLOWUP,
        origin: ORIGIN_USER,
        envelope: reasonix_state::sessioninbox::PromptEnvelope {
            submit_text: text.to_owned(),
            display_text: text.to_owned(),
            raw_text: text.to_owned(),
            ..reasonix_state::sessioninbox::PromptEnvelope::default()
        },
        source: "test".to_owned(),
        ..EnqueueRequest::default()
    }
}

/// Two concurrent enqueues serialize through the composition mutex and both
/// land; the queue holds exactly the two admitted items, no interleaving
/// corruption.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn concurrent_enqueues_serialize_and_queue_both() {
    let tmp = tempfile::tempdir().expect("tmp");
    let store = Arc::new(
        reasonix_state::sessioninbox::Store::open(
            &tmp.path().join("session.jsonl"),
            reasonix_state::sessioninbox::Limits::default(),
        )
        .expect("open inbox"),
    );
    let ctrl = build_controller();
    ctrl.set_inbox(store.clone());

    let first = ctrl.clone();
    let second = ctrl.clone();
    let t1 = tokio::spawn(async move { first.enqueue_inbox(followup("one")) });
    let t2 = tokio::spawn(async move { second.enqueue_inbox(followup("two")) });
    let r1 = t1.await.expect("first task").expect("first admitted");
    let r2 = t2.await.expect("second task").expect("second admitted");

    assert!(!r1.item_id.is_empty(), "first receipt carries an item id");
    assert!(!r2.item_id.is_empty(), "second receipt carries an item id");
    assert_ne!(r1.item_id, r2.item_id, "the two items are distinct");
    assert_eq!(store.snapshot().capacity.items, 2, "both enqueues landed");
}

/// A rejected admission rolls back cleanly: the already-queued item survives
/// unchanged and no partial item appears in the snapshot.
#[test]
fn rejected_enqueue_rolls_back_and_leaves_the_queue_intact() {
    let tmp = tempfile::tempdir().expect("tmp");
    let store = Arc::new(
        reasonix_state::sessioninbox::Store::open(
            &tmp.path().join("session.jsonl"),
            reasonix_state::sessioninbox::Limits::default(),
        )
        .expect("open inbox"),
    );
    let ctrl = build_controller();
    ctrl.set_inbox(store.clone());

    ctrl.enqueue_inbox(followup("kept"))
        .expect("first follow-up admitted");
    assert_eq!(store.snapshot().capacity.items, 1);

    let rejected = ctrl.enqueue_inbox(EnqueueRequest::default());
    assert_eq!(rejected.err().unwrap(), InboxRefusal::Empty);
    assert_eq!(
        store.snapshot().capacity.items,
        1,
        "the rejected enqueue left no partial item"
    );
}
