//! The turn-scoped rewind preview at the controller seam (Go
//! `Controller.PrepareRewind`, internal/session/control/rewind.go:108-141): the
//! gate that refuses while a turn owns the session, the conversation boundary
//! read off the checkpoint store, and the `both`-scope downgrade.

use std::sync::Arc;
use std::time::Duration;

use reasonix_agent::approval::Policy;
use reasonix_agent::config::AgentConfig;
use reasonix_agent::sink::{Discard, Sink, kind};
use reasonix_contract::eventwire::event::Event;
use reasonix_provider::config::{ClientConfig, build_client};
use reasonix_session::rewind::RewindPrepareRefusal;
use reasonix_session::turns::{TurnController, TurnControllerParts};
use reasonix_state::checkpoint::RewindScope;
use reasonix_tools::Registry;
use tokio::io::AsyncWriteExt;
use tokio::net::TcpListener;

mod support;
use support::{HANG_GUARD, Wake};

/// `Discard` cannot be waited on: it drops the very event a test needs to see.
/// This sink keeps the kinds it was handed and announces each arrival.
#[derive(Default)]
struct Announce {
    kinds: std::sync::Mutex<Vec<String>>,
    wake: Wake,
}

impl Announce {
    async fn await_kind(&self, want: &str) -> Option<()> {
        self.wake
            .wait_for(HANG_GUARD, || {
                self.kinds
                    .lock()
                    .expect("kinds")
                    .iter()
                    .any(|k| k == want)
                    .then_some(())
            })
            .await
    }
}

impl Sink for Announce {
    fn emit(&self, event: Event) {
        self.kinds.lock().expect("kinds").push(event.kind);
        self.wake.emitted();
    }

    fn record_memory_recall(&self, _a: reasonix_contract::memory_recall::MemoryRecallAudit) {}
}

fn controller(base: &str) -> Arc<TurnController> {
    controller_with_sink(base, Arc::new(Discard))
}

fn controller_with_sink(base: &str, sink: Arc<dyn Sink>) -> Arc<TurnController> {
    let mut cfg = ClientConfig::new("relay", base, "m");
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
        sink,
        workspace_root: "C:\\work\\proj".to_owned(),
        session_dir: String::new(),
        label: "m".to_owned(),
        approval: None,
        policy: Policy::default(),
        memory: None,
    })
}

/// A stream whose headers arrive and whose body never does: the turn stays
/// admitted while the test previews a rewind.
async fn serve_hanging_stream() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let Ok((mut sock, _)) = listener.accept().await else {
            return;
        };
        // Framing, not a read count, says the request ended: answering on the
        // first segment leaves the transport's body still in flight.
        reasonix_testkit::relay::drain_request(&mut sock).await;
        let head = reasonix_testkit::relay::declare_close(
            b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\n".to_vec(),
        );
        sock.write_all(&head).await.ok();
        tokio::time::sleep(Duration::from_secs(3600)).await;
    });
    format!("http://{addr}")
}

#[tokio::test]
async fn a_turn_owns_the_session_and_the_preview_refuses() {
    let seen = Arc::new(Announce::default());
    let ctrl = controller_with_sink(&serve_hanging_stream().await, seen.clone());
    let running = tokio::spawn({
        let ctrl = ctrl.clone();
        async move { ctrl.submit("in flight").await }
    });
    // The guard is load-bearing: a hung test costs the whole CI job, hiding
    // every later crate's result. It bounds a livelock only; the announced turn
    // decides the verdict.
    if seen.await_kind(kind::TURN_STARTED).await.is_none() {
        ctrl.cancel();
        panic!("the turn never announced itself within the guard");
    }
    assert!(ctrl.running(), "the announced turn owns the session");

    assert_eq!(
        ctrl.rewind_prepare(0, RewindScope::Both).unwrap_err(),
        RewindPrepareRefusal::TurnRunning,
        "Go's rotation gate refuses the preview while a turn is running"
    );

    ctrl.cancel();
    running.await.expect("task joined").expect("turn admitted");
    assert!(!ctrl.running());
    assert!(
        ctrl.rewind_prepare(0, RewindScope::Both)
            .is_ok_and(|plan| plan.turn == 0),
        "the idle session previews the plan the running one refused"
    );
}

#[test]
fn the_preview_reports_the_boundary_the_checkpoint_store_recorded() {
    let ctrl = controller("http://127.0.0.1:1");
    let store = ctrl
        .checkpoint_store()
        .expect("the controller binds a checkpoint store");
    // Turn 1 opened with the transcript at message 7; turn 2 was never opened.
    store.begin(1, "first", 7).expect("begin checkpoint");

    let bound = ctrl
        .rewind_prepare(1, RewindScope::Both)
        .expect("preview of a checkpointed turn");
    assert!(bound.has_boundary);
    assert_eq!(bound.boundary_index, 7);
    assert!(
        bound.can_conversation,
        "a recorded boundary is what admits the conversation truncate"
    );
    assert_eq!(bound.session_revision, 0, "the controller's own revision");

    let unbound = ctrl
        .rewind_prepare(2, RewindScope::Both)
        .expect("preview of a turn nothing checkpointed");
    assert!(!unbound.has_boundary);
    assert_eq!(unbound.boundary_index, 0);
    assert!(!unbound.can_conversation);
    assert!(
        !unbound.can_files,
        "the both-scope downgrade clears file restore with the conversation"
    );
    assert_eq!(
        unbound.disabled_reason, "conversation boundary unavailable",
        "Go names the missing boundary, and nothing overwrites a reason the store set"
    );
    assert!(!unbound.requires_confirmation());
}

#[test]
fn a_conversation_scope_keeps_file_restore_out_of_the_plan() {
    let ctrl = controller("http://127.0.0.1:1");
    ctrl.checkpoint_store()
        .expect("store")
        .begin(1, "first", 3)
        .expect("begin checkpoint");

    let plan = ctrl
        .rewind_prepare(1, RewindScope::Conversation)
        .expect("conversation preview");
    assert!(plan.can_conversation);
    assert!(
        !plan.can_files,
        "the downgrade is the both scope's; a conversation plan never promised files"
    );
    assert!(!plan.requires_confirmation());
}
