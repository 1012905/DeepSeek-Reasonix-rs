//! Controller inbox FIFO runner: active ownership, TurnDone durable ack,
//! pause/move/retry/delete/steer-cancel commands, and the
//! pause/steer-accepted/recovery/uncertain counters (Go `inbox_run.go`,
//! `inbox.go`, `inbox_pause.go`).
//!
//! Before this seam the controller bound an inbox store and admitted items
//! but drove no queue: no claim, no ownership tracking, no acknowledgement,
//! no command surface, and the runtime counters had no controller method to
//! hook.

use std::sync::Arc;
use std::sync::Mutex;
use std::time::Duration;

use reasonix_agent::approval::Policy;
use reasonix_agent::config::AgentConfig;
use reasonix_agent::sink::Discard;
use reasonix_provider::config::{ClientConfig, build_client};
use reasonix_session::seams::InboxTurnRunner;
use reasonix_session::turns::{InboxRefusal, TurnController, TurnControllerParts};
use reasonix_state::sessioninbox::{
    self, EnqueueRequest, INTENT_FOLLOWUP, INTENT_STEER, ORIGIN_USER, STATE_UNCERTAIN,
};
use reasonix_tools::Registry;

fn build_controller() -> Arc<TurnController> {
    let mut cfg = ClientConfig::new("relay", "http://127.0.0.1:0", "m");
    cfg.api_key = "k".to_owned();
    let provider: Arc<dyn reasonix_provider::Provider> =
        Arc::new(build_client(&cfg).expect("build client"));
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

fn bind_inbox(ctrl: &TurnController) -> tempfile::TempDir {
    let tmp = tempfile::tempdir().expect("tmp");
    let store = Arc::new(
        sessioninbox::Store::open(
            &tmp.path().join("session.jsonl"),
            sessioninbox::Limits::default(),
        )
        .expect("open inbox"),
    );
    ctrl.set_inbox(store);
    tmp
}

fn followup(submit: &str) -> EnqueueRequest {
    EnqueueRequest {
        intent: INTENT_FOLLOWUP,
        origin: ORIGIN_USER,
        envelope: sessioninbox::PromptEnvelope {
            submit_text: submit.to_owned(),
            display_text: submit.to_owned(),
            raw_text: submit.to_owned(),
            ..Default::default()
        },
        source: "test".to_owned(),
        ..EnqueueRequest::default()
    }
}

#[derive(Default)]
struct FakeRunner {
    calls: Mutex<Vec<(String, String)>>,
    fail: Mutex<Option<String>>,
}

impl InboxTurnRunner for FakeRunner {
    fn run_inbox_item(
        &self,
        item_id: &str,
        _meta: &sessioninbox::InboxItemMeta,
        envelope: &sessioninbox::PromptEnvelope,
    ) -> Result<(), String> {
        self.calls
            .lock()
            .unwrap()
            .push((item_id.to_owned(), envelope.submit_text.clone()));
        match self.fail.lock().unwrap().clone() {
            Some(err) => Err(err),
            None => Ok(()),
        }
    }
}

#[test]
fn next_queued_item_is_claimed_run_and_acked_on_turn_done() {
    let ctrl = build_controller();
    let _tmp = bind_inbox(&ctrl);
    let receipt = ctrl
        .enqueue_inbox(followup("remember the milk"))
        .expect("admit follow-up");

    let runner = Arc::new(FakeRunner::default());
    let dispatched = ctrl
        .dispatch_next_inbox_item(&*runner)
        .expect("dispatch next item");

    let dispatched = dispatched.expect("an item was queued");
    assert_eq!(dispatched.item_id, receipt.item_id);
    let calls = runner.calls.lock().unwrap();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].1, "remember the milk");

    // Ownership stays published until the TurnDone boundary acks dequeue.
    assert_eq!(ctrl.active_inbox_items(), vec![receipt.item_id.clone()]);
    ctrl.ack_active_inbox_items();

    // The TurnDone snapshot acknowledged dequeue: the queue is empty again and
    // ownership is untracked.
    let snapshot = ctrl.inbox_snapshot();
    assert!(snapshot.items.unwrap_or_default().is_empty());
    assert!(ctrl.active_inbox_items().is_empty());
}

#[test]
fn runner_failure_marks_the_item_uncertain_and_pauses_the_queue() {
    let ctrl = build_controller();
    let _tmp = bind_inbox(&ctrl);
    ctrl.enqueue_inbox(followup("flaky one")).expect("admit");

    let before = sessioninbox::metrics().uncertain;
    let runner = Arc::new(FakeRunner {
        fail: Mutex::new(Some("turn blew up".to_owned())),
        ..Default::default()
    });
    let result = ctrl.dispatch_next_inbox_item(&*runner);

    assert!(matches!(result, Err(InboxRefusal::Other)));
    let snapshot = ctrl.inbox_snapshot();
    let items = snapshot.items.unwrap_or_default();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].state, STATE_UNCERTAIN);
    assert!(snapshot.paused);
    assert!(sessioninbox::metrics().uncertain > before);
    assert!(ctrl.active_inbox_items().is_empty());
}

#[test]
fn accepted_steer_records_the_steer_counter() {
    let ctrl = build_controller();
    let _tmp = bind_inbox(&ctrl);
    let mut steer = followup("keep it short");
    steer.intent = INTENT_STEER;
    ctrl.enqueue_inbox(steer).expect("admit steer");

    let before = sessioninbox::metrics().steer_accepted;
    let runner = Arc::new(FakeRunner::default());
    ctrl.dispatch_next_inbox_item(&*runner)
        .expect("dispatch steer")
        .expect("item dispatched");
    assert!(sessioninbox::metrics().steer_accepted > before);
}

#[test]
fn pause_records_the_pause_counter_and_resume_reopens_the_queue() {
    let ctrl = build_controller();
    let _tmp = bind_inbox(&ctrl);

    let before = sessioninbox::metrics().paused;
    ctrl.pause_inbox(true).expect("pause");
    assert!(ctrl.inbox_snapshot().paused);
    assert!(sessioninbox::metrics().paused > before);

    ctrl.pause_inbox(false).expect("resume");
    assert!(!ctrl.inbox_snapshot().paused);
}

#[test]
fn move_retry_delete_and_steer_cancel_map_to_the_store_commands() {
    let ctrl = build_controller();
    let _tmp = bind_inbox(&ctrl);
    let first = ctrl
        .enqueue_inbox(followup("first"))
        .expect("admit first")
        .item_id;
    let second = ctrl
        .enqueue_inbox(followup("second"))
        .expect("admit second")
        .item_id;

    // Move the first item behind the second.
    ctrl.move_inbox_item(&first, 1).expect("move");
    let items = ctrl.inbox_snapshot().items.unwrap_or_default();
    assert_eq!(items[0].id, second);
    assert_eq!(items[1].id, first);

    // Delete the pending second item; the first stays queued.
    ctrl.delete_inbox_item(&second).expect("delete");
    let items = ctrl.inbox_snapshot().items.unwrap_or_default();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].id, first);

    // A steer that was never accepted cancels to a typed rejection, not a panic.
    let missing = ctrl.cancel_accepted_steer("does-not-exist");
    assert!(matches!(missing, Err(InboxRefusal::NotFound)));
}

#[test]
fn read_inbox_item_returns_the_envelope_admitted_with_it() {
    let ctrl = build_controller();
    let _tmp = bind_inbox(&ctrl);
    let receipt = ctrl.enqueue_inbox(followup("read me")).expect("admit");

    let (meta, envelope) = ctrl.read_inbox_item(&receipt.item_id).expect("read item");
    assert_eq!(meta.id, receipt.item_id);
    assert_eq!(envelope.submit_text, "read me");
}

#[test]
fn turn_done_acknowledges_every_active_item() {
    let ctrl = build_controller();
    let _tmp = bind_inbox(&ctrl);
    ctrl.enqueue_inbox(followup("one")).expect("admit one");
    ctrl.enqueue_inbox(followup("two")).expect("admit two");

    // Run both through the runner; the TurnDone boundary then acks the active
    // set as one receipt. The runner itself does not dequeue.
    let runner = Arc::new(FakeRunner::default());
    ctrl.dispatch_next_inbox_item(&*runner)
        .expect("first dispatch")
        .expect("first item");
    ctrl.dispatch_next_inbox_item(&*runner)
        .expect("second dispatch")
        .expect("second item");
    assert_eq!(ctrl.active_inbox_items().len(), 2);

    ctrl.ack_active_inbox_items();
    assert!(ctrl.active_inbox_items().is_empty());
    assert!(ctrl.inbox_snapshot().items.unwrap_or_default().is_empty());
}

#[test]
fn orphaned_in_flight_items_record_the_recovery_counter_on_snapshot() {
    let tmp = tempfile::tempdir().expect("tmp");
    let store = Arc::new(
        sessioninbox::Store::open(
            &tmp.path().join("session.jsonl"),
            sessioninbox::Limits::default(),
        )
        .expect("open inbox"),
    );
    let receipt = store.enqueue(followup("orphan")).expect("admit");
    store.claim_item(&receipt.item_id).expect("claim in-flight");

    let ctrl = build_controller();
    ctrl.set_inbox(store);

    let before = sessioninbox::metrics().recovered;
    ctrl.inbox_snapshot();
    assert!(
        sessioninbox::metrics().recovered > before,
        "an orphaned in-flight item recovered on snapshot records the recovery counter"
    );
}
