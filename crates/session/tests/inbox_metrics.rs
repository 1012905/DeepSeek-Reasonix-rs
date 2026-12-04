//! Controller inbox telemetry: the controller records the Go
//! control/inbox.go:373-389 counters on its admit/refuse paths. Dispatch,
//! active ownership, and TurnDone acknowledgement are later waves.

use std::sync::Arc;
use std::time::Duration;

use reasonix_agent::approval::Policy;
use reasonix_agent::config::AgentConfig;
use reasonix_agent::sink::Discard;
use reasonix_provider::config::{ClientConfig, build_client};
use reasonix_session::turns::{InboxRefusal, TurnController, TurnControllerParts};
use reasonix_state::sessioninbox::{EnqueueRequest, INTENT_FOLLOWUP, ORIGIN_USER};
use reasonix_tools::Registry;

const SUBMIT: &str = "remember the milk";

fn build_controller() -> Arc<TurnController> {
    let mut cfg = ClientConfig::new("relay", "http://127.0.0.1:0", "m");
    cfg.api_key = "k".to_owned();
    let provider = build_client(&cfg).expect("build client");
    TurnController::new(TurnControllerParts {
        config: AgentConfig {
            model_ref: "relay/m".to_owned(),
            system_prompt: "test kernel".to_owned(),
            retry_backoff: Some(Duration::ZERO),
            ..AgentConfig::default()
        },
        provider: Arc::new(provider),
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

#[test]
fn admitted_and_refused_inbox_items_record_the_controller_counters() {
    let tmp = tempfile::tempdir().expect("tmp");
    let store = Arc::new(
        reasonix_state::sessioninbox::Store::open(
            &tmp.path().join("session.jsonl"),
            reasonix_state::sessioninbox::Limits::default(),
        )
        .expect("open inbox"),
    );
    let ctrl = build_controller();
    ctrl.set_inbox(store);

    let before = reasonix_state::sessioninbox::metrics();
    let receipt = ctrl
        .enqueue_inbox(followup(SUBMIT))
        .expect("admit follow-up");
    assert!(!receipt.item_id.is_empty());
    let after_admit = reasonix_state::sessioninbox::metrics();
    assert_eq!(after_admit.enqueue - before.enqueue, 1);
    assert_eq!(
        after_admit.enqueue_bytes - before.enqueue_bytes,
        SUBMIT.len() as i64
    );
    assert_eq!(after_admit.tx_fail - before.tx_fail, 0);

    let tmp2 = tempfile::tempdir().expect("tmp");
    let tight = Arc::new(
        reasonix_state::sessioninbox::Store::open(
            &tmp2.path().join("session.jsonl"),
            reasonix_state::sessioninbox::Limits {
                max_item_bytes: 1,
                ..reasonix_state::sessioninbox::Limits::default()
            },
        )
        .expect("open tight inbox"),
    );
    ctrl.set_inbox(tight);
    let before_refuse = reasonix_state::sessioninbox::metrics();
    let refusal = ctrl
        .enqueue_inbox(followup("a message too long for one byte"))
        .expect_err("capacity refusal");
    assert!(matches!(refusal, InboxRefusal::ItemTooLarge));
    let after_refuse = reasonix_state::sessioninbox::metrics();
    assert_eq!(
        after_refuse.capacity_reject - before_refuse.capacity_reject,
        1
    );
    assert_eq!(after_refuse.tx_fail - before_refuse.tx_fail, 0);
}
