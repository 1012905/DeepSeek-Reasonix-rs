//! Controller inbox admission: the controller holds the durable inbox
//! store and maps the store's typed enqueue failures onto controller
//! refusal identities (Go `EnqueueInbox`, internal/session/control/
//! inbox.go:320). Dispatch, active ownership, TurnDone ack, and
//! pause/move/retry/refresh are later waves and are not exercised here.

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

#[test]
fn admission_without_a_bound_inbox_is_unavailable() {
    let ctrl = build_controller();
    assert!(!ctrl.has_inbox());
    let refusal = ctrl.enqueue_inbox(EnqueueRequest::default());
    assert_eq!(refusal.err().unwrap(), InboxRefusal::Unavailable);
}

#[test]
fn enqueue_queues_a_followup_and_refuses_an_empty_envelope() {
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
    assert!(ctrl.has_inbox());

    let receipt = ctrl
        .enqueue_inbox(EnqueueRequest {
            intent: INTENT_FOLLOWUP,
            origin: ORIGIN_USER,
            envelope: reasonix_state::sessioninbox::PromptEnvelope {
                submit_text: "remember the milk".to_owned(),
                display_text: "remember the milk".to_owned(),
                raw_text: "remember the milk".to_owned(),
                ..reasonix_state::sessioninbox::PromptEnvelope::default()
            },
            source: "test".to_owned(),
            ..EnqueueRequest::default()
        })
        .expect("admit follow-up");
    assert!(!receipt.item_id.is_empty());
    assert_eq!(
        receipt.disposition,
        reasonix_state::sessioninbox::DISPOSITION_QUEUED_FOLLOWUP
    );

    let empty = ctrl.enqueue_inbox(EnqueueRequest::default());
    assert_eq!(empty.err().unwrap(), InboxRefusal::Empty);
}
