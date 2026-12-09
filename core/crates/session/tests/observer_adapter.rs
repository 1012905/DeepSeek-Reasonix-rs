//! The controller-side real observer adapter (Go `agent.go:530`
//! `SetMutationObserver`, `observeBeforeMutation`/`observeAfterMutation`):
//! the controller builds a [`MutationObserver`] over the shared checkpoint
//! store, adapts it onto the agent seam, and opens a checkpoint turn before
//! the agent loop runs. A real writer turn captures the preimage and
//! after-image; a read-only turn captures nothing; after-mutation sequence
//! numbers stay monotonic within a turn.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

use reasonix_agent::config::AgentConfig;
use reasonix_agent::sink::Sink;
use reasonix_contract::eventwire::event::Event;
use reasonix_contract::memory_recall::MemoryRecallAudit;
use reasonix_provider::config::{ClientConfig, build_client};
use reasonix_session::target_access::PolicyTargetAccess;
use reasonix_session::turns::{TurnController, TurnControllerParts};
use reasonix_tools::Registry;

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

async fn serve_responses(responses: Vec<Vec<u8>>) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        for response in responses {
            let Ok((mut sock, _)) = listener.accept().await else {
                break;
            };
            let mut buf = vec![0u8; 65536];
            let _ = sock.read(&mut buf).await;
            sock.write_all(&response).await.ok();
            sock.shutdown().await.ok();
        }
    });
    format!("http://{addr}")
}

#[derive(Default)]
struct Recorder {
    events: Mutex<Vec<Event>>,
}

impl Recorder {
    fn shared() -> Arc<Self> {
        Arc::new(Self::default())
    }
}

impl Sink for Recorder {
    fn emit(&self, e: Event) {
        self.events.lock().expect("recorder lock").push(e);
    }

    fn record_memory_recall(&self, _a: MemoryRecallAudit) {}
}

fn write_registry() -> Arc<Registry> {
    let registry = Registry::new();
    registry.add(Arc::new(reasonix_tools::builtin::WriteFileTool::default()));
    Arc::new(registry)
}

fn write_args(path: &std::path::Path, content: &str) -> String {
    format!(
        r#"{{"path":"{}","content":"{content}"}}"#,
        path.to_string_lossy().replace('\\', "/")
    )
}

fn controller(base: &str, workspace: &str, session_dir: &str) -> Arc<TurnController> {
    let mut cfg = ClientConfig::new("relay", base, "m");
    cfg.api_key = "k".to_owned();
    let provider: std::sync::Arc<dyn reasonix_provider::Provider> =
        std::sync::Arc::new(build_client(&cfg).expect("build client"));
    let ctrl = TurnController::new(TurnControllerParts {
        config: AgentConfig {
            model_ref: "relay/m".to_owned(),
            system_prompt: "You are the test kernel.".to_owned(),
            retry_backoff: Some(Duration::ZERO),
            ..AgentConfig::default()
        },
        provider,
        registry: write_registry(),
        sink: Recorder::shared(),
        workspace_root: workspace.to_owned(),
        session_dir: session_dir.to_owned(),
        label: "m".to_owned(),
        approval: None,
        policy: reasonix_safety::permission::Policy::default(),
        memory: None,
    });
    // The controller admits file calls against the workspace it opened.
    ctrl.set_target_access(Arc::new(PolicyTargetAccess::for_workspace(workspace)));
    ctrl
}

/// A real writer turn runs through the agent loop, the adapter forwards the
/// before/after calls onto the shared checkpoint store, and the captured
/// revision carries both the preimage (file did not exist) and the after-image
/// (file now exists with the written content).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn real_write_turn_captures_before_and_after_on_the_shared_store() {
    let dir = tempfile::tempdir().expect("tmp");
    let workspace = dir.path().join("workspace");
    std::fs::create_dir_all(&workspace).expect("workspace");
    let session_dir = dir.path().join("session");
    std::fs::create_dir_all(&session_dir).expect("session dir");
    let target = workspace.join("approved.txt");

    let base = serve_responses(vec![
        chunked_sse(&[
            &tool_call_frame(0, "call_1", "write_file", &write_args(&target, "approved")),
            &usage_frame(10, 8, "tool_calls"),
            "[DONE]",
        ]),
        chunked_sse(&[&text_frame("Done."), &usage_frame(20, 5, "stop"), "[DONE]"]),
    ])
    .await;
    let ctrl = controller(
        &base,
        &workspace.to_string_lossy(),
        &session_dir.to_string_lossy(),
    );

    let store = ctrl.checkpoint_store().expect("shared checkpoint store");
    let observer = ctrl.observer().expect("installed mutation observer");
    assert_eq!(observer.current_seq(), 0, "no after-capture yet");

    let receipt = ctrl.submit("write it").await.expect("admitted");
    assert!(receipt.error.is_none(), "the turn completed: {receipt:?}");
    assert!(target.exists(), "the write ran");
    assert_eq!(std::fs::read_to_string(&target).expect("file"), "approved");

    let revisions = store.revisions();
    assert_eq!(revisions.len(), 1, "the single write produced one revision");
    let revision = revisions
        .iter()
        .find(|r| r.path.contains("approved.txt"))
        .expect("revision for the target");
    assert!(!revision.existed, "the preimage records a fresh file");
    assert_eq!(revision.after_existed, Some(true), "the after-image exists");
    assert!(
        !revision.after_sha256.is_empty(),
        "the after-image hashes the file"
    );
    assert!(
        observer.current_seq() >= 1,
        "the after-mutation bumped the sequence"
    );

    let state = store.file_state(&target).expect("tracked file state");
    assert!(state.owned, "the after-image makes the revision owned");
}

/// Two writes in the same turn increment the after-mutation sequence
/// strictly; a read-only turn (no tracked mutation) leaves the store with no
/// revisions at all.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn seq_is_monotonic_within_a_turn_and_read_only_captures_nothing() {
    let dir = tempfile::tempdir().expect("tmp");
    let workspace = dir.path().join("workspace");
    std::fs::create_dir_all(&workspace).expect("workspace");
    let session_dir = dir.path().join("session");
    std::fs::create_dir_all(&session_dir).expect("session dir");
    let first = workspace.join("one.txt");
    let second = workspace.join("two.txt");

    let base = serve_responses(vec![
        chunked_sse(&[
            &tool_call_frame(0, "call_1", "write_file", &write_args(&first, "one")),
            &tool_call_frame(1, "call_2", "write_file", &write_args(&second, "two")),
            &usage_frame(10, 12, "tool_calls"),
            "[DONE]",
        ]),
        chunked_sse(&[&text_frame("Done."), &usage_frame(20, 5, "stop"), "[DONE]"]),
    ])
    .await;
    let ctrl = controller(
        &base,
        &workspace.to_string_lossy(),
        &session_dir.to_string_lossy(),
    );
    let store = ctrl.checkpoint_store().expect("shared checkpoint store");
    let observer = ctrl.observer().expect("installed mutation observer");

    let receipt = ctrl.submit("write both").await.expect("admitted");
    assert!(receipt.error.is_none(), "the turn completed: {receipt:?}");
    assert!(first.exists() && second.exists());
    assert_eq!(store.revisions().len(), 2, "both writes captured");
    assert_eq!(
        observer.current_seq(),
        2,
        "two after-captures, seq 1 then 2"
    );

    // A read-only follow-up turn (model returns text only) captures nothing
    // new: the store still holds only the prior turn's revisions.
    let readonly_dir = dir.path().join("readonly-session");
    std::fs::create_dir_all(&readonly_dir).expect("readonly session dir");
    let readonly = serve_responses(vec![chunked_sse(&[
        &text_frame("Just chatting."),
        &usage_frame(20, 5, "stop"),
        "[DONE]",
    ])])
    .await;
    let readonly_ctrl = controller(
        &readonly,
        &workspace.to_string_lossy(),
        &readonly_dir.to_string_lossy(),
    );
    let receipt = readonly_ctrl.submit("hello").await.expect("admitted");
    assert!(receipt.error.is_none(), "the read-only turn completed");
    assert_eq!(
        readonly_ctrl
            .checkpoint_store()
            .expect("store")
            .revisions()
            .len(),
        0,
        "a turn with no tracked mutation captures no revision"
    );
}
