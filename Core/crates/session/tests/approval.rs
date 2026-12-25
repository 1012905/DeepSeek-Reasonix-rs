//! The approval gate at the controller boundary (Go:
//! `approval_e2e_test.go`, `headless_approval_test.go`,
//! `effect_ask_timeout_test.go`): a tool call is gated → asked → answered →
//! executed, and the unanswered path is refused with a typed identity.
//! The seam-level oracles live in `Core/crates/agent/tests/approval.rs`.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use reasonix_agent::TurnError;
use reasonix_agent::approval::{ApprovalConfig, DecisionInput, Policy, mode};
use reasonix_agent::config::AgentConfig;
use reasonix_agent::sink::Sink;
use reasonix_contract::eventwire::event::Event;
use reasonix_contract::memory_recall::MemoryRecallAudit;
use reasonix_provider::ProviderError;
use reasonix_provider::config::{ClientConfig, build_client};
use reasonix_session::memory::FilesystemMemoryStore;
use reasonix_session::target_access::PolicyTargetAccess;
use reasonix_session::turns::{TurnController, TurnControllerParts};
use reasonix_state::memory::Store;
use reasonix_tools::Registry;
use reasonix_tools::wiring::{WireEnv, assemble_registry_with_env};

mod support;
use support::{HANG_GUARD, PROMPT_DEADLINE, Wake};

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

/// [serve_responses] that also reports accepted connections. The count is the
/// leak detector, and the seam takes it before an answer is chosen, so an
/// over-dial is recorded too.
async fn serve_counted_responses(responses: Vec<Vec<u8>>) -> (String, Arc<AtomicUsize>) {
    let relay = reasonix_testkit::relay::scripted(responses).await;
    (relay.base.clone(), relay.count.clone())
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

    /// The id of the nth recorded `approval_request`, once it lands.
    async fn await_approval_id(&self, nth: usize) -> Option<String> {
        self.wake
            .wait_for(HANG_GUARD, || {
                self.events_of("approval_request")
                    .get(nth)
                    .and_then(|e| e.approval.as_ref())
                    .map(|a| a.id.clone())
            })
            .await
    }
}

impl Sink for Recorder {
    fn emit(&self, e: Event) {
        self.events.lock().expect("recorder lock").push(e);
        self.wake.emitted();
    }

    fn record_memory_recall(&self, _a: MemoryRecallAudit) {}
}

fn write_registry() -> Arc<Registry> {
    let registry = Registry::new();
    registry.add(Arc::new(reasonix_tools::builtin::WriteFileTool::default()));
    Arc::new(registry)
}

fn write_args(path: &std::path::Path) -> String {
    format!(
        r#"{{"path":"{}","content":"approved"}}"#,
        path.to_string_lossy().replace('\\', "/")
    )
}

fn controller(
    base: &str,
    sink: Arc<dyn Sink>,
    approval: Option<ApprovalConfig>,
    workspace: &std::path::Path,
) -> Arc<TurnController> {
    controller_with_registry(base, sink, approval, write_registry(), workspace)
}

fn controller_with_registry(
    base: &str,
    sink: Arc<dyn Sink>,
    approval: Option<ApprovalConfig>,
    registry: Arc<Registry>,
    workspace: &std::path::Path,
) -> Arc<TurnController> {
    controller_with_policy(base, sink, approval, registry, Policy::default(), workspace)
}

fn controller_with_policy(
    base: &str,
    sink: Arc<dyn Sink>,
    approval: Option<ApprovalConfig>,
    registry: Arc<Registry>,
    policy: Policy,
    workspace: &std::path::Path,
) -> Arc<TurnController> {
    let mut cfg = ClientConfig::new("relay", base, "m");
    cfg.api_key = "k".to_owned();
    let provider: std::sync::Arc<dyn reasonix_provider::Provider> =
        std::sync::Arc::new(build_client(&cfg).expect("build client"));
    let workspace_root = workspace.to_string_lossy().into_owned();
    let ctrl = TurnController::new(TurnControllerParts {
        config: AgentConfig {
            model_ref: "relay/m".to_owned(),
            system_prompt: "You are the test kernel.".to_owned(),
            retry_backoff: Some(Duration::ZERO),
            ..AgentConfig::default()
        },
        provider,
        registry,
        sink,
        workspace_root: workspace_root.clone(),
        session_dir: String::new(),
        label: "m".to_owned(),
        approval,
        policy,
        memory: None,
    });
    // A session opened over a workspace binds the workspace-rooted policy:
    // every file call is admitted before it runs (Go `CheckTargetAccess`).
    ctrl.set_target_access(Arc::new(PolicyTargetAccess::for_workspace(&workspace_root)));
    ctrl
}

/// Go `TestApprovalToolWideEndToEnd`: the model calls a writer, the call is
/// gated, a human approves it, and only then does the file appear.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn gated_tool_call_is_asked_answered_then_executed() {
    let dir = tempfile::tempdir().expect("tmp");
    let target = dir.path().join("approved.txt");
    let base = serve_responses(vec![
        chunked_sse(&[
            &tool_call_frame(0, "call_1", "write_file", &write_args(&target)),
            &usage_frame(10, 8, "tool_calls"),
            "[DONE]",
        ]),
        chunked_sse(&[&text_frame("Done."), &usage_frame(20, 5, "stop"), "[DONE]"]),
    ])
    .await;
    let rec = Recorder::shared();
    let ctrl = controller(
        &base,
        rec.clone(),
        Some(ApprovalConfig {
            mode: mode::ASK,
            timeout: PROMPT_DEADLINE,
        }),
        dir.path(),
    );
    assert!(ctrl.interactive_approval());

    let submit_ctrl = ctrl.clone();
    let submission = tokio::spawn(async move { submit_ctrl.submit("write it").await });
    // Wait for the gate's approval_request, then answer with the id it issued.
    // The guard bounds a livelock only: one hung test costs the whole CI job,
    // hiding every later crate's result, while the recorded event decides.
    let Some(id) = rec.await_approval_id(0).await else {
        ctrl.cancel();
        panic!("no approval_request reached the recorder within the guard");
    };
    assert!(!target.exists(), "nothing ran before the human answered");
    assert!(ctrl.approve(
        &id,
        DecisionInput {
            allow: true,
            session: false,
            persist: false
        }
    ));
    let receipt = submission.await.expect("turn task").expect("admitted");
    assert!(receipt.error.is_none(), "the turn completed");
    assert!(target.exists(), "the approved write ran");
    assert_eq!(std::fs::read_to_string(&target).expect("file"), "approved");

    let notices = rec.events_of("notice");
    assert!(
        notices.iter().any(|e| {
            e.decision_receipt
                .as_ref()
                .is_some_and(|r| r.id == id && r.kind == "tool" && r.outcome == "allow_once")
        }),
        "the decision receipt reached SSE: {notices:?}"
    );
    let tool_results = rec.events_of("tool_result");
    assert!(
        tool_results
            .iter()
            .all(|e| { e.tool.as_ref().is_none_or(|t| t.refusal_code.is_empty()) }),
        "no refusal on an approved call"
    );
}

/// The revoke passthrough reaches the broker this controller installed, not a
/// fresh one: a grant a person gave mid-turn is listed, then really gone.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_controller_revoke_takes_the_grant_it_lists() {
    let dir = tempfile::tempdir().expect("tmp");
    let target = dir.path().join("approved.txt");
    let base = serve_responses(vec![
        chunked_sse(&[
            &tool_call_frame(0, "call_1", "write_file", &write_args(&target)),
            &usage_frame(10, 8, "tool_calls"),
            "[DONE]",
        ]),
        chunked_sse(&[&text_frame("Done."), &usage_frame(20, 5, "stop"), "[DONE]"]),
    ])
    .await;
    let rec = Recorder::shared();
    let ctrl = controller(
        &base,
        rec.clone(),
        Some(ApprovalConfig {
            mode: mode::ASK,
            timeout: PROMPT_DEADLINE,
        }),
        dir.path(),
    );
    assert!(
        ctrl.session_grants().is_empty(),
        "a fresh controller grants nothing"
    );
    let submit_ctrl = ctrl.clone();
    let submission = tokio::spawn(async move { submit_ctrl.submit("write it").await });
    let Some(id) = rec.await_approval_id(0).await else {
        ctrl.cancel();
        panic!("no approval_request reached the recorder within the guard");
    };
    assert!(ctrl.approve(
        &id,
        DecisionInput {
            allow: true,
            session: true,
            persist: false
        }
    ));
    let receipt = submission.await.expect("turn task").expect("admitted");
    assert!(receipt.error.is_none(), "the turn completed");
    assert_eq!(
        ctrl.session_grants(),
        vec!["Edit".to_owned()],
        "the answered prompt is listed by the same surface the revoke reads"
    );
    assert_eq!(ctrl.revoke_session_grant("Edit"), 1);
    assert!(ctrl.session_grants().is_empty());
    assert_eq!(
        ctrl.revoke_session_grant("Edit"),
        0,
        "an absent rule is not a revocation"
    );
}

/// Go `TestApprovalTimeoutDeniesWhenUnanswered` at the turn boundary: a
/// walked-away user cannot wedge the loop, and the call carries a typed
/// refusal into the transcript instead of running.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn unanswered_gate_expires_into_a_typed_refusal() {
    let dir = tempfile::tempdir().expect("tmp");
    let target = dir.path().join("blocked.txt");
    let base = serve_responses(vec![
        chunked_sse(&[
            &tool_call_frame(0, "call_1", "write_file", &write_args(&target)),
            &usage_frame(10, 8, "tool_calls"),
            "[DONE]",
        ]),
        chunked_sse(&[
            &text_frame("It was blocked."),
            &usage_frame(20, 5, "stop"),
            "[DONE]",
        ]),
    ])
    .await;
    let rec = Recorder::shared();
    let ctrl = controller(
        &base,
        rec.clone(),
        Some(ApprovalConfig {
            mode: mode::ASK,
            timeout: Duration::from_millis(60),
        }),
        dir.path(),
    );
    let start = std::time::Instant::now();
    let receipt = ctrl.submit("write it").await.expect("admitted");
    assert!(receipt.error.is_none(), "the turn still completes");
    // The expiry is what ended the wait, and the typed refusal below says so;
    // this bound only catches a gate that never expired, so it stays clear of
    // the transport legs the turn also walks.
    assert!(
        start.elapsed() < HANG_GUARD,
        "the gate expired, it did not hang"
    );
    assert!(!target.exists(), "no approval means no write");

    let msgs = ctrl.session().snapshot();
    let tool_msg = msgs
        .iter()
        .find(|m| m.tool_call_id == "call_1")
        .expect("paired tool message");
    let failure = tool_msg.tool_failure.as_ref().expect("tool failure");
    assert!(
        failure.blocked,
        "the call was blocked, not declined by the tool"
    );
    assert_eq!(
        failure.refusal_code,
        reasonix_safety::permission::REFUSAL_UNATTENDED,
        "the refusal carries a typed identity: {failure:?}"
    );

    let reqs = rec.events_of("approval_request");
    assert_eq!(reqs.len(), 1, "the prompt reached the frontend");
    let id = reqs[0].approval.as_ref().unwrap().id.clone();
    let notices = rec.events_of("notice");
    assert!(
        notices.iter().any(|e| {
            e.decision_receipt
                .as_ref()
                .is_some_and(|r| r.id == id && r.kind == "tool" && r.outcome == "deny")
        }),
        "a timed-out prompt is recorded as a host denial: {notices:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cancellation_invalidates_the_prompt_and_its_late_session_answer() {
    let dir = tempfile::tempdir().expect("tmp");
    let target = dir.path().join("cancelled-grant.txt");
    let base = serve_responses(vec![
        chunked_sse(&[
            &tool_call_frame(0, "call_1", "write_file", &write_args(&target)),
            &usage_frame(10, 8, "tool_calls"),
            "[DONE]",
        ]),
        chunked_sse(&[
            &tool_call_frame(0, "call_2", "write_file", &write_args(&target)),
            &usage_frame(10, 8, "tool_calls"),
            "[DONE]",
        ]),
        chunked_sse(&[
            &text_frame("Blocked."),
            &usage_frame(20, 5, "stop"),
            "[DONE]",
        ]),
    ])
    .await;
    let rec = Recorder::shared();
    let ctrl = controller(
        &base,
        rec.clone(),
        Some(ApprovalConfig {
            mode: mode::ASK,
            // The prompt is resolved by the test's own cancel below, so this is
            // the walked-away guard rather than a deadline the test studies.
            timeout: PROMPT_DEADLINE,
        }),
        dir.path(),
    );
    let submit_ctrl = ctrl.clone();
    let first = tokio::spawn(async move { submit_ctrl.submit("write it").await });
    let Some(id) = rec.await_approval_id(0).await else {
        ctrl.cancel();
        panic!("no approval_request reached the recorder within the guard");
    };

    ctrl.cancel();
    assert!(
        !ctrl.approve(
            &id,
            DecisionInput {
                allow: true,
                session: true,
                persist: true
            }
        ),
        "a cancelled prompt no longer owns a decision"
    );
    let receipt = first.await.expect("turn task").expect("admitted");
    assert!(
        receipt.cancelled,
        "the first turn was cancelled: {receipt:?}"
    );
    assert!(!target.exists(), "cancellation prevented the first write");
    assert!(
        rec.events_of("notice").iter().any(|event| {
            event
                .decision_receipt
                .as_ref()
                .is_some_and(|r| r.id == id && r.kind == "tool" && r.outcome == "cancelled")
        }),
        "the cancelled prompt carries its host cause: {:?}",
        rec.events_of("notice")
    );

    let submit_ctrl = ctrl.clone();
    let second = tokio::spawn(async move { submit_ctrl.submit("try again").await });
    let Some(second_id) = rec.await_approval_id(1).await else {
        ctrl.cancel();
        panic!("no second approval_request reached the recorder within the guard");
    };
    assert!(
        !target.exists(),
        "the second call waits for its own live prompt"
    );
    assert!(
        ctrl.approve(
            &second_id,
            DecisionInput {
                allow: false,
                session: false,
                persist: false
            }
        ),
        "the second prompt is live"
    );
    let receipt = second.await.expect("turn task").expect("admitted");
    assert!(
        receipt.error.is_none(),
        "the second turn completed: {receipt:?}"
    );
    assert!(
        !target.exists(),
        "the late answer did not authorize the second call"
    );
    assert_eq!(
        rec.events_of("approval_request").len(),
        2,
        "the second call needed its own live prompt"
    );
}

/// Regression: cancelling a pending approval must arm the turn token before
/// the broker drops the pending reply. If the broker teardown wakes the gate
/// first, the turn can race past the post-batch and loop-top cancellation
/// checks (still reading the token as unset) and leak another model round;
/// that stale round consumes a scripted response the next turn expected,
/// which wedges the controller. The cancelled turn issues exactly one
/// provider request (the one that produced the gated call).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cancel_arms_the_turn_token_before_tearing_down_pending_approval() {
    let dir = tempfile::tempdir().expect("tmp");
    let target = dir.path().join("cancelled-no-leak.txt");
    let (base, requests) = serve_counted_responses(vec![chunked_sse(&[
        &tool_call_frame(0, "call_1", "write_file", &write_args(&target)),
        &usage_frame(10, 8, "tool_calls"),
        "[DONE]",
    ])])
    .await;
    let rec = Recorder::shared();
    let ctrl = controller(
        &base,
        rec.clone(),
        Some(ApprovalConfig {
            mode: mode::ASK,
            timeout: PROMPT_DEADLINE,
        }),
        dir.path(),
    );
    let submit_ctrl = ctrl.clone();
    let first = tokio::spawn(async move { submit_ctrl.submit("write it").await });
    let Some(id) = rec.await_approval_id(0).await else {
        ctrl.cancel();
        panic!("no approval_request reached the recorder within the guard");
    };

    ctrl.cancel();
    let receipt = first.await.expect("turn task").expect("admitted");
    assert!(receipt.cancelled, "the turn was cancelled: {receipt:?}");
    assert!(!target.exists(), "cancellation prevented the write");
    assert_eq!(
        requests.load(Ordering::SeqCst),
        1,
        "the cancelled turn must not leak a continuation model round"
    );
    assert!(
        rec.events_of("notice").iter().any(|event| {
            event
                .decision_receipt
                .as_ref()
                .is_some_and(|r| r.id == id && r.outcome == "cancelled")
        }),
        "the cancelled prompt carries its host cause: {:?}",
        rec.events_of("notice")
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn configured_deny_rules_survive_yolo_and_headless_postures() {
    for approval in [
        None,
        Some(ApprovalConfig {
            mode: mode::YOLO,
            timeout: Duration::from_millis(50),
        }),
    ] {
        let dir = tempfile::tempdir().expect("tmp");
        let target = dir.path().join("denied.txt");
        let base = serve_responses(vec![
            chunked_sse(&[
                &tool_call_frame(0, "call_1", "write_file", &write_args(&target)),
                &usage_frame(10, 8, "tool_calls"),
                "[DONE]",
            ]),
            chunked_sse(&[
                &text_frame("Denied."),
                &usage_frame(20, 5, "stop"),
                "[DONE]",
            ]),
        ])
        .await;
        let rec = Recorder::shared();
        let ctrl = controller_with_policy(
            &base,
            rec.clone(),
            approval,
            write_registry(),
            Policy::new("allow", &[], &[], &["write_file"]),
            dir.path(),
        );

        let receipt = ctrl.submit("write it").await.expect("admitted");
        assert!(receipt.error.is_none(), "the turn completed: {receipt:?}");
        assert!(!target.exists(), "configured deny prevented the write");
        let result = rec
            .events_of("tool_result")
            .into_iter()
            .find_map(|event| event.tool)
            .expect("tool result");
        assert_eq!(
            result.refusal_code,
            reasonix_safety::permission::REFUSAL_DENY_RULE,
            "the refusal names the configured rule: {result:?}"
        );
        assert!(rec.events_of("approval_request").is_empty());
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn headless_memory_writes_are_refused_without_blocking_ordinary_writers() {
    let dir = tempfile::tempdir().expect("tmp");
    let workspace = dir.path().join("workspace");
    std::fs::create_dir_all(&workspace).expect("workspace");
    let target = workspace.join("ordinary.txt");
    let store = Store::store_for(dir.path(), &workspace);
    let registry = Arc::new(assemble_registry_with_env(&WireEnv {
        workspace_root: workspace.to_string_lossy().into_owned(),
        memory_store: Some(Arc::new(FilesystemMemoryStore::new(store.clone()))),
        ..WireEnv::default()
    }));
    let base = serve_responses(vec![
        chunked_sse(&[
            &tool_call_frame(0, "write_1", "write_file", &write_args(&target)),
            &tool_call_frame(
                1,
                "remember_1",
                "remember",
                r#"{"name":"project/headless.md","description":"headless","body":"must not save"}"#,
            ),
            &usage_frame(10, 12, "tool_calls"),
            "[DONE]",
        ]),
        chunked_sse(&[&text_frame("Done."), &usage_frame(20, 5, "stop"), "[DONE]"]),
    ])
    .await;
    let rec = Recorder::shared();
    let ctrl = controller_with_registry(&base, rec.clone(), None, registry, &workspace);
    let receipt = ctrl.submit("write and remember").await.expect("admitted");
    assert!(receipt.error.is_none(), "the turn completed: {receipt:?}");
    assert_eq!(
        std::fs::read_to_string(&target).expect("ordinary write"),
        "approved"
    );
    assert!(
        store
            .list_active()
            .expect("memory listing")
            .facts
            .is_empty(),
        "an unattended model cannot write memory"
    );
    let results = rec.events_of("tool_result");
    let memory = results
        .iter()
        .filter_map(|event| event.tool.as_ref())
        .find(|tool| tool.id == "remember_1")
        .expect("remember result");
    assert_eq!(
        memory.refusal_code,
        reasonix_safety::permission::REFUSAL_UNATTENDED
    );
    assert!(rec.events_of("approval_request").is_empty());
}

/// The relay decides its own connection lifetime, so every answer must declare
/// it: a close the answer never promised parks a dead socket in the client's
/// idle pool, and the next POST of the same turn comes back as
/// `connection_reset` on `SendRequest` instead of as a scripted response.
#[test]
fn every_relay_answer_declares_its_close() {
    for answer in [
        reasonix_testkit::relay::declare_close(chunked_sse(&["data: [DONE]\n\n"])),
        reasonix_testkit::relay::declare_close(reasonix_testkit::relay::exhausted_answer()),
    ] {
        let end = answer
            .windows(4)
            .position(|w| w == b"\r\n\r\n")
            .expect("header terminator");
        let head = String::from_utf8_lossy(&answer[..end]).to_lowercase();
        assert!(
            head.lines().any(|line| line.trim() == "connection: close"),
            "the relay may not close a connection its answer kept: {head}"
        );
    }
}

/// A turn that outdials its script has to fail as the harness, not as the
/// transport: a silent close reads exactly like a provider cutting a stream,
/// so the same race lands as a kernel finding instead of a fixture bug.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_overdial_ends_the_turn_with_the_relay_own_identity() {
    let dir = tempfile::tempdir().expect("tmp");
    let target = dir.path().join("denied.txt");
    let (base, requests) = serve_counted_responses(vec![chunked_sse(&[
        &tool_call_frame(0, "call_1", "write_file", &write_args(&target)),
        &usage_frame(10, 8, "tool_calls"),
        "[DONE]",
    ])])
    .await;
    let rec = Recorder::shared();
    let ctrl = controller_with_policy(
        &base,
        rec.clone(),
        None,
        write_registry(),
        Policy::new("allow", &[], &[], &["write_file"]),
        dir.path(),
    );

    let receipt = ctrl.submit("write it").await.expect("admitted");
    assert!(
        requests.load(Ordering::SeqCst) >= 2,
        "the refused call costs a second round"
    );
    assert!(!target.exists(), "configured deny prevented the write");
    let failure = receipt.error.expect("the exhausted relay ends the turn");
    let TurnError::Provider(error) = failure else {
        panic!("an exhausted relay is a provider failure: {failure:?}");
    };
    // The seam answers an over-dial with 500, and a retryable status is a busy
    // server to `error_code()`, so the identity is read off the envelope.
    let ProviderError::Api { status, body, .. } = &error else {
        panic!("an exhausted relay is a status failure: {error:?}");
    };
    assert_eq!(
        *status, 500,
        "the seam's own status for an exhausted script: {error:?}"
    );
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(body)
            .expect("the over-dial carries a JSON envelope")
            .pointer("/error/code")
            .and_then(serde_json::Value::as_str),
        Some(reasonix_testkit::relay::RELAY_SCRIPT_EXHAUSTED),
        "the over-dial carries the relay identity: {body}"
    );
    assert!(
        !error.is_stream_interrupted(),
        "an exhausted script is never a stream interruption: {error:?}"
    );
}
