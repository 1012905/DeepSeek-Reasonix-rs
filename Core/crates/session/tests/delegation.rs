//! TOOL-039 at its final boundary: a hub-opened runtime whose model calls
//! `spawn_agents` really runs a child, archives its record, and hands back an
//! answer the parent can re-read (Go `internal/runtime/delegation` driven
//! through `control`).
//!
//! Every assertion reads what the provider request and the disk actually carry,
//! over the relay-scripted turn the hub runs — not the seam's internals.

use std::sync::{Arc, Mutex};

use reasonix_agent::sink::Sink;
use reasonix_contract::eventwire::event::Event;
use reasonix_contract::memory_recall::MemoryRecallAudit;
use reasonix_contract::provider::Role;
use reasonix_session::controller::{BroadcasterHandle, Controller};
use reasonix_session::hub::{
    Hub, HubOptions, HubPaths, RuntimeKit, RuntimeKitFactory, RuntimeSpec,
};
use reasonix_session::model::{OpenRuntimeRequest, RuntimeId};
use reasonix_session::turns::TurnReceipt;
use reasonix_state::sessionstore::session::load_session;
use reasonix_state::sessionstore::subagent_records::{SubagentMeta, SubagentStatus, subagents_dir};
use reasonix_tools::abi::CallContext;
use reasonix_tools::builtin::delegate::ParentSessionBinding;
use serde_json::{Value, json};

/// HTTP/1.1 chunked SSE response around the given data frames.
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

fn text_frame(t: &str) -> String {
    let escaped = t.replace('\\', "\\\\").replace('"', "\\\"");
    format!(r#"{{"choices":[{{"delta":{{"content":"{escaped}"}}}}]}}"#)
}

fn tool_call_frame(index: usize, id: &str, name: &str, arguments: &str) -> String {
    let escaped = arguments.replace('\\', "\\\\").replace('"', "\\\"");
    format!(
        r#"{{"choices":[{{"delta":{{"tool_calls":[{{"index":{index},"id":"{id}","function":{{"name":"{name}","arguments":"{escaped}"}}}}]}}}}]}}"#
    )
}

fn usage_frame(prompt: i64, completion: i64, finish: &str) -> String {
    format!(
        r#"{{"choices":[{{"delta":{{}},"finish_reason":"{finish}"}}],"usage":{{"prompt_tokens":{prompt},"completion_tokens":{completion},"total_tokens":{}}}}}"#,
        prompt + completion
    )
}

/// A provider refusal the transport cannot recover from: an invalid key is a
/// config problem, so the retry ladder never eats the next scripted answer.
fn unauthorized() -> Vec<u8> {
    let body = r#"{"error":{"message":"bad key","type":"authentication_error"}}"#;
    format!(
        "HTTP/1.1 401 Unauthorized\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    )
    .into_bytes()
}

async fn serve_responses(responses: Vec<Vec<u8>>) -> String {
    reasonix_testkit::relay::scripted(responses).await.base
}

#[derive(Default)]
struct Recorder(Mutex<Vec<Event>>);

impl Sink for Recorder {
    fn emit(&self, e: Event) {
        self.0.lock().expect("recorder lock").push(e);
    }

    fn record_memory_recall(&self, _a: MemoryRecallAudit) {}
}

struct TestBroadcaster;

impl BroadcasterHandle for TestBroadcaster {
    fn subscribe(
        &self,
        _mode: reasonix_session::fanout::SubscriptionMode,
    ) -> reasonix_session::fanout::Subscription {
        let (_tx, rx) = tokio::sync::mpsc::channel(1);
        reasonix_session::fanout::Subscription::new(Box::new(rx), Box::new(|| {}))
    }
    fn watermark(&self) -> i64 {
        0
    }
    fn replay(&self, _after: i64) -> (Vec<bytes::Bytes>, bool) {
        (Vec::new(), true)
    }
}

struct PaneKit(Arc<Recorder>);

impl RuntimeKitFactory for PaneKit {
    fn kit(&self) -> RuntimeKit {
        RuntimeKit {
            broadcaster: Arc::new(TestBroadcaster),
            sink: self.0.clone(),
            approval: None,
        }
    }
}

/// A spawned turn's outcome, the pieces every test here re-reads.
struct Spawned {
    hub: Hub,
    id: String,
    receipt: TurnReceipt,
    parent: String,
    dir: std::path::PathBuf,
    /// The `spawn_agents` result body the parent's transcript carries.
    body: Value,
}

/// Opens a hub runtime and lets its model delegate one task, whose child reads
/// `note.txt` and answers. The relay answers in request order: the parent's
/// call, the child's call, the child's answer, the parent's close.
async fn spawn_one_child(state_root: &std::path::Path, workspace: &std::path::Path) -> Spawned {
    let note = workspace.join("note.txt");
    std::fs::write(&note, "seven").expect("note");
    let note_path = note.to_string_lossy().replace('\\', "/");
    let spawn_args = json!({
        "tasks": [{
            "title": "read the note",
            "task": "Read note.txt and state the number it holds."
        }]
    })
    .to_string();
    let read_args = json!({ "path": note_path }).to_string();
    let base = serve_responses(vec![
        chunked_sse(&[
            &tool_call_frame(0, "p_call", "spawn_agents", &spawn_args),
            &usage_frame(20, 15, "tool_calls"),
            "[DONE]",
        ]),
        chunked_sse(&[
            &tool_call_frame(0, "c_call", "read_file", &read_args),
            &usage_frame(30, 8, "tool_calls"),
            "[DONE]",
        ]),
        chunked_sse(&[
            &text_frame("The note holds the number seven."),
            &usage_frame(60, 8, "stop"),
            "[DONE]",
        ]),
        chunked_sse(&[
            &text_frame("delegated."),
            &usage_frame(90, 4, "stop"),
            "[DONE]",
        ]),
    ])
    .await;
    let hub = Hub::with_options(
        HubPaths {
            state_root: state_root.to_path_buf(),
        },
        HubOptions {
            spec: RuntimeSpec {
                endpoint: base,
                api_key: "k".to_owned(),
                model: "m".to_owned(),
                system_prompt: "You are the hub kernel.".to_owned(),
                workspace_root: workspace.to_string_lossy().into_owned(),
                ..RuntimeSpec::default()
            },
            kit: Arc::new(PaneKit(Arc::new(Recorder::default()))),
            extension_surfaces: None,
            legacy_migration: None,
            legacy_listings: None,
        },
    );
    let opened = hub
        .open_runtime(OpenRuntimeRequest {
            root: workspace.to_string_lossy().into_owned(),
            ..OpenRuntimeRequest::default()
        })
        .expect("runtime opened");
    let ctrl = hub
        .turn_controller(RuntimeId("r1".into()))
        .expect("controller");
    let receipt = ctrl.submit("delegate this").await.expect("turn admitted");
    let path = ctrl.session_path();
    let parent = std::path::Path::new(&path)
        .file_stem()
        .and_then(|stem| stem.to_str())
        .expect("pinned transcript names the parent")
        .to_owned();
    let dir = subagents_dir(std::path::Path::new(&ctrl.session_dir()));
    let body = ctrl
        .session()
        .snapshot()
        .iter()
        .find(|message| message.content.contains("\"agents\""))
        .map(|message| {
            serde_json::from_str::<Value>(&message.content).expect("the spawn card returns JSON")
        })
        .expect("the parent transcript carries the spawn result");
    Spawned {
        hub,
        id: opened.id,
        receipt,
        parent,
        dir,
        body,
    }
}

fn meta(dir: &std::path::Path, reference: &str) -> SubagentMeta {
    let raw = std::fs::read(dir.join(format!("{reference}.meta.json"))).expect("record sidecar");
    let text = reasonix_core::fileencoding::decode_to_utf8(&raw);
    serde_json::from_str::<SubagentMeta>(&String::from_utf8_lossy(&text)).expect("decodable meta")
}

/// The whole point of the seam: the child runs on a real registry, its answer
/// comes back, and the record the parent was promised exists on disk.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_spawn_through_the_hub_runs_a_child_and_archives_its_record() {
    let tmp = tempfile::tempdir().expect("tmp");
    let workspace = tmp.path().join("proj");
    std::fs::create_dir_all(&workspace).unwrap();
    let run = spawn_one_child(tmp.path(), &workspace).await;
    assert!(run.receipt.error.is_none(), "{:?}", run.receipt.error);

    let agent = run.body["agents"][0].clone();
    let reference = agent["ref"].as_str().expect("an archived ref").to_owned();
    assert!(reference.starts_with("sa_"), "{reference}");
    assert_eq!(agent["title"], "read the note");
    assert_eq!(agent["chars"], 32);
    assert_eq!(agent["head"], "The note holds the number seven.");
    assert_eq!(
        agent["read"].as_array().expect("read list")[0],
        workspace
            .join("note.txt")
            .to_string_lossy()
            .replace('\\', "/")
    );
    assert!(agent.get("error").is_none(), "the child answered: {agent}");

    let record = meta(&run.dir, &reference);
    assert_eq!(record.status, SubagentStatus::Completed);
    assert_eq!(record.parent_session, run.parent);
    assert_eq!(record.kind, "task");
    assert_eq!(record.name, "read the note");
    assert_eq!(record.model, "m");
    assert_eq!(record.workspace_root, workspace.to_string_lossy());
    assert_eq!(record.r#ref, reference);
    assert!(
        record
            .tool_scope
            .iter()
            .all(|name| ["read_file", "write_file", "bash"].contains(&name.as_str())),
        "the child holds the base set only: {:?}",
        record.tool_scope
    );
    assert!(
        !record.tool_scope.iter().any(|name| name == "spawn_agents"),
        "a child cannot start a child: {:?}",
        record.tool_scope
    );

    // The archived transcript is the child's own conversation: its task first,
    // the tool it drove, and the answer — never the parent's turn.
    let child = load_session(&run.dir.join(format!("{reference}.jsonl")).to_string_lossy())
        .expect("child transcript loads");
    let rows = child.snapshot();
    assert_eq!(
        rows.first().map(|row| row.content.as_str()),
        Some("You are the hub kernel."),
        "the child composes from the hub's declared prompt"
    );
    assert!(
        rows.iter()
            .find(|row| row.role == Role::USER)
            .expect("the child has a task")
            .content
            .starts_with("Read note.txt and state the number it holds."),
        "the child's turn opens with its own task: {rows:?}"
    );
    assert!(
        rows.iter().any(|row| row
            .tool_calls
            .iter()
            .any(|call| call.name == "read_file" && call.arguments.contains("note.txt"))),
        "the child drove its own read: {rows:?}"
    );
    assert_eq!(
        rows.last().expect("a final answer").content,
        "The note holds the number seven."
    );
    assert!(
        !rows.iter().any(|row| row.content == "delegate this"),
        "the child sees its task, not the parent's turn"
    );
    run.hub.close_runtime(&run.id).expect("runtime closed");
}

/// `read_subagent_result` returns the archived answer to the session that owns
/// it, and refuses another lineage's with its own identity.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_archived_answer_reads_back_and_another_parents_is_refused() {
    let tmp = tempfile::tempdir().expect("tmp");
    let workspace = tmp.path().join("proj");
    std::fs::create_dir_all(&workspace).unwrap();
    let run = spawn_one_child(tmp.path(), &workspace).await;
    let reference = run.body["agents"][0]["ref"]
        .as_str()
        .expect("an archived ref")
        .to_owned();
    let ctrl = run
        .hub
        .turn_controller(RuntimeId("r1".into()))
        .expect("controller");
    let tool = ctrl
        .registry()
        .get("read_subagent_result")
        .expect("the result card is registered");

    let owned = CallContext::new().with_value(Arc::new(ParentSessionBinding {
        session: run.parent.clone(),
    }));
    let page = tool
        .execute(&owned, &json!({ "ref": reference }))
        .expect("the owner reads its child");
    assert!(
        page.starts_with(&format!("Subagent result {reference} (status=completed")),
        "{page}"
    );
    assert!(page.contains("The note holds the number seven."));

    let paged = tool
        .execute(&owned, &json!({ "ref": reference, "limit_bytes": 10 }))
        .expect("the owner pages its child");
    assert!(paged.contains("bytes 0-10 of 32"), "{paged}");
    assert!(paged.contains("offset_bytes=10"));

    let stranger = CallContext::new().with_value(Arc::new(ParentSessionBinding {
        session: "another-conversation".to_owned(),
    }));
    let refusal = tool
        .execute(&stranger, &json!({ "ref": reference }))
        .expect_err("a record outside the lineage is not readable");
    assert!(
        refusal.to_string().contains("subagent.not_owned"),
        "{refusal}"
    );

    let missing = tool
        .execute(
            &owned,
            &json!({ "ref": "sa_20260101_000000_000000000_000000000000" }),
        )
        .expect_err("no such record");
    assert!(
        missing.to_string().contains("subagent.not_found"),
        "{missing}"
    );
    run.hub.close_runtime(&run.id).expect("runtime closed");
}

/// A child whose provider fails leaves a settled `failed` record naming the
/// turn cause, and the parent is told both the refusal identity and the ref.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_child_that_cannot_finish_leaves_a_failed_record() {
    let tmp = tempfile::tempdir().expect("tmp");
    let workspace = tmp.path().join("proj");
    std::fs::create_dir_all(&workspace).unwrap();
    let spawn_args = json!({
        "tasks": [{"title": "doomed", "task": "answer something"}]
    })
    .to_string();
    let base = serve_responses(vec![
        chunked_sse(&[
            &tool_call_frame(0, "p_call", "spawn_agents", &spawn_args),
            &usage_frame(20, 15, "tool_calls"),
            "[DONE]",
        ]),
        unauthorized(),
        chunked_sse(&[&text_frame("noted."), &usage_frame(70, 4, "stop"), "[DONE]"]),
    ])
    .await;
    let hub = Hub::with_options(
        HubPaths {
            state_root: tmp.path().to_path_buf(),
        },
        HubOptions {
            spec: RuntimeSpec {
                endpoint: base,
                api_key: "k".to_owned(),
                model: "m".to_owned(),
                system_prompt: "You are the hub kernel.".to_owned(),
                workspace_root: workspace.to_string_lossy().into_owned(),
                ..RuntimeSpec::default()
            },
            kit: Arc::new(PaneKit(Arc::new(Recorder::default()))),
            extension_surfaces: None,
            legacy_migration: None,
            legacy_listings: None,
        },
    );
    let opened = hub
        .open_runtime(OpenRuntimeRequest {
            root: workspace.to_string_lossy().into_owned(),
            ..OpenRuntimeRequest::default()
        })
        .expect("runtime opened");
    let ctrl = hub
        .turn_controller(RuntimeId("r1".into()))
        .expect("controller");
    let receipt = ctrl.submit("delegate this").await.expect("turn admitted");
    assert!(receipt.error.is_none(), "{:?}", receipt.error);

    let agent = {
        let snapshot = ctrl.session().snapshot();
        let row = snapshot
            .iter()
            .find(|message| message.content.contains("\"agents\""))
            .expect("the spawn card ran");
        serde_json::from_str::<Value>(&row.content).expect("the card returns JSON")["agents"][0]
            .clone()
    };
    let error = agent["error"]
        .as_str()
        .unwrap_or_else(|| panic!("the child was expected to fail: {agent}"));
    assert!(error.contains("delegation.child_failed"), "{error}");
    assert!(error.contains("turn.provider"), "{error}");
    let reference = agent["ref"]
        .as_str()
        .expect("a failed child is archived")
        .to_owned();

    let record = meta(
        &subagents_dir(std::path::Path::new(&ctrl.session_dir())),
        &reference,
    );
    assert_eq!(record.status, SubagentStatus::Failed);
    // Go `saveTerminal(run, SubagentFailed, "")`: the cause is the parent's
    // error, not a second copy carried in the record.
    assert!(record.terminal_reason.is_empty(), "{record:?}");
    hub.close_runtime(&opened.id).expect("runtime closed");
}

/// The read card refuses a session that was never persisted: an invented
/// record key cannot be honoured, and the refusal is the code, not prose.
#[tokio::test]
async fn reading_without_a_persisted_parent_refuses() {
    let tmp = tempfile::tempdir().expect("tmp");
    let workspace = tmp.path().join("proj");
    std::fs::create_dir_all(&workspace).unwrap();
    let base = serve_responses(Vec::new()).await;
    let hub = Hub::with_options(
        HubPaths {
            state_root: tmp.path().to_path_buf(),
        },
        HubOptions {
            spec: RuntimeSpec {
                endpoint: base,
                api_key: "k".to_owned(),
                model: "m".to_owned(),
                system_prompt: "s".to_owned(),
                workspace_root: workspace.to_string_lossy().into_owned(),
                ..RuntimeSpec::default()
            },
            kit: Arc::new(PaneKit(Arc::new(Recorder::default()))),
            extension_surfaces: None,
            legacy_migration: None,
            legacy_listings: None,
        },
    );
    let opened = hub
        .open_runtime(OpenRuntimeRequest {
            root: workspace.to_string_lossy().into_owned(),
            ..OpenRuntimeRequest::default()
        })
        .expect("runtime opened");
    let ctrl = hub
        .turn_controller(RuntimeId("r1".into()))
        .expect("controller");
    let tool = ctrl
        .registry()
        .get("read_subagent_result")
        .expect("the result card is registered");

    let unbound = tool
        .execute(&CallContext::new(), &json!({ "ref": "sa_x" }))
        .expect_err("no persisted parent");
    assert!(
        unbound
            .to_string()
            .contains("delegation.parent_session_unbound"),
        "{unbound}"
    );

    let malformed = tool
        .execute(
            &CallContext::new().with_value(Arc::new(ParentSessionBinding {
                session: "p".to_owned(),
            })),
            &json!({ "ref": "not-a-record-key" }),
        )
        .expect_err("grammar is checked before the disk is read");
    assert!(
        malformed.to_string().contains("subagent.invalid_ref"),
        "{malformed}"
    );
    hub.close_runtime(&opened.id).expect("runtime closed");
}
