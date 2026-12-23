//! SESS-083: the controller owns one memory runtime across every tool path.

use std::sync::Arc;
use std::time::Duration;

use reasonix_agent::approval::{ApprovalConfig, mode};
use reasonix_agent::config::AgentConfig;
use reasonix_agent::sink::{Sink, kind};
use reasonix_contract::eventwire::event::Event;
use reasonix_contract::memory_recall::MemoryRecallAudit;
use reasonix_provider::config::{ClientConfig, build_client};
use reasonix_session::memory::FilesystemMemoryStore;
use reasonix_session::turns::{TurnController, TurnControllerParts};
use reasonix_state::memory::{Memory, Options, Store};
use reasonix_tools::builtin::memory::MemorySaveRequest;
use reasonix_tools::wiring::{WireEnv, assemble_registry_with_env};
use serde_json::json;
use tokio::io::AsyncWriteExt;
use tokio::net::TcpListener;

mod support;
use support::{HANG_GUARD, Wake};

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

fn final_response(text: &str) -> Vec<u8> {
    chunked_sse(&[
        &format!(r#"{{"choices":[{{"delta":{{"content":"{text}"}}}}]}}"#),
        r#"{"choices":[{"delta":{},"finish_reason":"stop"}],"usage":{"prompt_tokens":2,"completion_tokens":1,"total_tokens":3}}"#,
        "[DONE]",
    ])
}

fn tool_call_frame(name: &str, arguments: &str) -> String {
    let escaped = arguments.replace('\\', "\\\\").replace('"', "\\\"");
    format!(
        r#"{{"choices":[{{"delta":{{"tool_calls":[{{"index":0,"id":"memory_1","function":{{"name":"{name}","arguments":"{escaped}"}}}}]}}}}]}}"#
    )
}

/// Canned relay answering each accepted connection with the next scripted
/// response, then closing.
async fn serve(responses: Vec<Vec<u8>>) -> String {
    reasonix_testkit::relay::scripted(responses).await.base
}

/// [serve] that also records each request body, decoded from the framing the
/// transport uploaded with.
async fn serve_recording(responses: Vec<Vec<u8>>) -> (String, Arc<std::sync::Mutex<Vec<String>>>) {
    let relay = reasonix_testkit::relay::scripted(responses).await;
    (relay.base.clone(), relay.texts.clone())
}

async fn hanging_stream() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("address");
    tokio::spawn(async move {
        let Ok((mut socket, _)) = listener.accept().await else {
            return;
        };
        // Framing, not a read count, says the request ended: answering on the
        // first segment leaves the transport's body still in flight.
        reasonix_testkit::relay::drain_request(&mut socket).await;
        let head = reasonix_testkit::relay::declare_close(
            b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\n".to_vec(),
        );
        let _ = socket.write_all(&head).await;
        tokio::time::sleep(Duration::from_secs(3600)).await;
    });
    format!("http://{addr}")
}

#[derive(Default)]
struct Recorder {
    events: std::sync::Mutex<Vec<Event>>,
    wake: Wake,
}

impl Recorder {
    fn shared() -> Arc<Self> {
        Arc::new(Self::default())
    }

    fn results(&self) -> Vec<Event> {
        self.events
            .lock()
            .expect("events")
            .iter()
            .filter(|event| event.kind == kind::TOOL_RESULT)
            .cloned()
            .collect()
    }

    /// The first recorded event of `want`, once it lands. The guard bounds a
    /// livelock only; the recorded event decides the verdict.
    async fn await_kind(&self, want: &str) -> Option<Event> {
        self.wake
            .wait_for(HANG_GUARD, || {
                self.events
                    .lock()
                    .expect("events")
                    .iter()
                    .find(|event| event.kind == want)
                    .cloned()
            })
            .await
    }
}

impl Sink for Recorder {
    fn emit(&self, event: Event) {
        self.events.lock().expect("events").push(event);
        self.wake.emitted();
    }

    fn record_memory_recall(&self, _a: MemoryRecallAudit) {}
}

async fn controller(
    base: &str,
    sink: Arc<dyn Sink>,
    adapter: Arc<FilesystemMemoryStore>,
    approval: Option<ApprovalConfig>,
) -> Arc<TurnController> {
    let config = ClientConfig::new("relay", base, "m");
    let provider: std::sync::Arc<dyn reasonix_provider::Provider> =
        std::sync::Arc::new(build_client(&config).expect("client"));
    let registry = Arc::new(assemble_registry_with_env(&WireEnv {
        workspace_root: adapter.state_store().dir.to_string_lossy().into_owned(),
        memory_store: Some(adapter.clone()),
        ..WireEnv::default()
    }));
    TurnController::new(TurnControllerParts {
        config: AgentConfig {
            model_ref: "relay/m".to_owned(),
            system_prompt: "You are the test kernel.".to_owned(),
            ..AgentConfig::default()
        },
        provider,
        registry,
        sink,
        workspace_root: String::new(),
        session_dir: String::new(),
        label: "m".to_owned(),
        approval,
        policy: Default::default(),
        memory: Some(adapter),
    })
}

fn adapter(root: &std::path::Path) -> (Arc<FilesystemMemoryStore>, Store) {
    let workspace = root.join("workspace");
    std::fs::create_dir_all(&workspace).expect("workspace");
    let store = Store::store_for(root, &workspace);
    (Arc::new(FilesystemMemoryStore::new(store.clone())), store)
}

fn suggestion() -> MemorySaveRequest {
    MemorySaveRequest {
        description: "A held suggestion".to_owned(),
        body: "Remember this.".to_owned(),
        ..MemorySaveRequest::default()
    }
}

#[tokio::test]
async fn controller_composes_loaded_memory_into_the_prefix_and_provider_turn() {
    let dir = tempfile::tempdir().expect("tmp");
    let workspace = dir.path().join("workspace");
    std::fs::create_dir_all(&workspace).expect("workspace");
    let store = Store::store_for(dir.path(), &workspace);
    store
        .save(Memory {
            name: "quartz-cache".into(),
            description: "quartz cache description".into(),
            body: "quartz cache body".into(),
            ..Memory::default()
        })
        .expect("save");
    let adapter = Arc::new(FilesystemMemoryStore::loaded(Options {
        cwd: workspace,
        user_dir: dir.path().to_path_buf(),
        recall_limit: 4,
        recall_max_chars: 2400,
        ..Options::default()
    }));
    let (base, requests) = serve_recording(vec![final_response("done")]).await;
    let ctrl = controller(&base, Recorder::shared(), adapter, None).await;

    let transcript = ctrl.session().snapshot_with_version().0;
    assert!(transcript[0].content.contains("# Memory"));
    let receipt = ctrl
        .submit("Explain the quartz cache")
        .await
        .expect("admitted");
    assert!(receipt.error.is_none(), "{receipt:?}");
    let requests = requests.lock().expect("requests");
    let body = requests[0].as_str();
    let request: serde_json::Value =
        serde_json::from_str(body).unwrap_or_else(|error| panic!("request JSON {error}: {body}"));
    let messages = request["messages"].as_array().expect("messages");
    assert!(
        messages[0]["content"]
            .as_str()
            .expect("system")
            .contains("# Memory")
    );
    assert!(
        messages[1]["content"]
            .as_str()
            .expect("user")
            .contains("quartz cache body")
    );
}

#[tokio::test]
async fn completed_turn_clears_one_shot_auto_memory_claims() {
    let dir = tempfile::tempdir().expect("tmp");
    let (adapter, _) = adapter(dir.path());
    let base = serve(vec![final_response("done")]).await;
    let ctrl = controller(&base, Recorder::shared(), adapter.clone(), None).await;
    assert!(Arc::ptr_eq(
        ctrl.memory().expect("memory runtime"),
        &adapter
    ));

    let args = json!({"name":"project/once.md"});
    adapter.authorize_auto_memory_write(&args);
    assert!(adapter.claim_auto_memory_write(&args));
    adapter.authorize_auto_memory_write(&args);
    let receipt = ctrl.submit("hello").await.expect("admitted");
    assert!(receipt.error.is_none(), "{receipt:?}");
    assert!(!adapter.claim_auto_memory_write(&args));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cancellation_clears_one_shot_auto_memory_claims() {
    let dir = tempfile::tempdir().expect("tmp");
    let (adapter, _) = adapter(dir.path());
    let base = hanging_stream().await;
    let rec = Recorder::shared();
    let ctrl = controller(&base, rec.clone(), adapter.clone(), None).await;
    let running = ctrl.clone();
    let turn = tokio::spawn(async move { running.submit("hello").await });
    if rec.await_kind(kind::TURN_STARTED).await.is_none() {
        ctrl.cancel();
        panic!("the turn never announced itself within the guard");
    }

    let args = json!({"name":"project/cancelled.md"});
    adapter.authorize_auto_memory_write(&args);
    ctrl.cancel();
    let receipt = turn.await.expect("join").expect("admitted");
    assert!(receipt.cancelled, "{receipt:?}");
    assert!(!adapter.claim_auto_memory_write(&args));
}

#[tokio::test]
async fn interactive_memory_gate_uses_the_controller_runtime_without_a_prompt() {
    let dir = tempfile::tempdir().expect("tmp");
    let (adapter, store) = adapter(dir.path());
    let base = serve(vec![
        chunked_sse(&[
            &tool_call_frame(
                "remember",
                r#"{"name":"project/gated.md","description":"gated","body":"saved"}"#,
            ),
            r#"{"choices":[{"delta":{},"finish_reason":"tool_calls"}],"usage":{"prompt_tokens":3,"completion_tokens":4,"total_tokens":7}}"#,
            "[DONE]",
        ]),
        final_response("done"),
    ])
    .await;
    let sink = Recorder::shared();
    let ctrl = controller(
        &base,
        sink.clone(),
        adapter,
        Some(ApprovalConfig {
            mode: mode::ASK,
            timeout: Duration::from_millis(10),
        }),
    )
    .await;
    let receipt = ctrl.submit("hello").await.expect("admitted");
    assert!(receipt.error.is_none(), "{receipt:?}");
    assert!(
        store
            .read("project/gated.md")
            .expect("memory read")
            .is_none()
    );
    assert!(ctrl.pending_prompts().is_empty());
    assert!(sink.results().iter().any(|event| {
        event
            .tool
            .as_ref()
            .is_some_and(|tool| tool.output.starts_with("Held as suggestion s1:"))
    }));
}

#[test]
fn yolo_composition_disables_ask_before_remember() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    runtime.block_on(async {
        let dir = tempfile::tempdir().expect("tmp");
        let (adapter, _) = adapter(dir.path());
        let base = serve(vec![final_response("done")]).await;
        let _ctrl = controller(
            &base,
            Recorder::shared(),
            adapter.clone(),
            Some(ApprovalConfig {
                mode: mode::YOLO,
                timeout: Duration::from_millis(10),
            }),
        )
        .await;
        assert!(adapter.suggest_memory(suggestion()).is_none());
    });
}
