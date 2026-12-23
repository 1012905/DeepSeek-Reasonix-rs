//! The adjudication journal's producers, at the controller boundary (Go:
//! `adjudication_test.go`'s ask round-trips and the inherit-at-turn-start
//! case). An ask must reach the journal before the card becomes observable,
//! its disposition must be what the waiter actually hit, and a barrier left
//! open by a dead run must be handed to the next turn exactly once.

use std::collections::BTreeSet;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use reasonix_agent::approval::{ApprovalConfig, AskAnswer, mode};
use reasonix_agent::config::AgentConfig;
use reasonix_agent::sink::Sink;
use reasonix_contract::eventwire::event::Event;
use reasonix_contract::memory_recall::MemoryRecallAudit;
use reasonix_provider::config::{ClientConfig, build_client};
use reasonix_session::adjudication::{
    BARRIER_CANCELLED, BARRIER_RESOLVED, BARRIER_SUPERSEDED, BARRIER_TIMED_OUT,
    adjudication_history, open_barrier,
};
use reasonix_session::controller::Controller;
use reasonix_session::turns::{TurnController, TurnControllerParts};
use reasonix_state::sessionstore::branch::load_branch_meta;
use reasonix_tools::Registry;

mod support;
use support::{HANG_GUARD, PROMPT_DEADLINE, Wake};

fn tempdir() -> tempfile::TempDir {
    let base = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../..")
        .join("target")
        .join("test-tmp");
    std::fs::create_dir_all(&base).expect("create test-tmp base");
    tempfile::Builder::new()
        .prefix(".tmpproducer")
        .tempdir_in(&base)
        .expect("create producer test temp dir")
}

fn chunked_sse(frames: &[&str]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(
        b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\n\r\n",
    );
    for frame in frames {
        let line = format!("data: {frame}\n\n");
        out.extend_from_slice(format!("{:x}\r\n", line.len()).into_bytes().as_slice());
        out.extend_from_slice(line.as_bytes());
        out.extend_from_slice(b"\r\n");
    }
    out.extend_from_slice(b"0\r\n\r\n");
    out
}

fn tool_call_frame(index: usize, id: &str, name: &str, arguments: &str) -> String {
    let escaped = arguments.replace('\\', "\\\\").replace('"', "\\\"");
    format!(
        r#"{{"choices":[{{"delta":{{"tool_calls":[{{"index":{index},"id":"{id}","function":{{"name":"{name}","arguments":"{escaped}"}}}}]}}}}]}}"#
    )
}

fn text_frame(t: &str) -> String {
    let escaped = t.replace('\\', "\\\\").replace('"', "\\\"");
    format!(r#"{{"choices":[{{"delta":{{"content":"{escaped}"}}}}]}}"#)
}

fn usage_frame(prompt: i64, completion: i64, finish: &str) -> String {
    format!(
        r#"{{"choices":[{{"delta":{{}},"finish_reason":"{finish}"}}],"usage":{{"prompt_tokens":{prompt},"completion_tokens":{completion},"total_tokens":{}}}}}"#,
        prompt + completion
    )
}

/// Canned relay answering each accepted connection with the next scripted
/// response, then closing.
async fn serve_responses(responses: Vec<Vec<u8>>) -> String {
    reasonix_testkit::relay::scripted(responses).await.base
}

#[derive(Default)]
struct Recorder {
    events: Mutex<Vec<Event>>,
    wake: Wake,
}

impl Recorder {
    fn shared() -> Arc<Self> {
        Arc::new(Self::default())
    }

    fn events_of(&self, name: &str) -> Vec<Event> {
        self.events
            .lock()
            .expect("recorder lock")
            .iter()
            .filter(|e| e.kind == name)
            .cloned()
            .collect()
    }
}

impl Sink for Recorder {
    fn emit(&self, e: Event) {
        self.events.lock().expect("recorder lock").push(e);
        self.wake.emitted();
    }

    fn record_memory_recall(&self, _a: MemoryRecallAudit) {}
}

fn registry() -> Arc<Registry> {
    let registry = Registry::new();
    registry.add(reasonix_tools::builtin::ask_tool());
    Arc::new(registry)
}

fn controller(
    base: &str,
    sink: Arc<dyn Sink>,
    session_dir: &str,
    timeout: Duration,
) -> Arc<TurnController> {
    let mut cfg = ClientConfig::new("relay", base, "m");
    cfg.api_key = "k".to_owned();
    let provider: Arc<dyn reasonix_provider::Provider> = Arc::new(build_client(&cfg).unwrap());
    TurnController::new(TurnControllerParts {
        config: AgentConfig {
            model_ref: "relay/m".to_owned(),
            system_prompt: "You are the test kernel.".to_owned(),
            retry_backoff: Some(Duration::ZERO),
            ..AgentConfig::default()
        },
        provider,
        registry: registry(),
        sink,
        workspace_root: ".".to_owned(),
        session_dir: session_dir.to_owned(),
        label: "m".to_owned(),
        approval: Some(ApprovalConfig {
            mode: mode::ASK,
            timeout,
        }),
        policy: reasonix_agent::approval::Policy::default(),
        memory: None,
    })
}

fn ask_args() -> String {
    r#"{"questions":[{"header":"Library","question":"which library","options":[{"label":"A"},{"label":"B"}]}]}"#
        .to_owned()
}

fn ask_turn_responses() -> Vec<Vec<u8>> {
    vec![
        chunked_sse(&[
            &tool_call_frame(0, "call_ask", "ask", &ask_args()),
            &usage_frame(10, 8, "tool_calls"),
            "[DONE]",
        ]),
        chunked_sse(&[
            &text_frame("Picked A."),
            &usage_frame(20, 5, "stop"),
            "[DONE]",
        ]),
    ]
}

/// The first recorded ask id, or `None` at the guard. The guard bounds a
/// livelock only: one hung test costs the whole CI job, hiding every later
/// crate's result, while the recorded event decides the verdict.
async fn wait_for_ask_id(rec: &Arc<Recorder>) -> Option<String> {
    rec.wake
        .wait_for(HANG_GUARD, || {
            rec.events_of("ask_request")
                .first()
                .and_then(|e| e.ask.as_ref())
                .map(|a| a.id.clone())
        })
        .await
}

fn journal_of(ctrl: &TurnController) -> Vec<reasonix_session::adjudication::AdjudicationEntry> {
    let path = ctrl.session_path();
    assert!(!path.is_empty(), "the turn pinned a transcript path");
    adjudication_history(Path::new(&path))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_answered_ask_journals_open_then_resolved_with_one_frame_per_move() {
    let base = serve_responses(ask_turn_responses()).await;
    let dir = tempdir();
    let rec = Recorder::shared();
    let ctrl = controller(
        &base,
        rec.clone(),
        &dir.path().to_string_lossy(),
        PROMPT_DEADLINE,
    );
    let submit_ctrl = ctrl.clone();
    let submission = tokio::spawn(async move { submit_ctrl.submit("ask me").await });
    let Some(id) = wait_for_ask_id(&rec).await else {
        ctrl.cancel();
        panic!("no ask_request reached the recorder within the guard");
    };

    // The card was observable only after the journal already owed the answer.
    let opened = journal_of(&ctrl);
    assert_eq!(opened.len(), 1, "the barrier is recorded before the answer");
    assert_eq!(opened[0].id, id);
    assert_eq!(opened[0].kind, "ask");
    assert_eq!(opened[0].summary, "which library");
    assert!(opened[0].open());

    assert!(ctrl.answer(
        &id,
        vec![AskAnswer {
            id: "q1".to_owned(),
            selected: vec!["A".to_owned()],
        }]
    ));
    let receipt = submission.await.expect("turn task").expect("admitted");
    assert!(receipt.error.is_none(), "{receipt:?}");

    let entries = journal_of(&ctrl);
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].disposition, BARRIER_RESOLVED);

    // One payload-free invalidation per state move; clients re-read the list.
    let frames = rec.events_of("adjudications_changed");
    assert_eq!(frames.len(), 2, "open and resolved each moved the list");
    for frame in &frames {
        assert!(
            frame.ask.is_none() && frame.approval.is_none(),
            "payload-free"
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_unanswered_ask_journals_timed_out() {
    let base = serve_responses(vec![
        chunked_sse(&[
            &tool_call_frame(0, "call_ask", "ask", &ask_args()),
            &usage_frame(10, 8, "tool_calls"),
            "[DONE]",
        ]),
        chunked_sse(&[
            &text_frame("moved on"),
            &usage_frame(20, 5, "stop"),
            "[DONE]",
        ]),
    ])
    .await;
    let dir = tempdir();
    let rec = Recorder::shared();
    let ctrl = controller(
        &base,
        rec.clone(),
        &dir.path().to_string_lossy(),
        Duration::from_millis(150),
    );
    let receipt = ctrl.submit("ask me").await.expect("admitted");
    assert!(receipt.error.is_none(), "the skip still closes the turn");

    let entries = journal_of(&ctrl);
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].disposition, BARRIER_TIMED_OUT);
    assert_eq!(rec.events_of("adjudications_changed").len(), 2);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_cancelled_ask_journals_cancelled() {
    let base = serve_responses(ask_turn_responses()).await;
    let dir = tempdir();
    let rec = Recorder::shared();
    let ctrl = controller(
        &base,
        rec.clone(),
        &dir.path().to_string_lossy(),
        PROMPT_DEADLINE,
    );
    let submit_ctrl = ctrl.clone();
    let submission = tokio::spawn(async move { submit_ctrl.submit("ask me").await });
    let Some(id) = wait_for_ask_id(&rec).await else {
        ctrl.cancel();
        panic!("no ask_request reached the recorder within the guard");
    };
    ctrl.cancel();
    submission.await.expect("turn task").expect("admitted");

    let entries = journal_of(&ctrl);
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].id, id);
    assert_eq!(entries[0].disposition, BARRIER_CANCELLED);
    assert_eq!(rec.events_of("adjudications_changed").len(), 2);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn turn_start_supersedes_a_barrier_left_open_by_a_dead_run() {
    let base = serve_responses(vec![chunked_sse(&[
        &text_frame("carried on"),
        &usage_frame(10, 4, "stop"),
        "[DONE]",
    ])])
    .await;
    let dir = tempdir();
    let rec = Recorder::shared();
    let ctrl = controller(
        &base,
        rec.clone(),
        &dir.path().to_string_lossy(),
        Duration::from_secs(5),
    );
    ctrl.ensure_session_path();
    let transcript = std::path::PathBuf::from(ctrl.session_path());
    open_barrier(&transcript, "ask-dead", "ask", "a lost question").expect("seed the journal");
    assert_eq!(
        ctrl.inherit_interruptions(""),
        0,
        "no marker identity, no handover"
    );
    assert!(journal_of(&ctrl)[0].open());

    let receipt = ctrl.submit("continue").await.expect("admitted");
    assert!(receipt.error.is_none(), "{receipt:?}");

    let entries = journal_of(&ctrl);
    assert_eq!(entries[0].disposition, BARRIER_SUPERSEDED);
    assert!(
        !entries[0].superseded_by.is_empty(),
        "the edge names the turn"
    );
    assert_eq!(rec.events_of("adjudications_changed").len(), 1, "one move");

    // The marker is gone once the turn committed, and a quiet turn supersedes
    // nothing and emits nothing.
    let meta = load_branch_meta(&transcript)
        .expect("sidecar")
        .expect("sidecar");
    assert!(
        meta.in_flight_turn.is_none(),
        "the completed turn cleared its marker"
    );
    let base2 = serve_responses(vec![chunked_sse(&[
        &text_frame("again"),
        &usage_frame(10, 4, "stop"),
        "[DONE]",
    ])])
    .await;
    let rec2 = Recorder::shared();
    let ctrl2 = controller(
        &base2,
        rec2.clone(),
        &dir.path().to_string_lossy(),
        Duration::from_secs(5),
    );
    let receipt = ctrl2.submit("second").await.expect("admitted");
    assert!(receipt.error.is_none(), "{receipt:?}");
    assert!(
        rec2.events_of("adjudications_changed").is_empty(),
        "nothing was superseded, so nothing moved"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_barrier_with_a_live_owner_is_never_superseded() {
    let base = serve_responses(ask_turn_responses()).await;
    let dir = tempdir();
    let rec = Recorder::shared();
    let ctrl = controller(
        &base,
        rec.clone(),
        &dir.path().to_string_lossy(),
        PROMPT_DEADLINE,
    );
    let submit_ctrl = ctrl.clone();
    let submission = tokio::spawn(async move { submit_ctrl.submit("ask me").await });
    let Some(id) = wait_for_ask_id(&rec).await else {
        ctrl.cancel();
        panic!("no ask_request reached the recorder within the guard");
    };

    // Mid-ask, the pending card is a live owner, not an interruption.
    assert_eq!(
        reasonix_session::adjudication::interrupted_adjudications(
            &std::path::PathBuf::from(ctrl.session_path()),
            &BTreeSet::from([id.clone()]),
        )
        .len(),
        0
    );

    assert!(ctrl.answer(
        &id,
        vec![AskAnswer {
            id: "q1".to_owned(),
            selected: vec!["A".to_owned()],
        }]
    ));
    submission.await.expect("turn task").expect("admitted");
}
