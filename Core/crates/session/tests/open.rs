//! The hub open/publish machine at the provider boundary (Go serve
//! `hub.go`'s Open tests, rebuilt over the canned-provider pattern the
//! turn tests use): open builds a runtime whose submit runs end-to-end
//! through the hub, a driven session refuses a second open with the
//! holder, and the frozen read surface plus broadcaster report what was
//! published.

use std::sync::{Arc, Mutex};

use reasonix_agent::sink::{Sink, kind};
use reasonix_contract::eventwire::event::Event;
use reasonix_contract::memory_recall::MemoryRecallAudit;
use reasonix_session::controller::{BroadcasterHandle, Controller};
use reasonix_session::hub::{
    Hub, HubOptions, HubPaths, LeaveUnconfigured, RuntimeKit, RuntimeKitFactory, RuntimeSpec,
};
use reasonix_session::model::{HubRefusal, OpenRuntimeRequest, RuntimeId};
use reasonix_state::memory::{Activation, Memory, Store};
use reasonix_tools::abi::CallContext;
use reasonix_tools::builtin::WriteFileTool;
use serde_json::json;

mod support;
use support::{HANG_GUARD, PROMPT_DEADLINE, Wake};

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

/// Canned relay answering each accepted connection with the next scripted
/// response, then closing.
async fn serve_responses(responses: Vec<Vec<u8>>) -> String {
    reasonix_testkit::relay::scripted(responses).await.base
}

/// Collects every event the opened runtime's turns emit, in emit order.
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

    fn snapshot(&self) -> Vec<Event> {
        self.events.lock().expect("recorder lock").clone()
    }

    /// The id of the nth `approval_request`, once it is recorded.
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

/// A fan-out handle the test can compare by pointer (Go test doubles of
/// `*Broadcaster`).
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

/// The test's pane composition: one broadcaster handle and the recorder
/// sink per open, both kept so the test can prove the hub adopted them.
struct PaneKit {
    sink: Arc<Recorder>,
    kits: Mutex<Vec<RuntimeKit>>,
    approval: Option<reasonix_agent::approval::ApprovalConfig>,
}

impl PaneKit {
    fn shared() -> Arc<Self> {
        Arc::new(Self {
            sink: Recorder::shared(),
            kits: Mutex::new(Vec::new()),
            approval: None,
        })
    }

    /// A pane whose runtime is opened answerable (Go: the publish-time
    /// `EnableInteractiveApproval`, driven by the resolved posture).
    fn answerable(approval: reasonix_agent::approval::ApprovalConfig) -> Arc<Self> {
        Arc::new(Self {
            sink: Recorder::shared(),
            kits: Mutex::new(Vec::new()),
            approval: Some(approval),
        })
    }

    fn first_kit(&self) -> RuntimeKit {
        self.kits
            .lock()
            .expect("kit lock")
            .first()
            .cloned()
            .expect("one kit minted per open")
    }
}

impl RuntimeKitFactory for PaneKit {
    fn kit(&self) -> RuntimeKit {
        let kit = RuntimeKit {
            broadcaster: Arc::new(TestBroadcaster),
            sink: self.sink.clone(),
            approval: self.approval,
        };
        self.kits.lock().expect("kit lock").push(kit.clone());
        kit
    }
}

/// A hub with the open machine installed over the given workspace.
fn hub_opening(state_root: &std::path::Path, spec: RuntimeSpec, kit: Arc<PaneKit>) -> Hub {
    Hub::with_options(
        HubPaths {
            state_root: state_root.to_path_buf(),
        },
        HubOptions {
            spec,
            kit,
            extension_surfaces: None,
            legacy_migration: None,
            legacy_listings: None,
        },
    )
}

fn spec(endpoint: &str, workspace: &std::path::Path) -> RuntimeSpec {
    RuntimeSpec {
        endpoint: endpoint.to_owned(),
        api_key: "k".to_owned(),
        model: "m".to_owned(),
        system_prompt: "You are the hub kernel.".to_owned(),
        workspace_root: workspace.to_string_lossy().into_owned(),
        ..RuntimeSpec::default()
    }
}

#[tokio::test]
async fn open_loads_project_memory_and_its_configured_prefix_budget() {
    let tmp = tempfile::tempdir().expect("tmp");
    let workspace = tmp.path().join("proj");
    std::fs::create_dir_all(&workspace).unwrap();
    let store = Store::store_for(tmp.path(), &workspace);
    store
        .save(Memory {
            name: "pinned-runtime".into(),
            description: "loaded at publish".into(),
            activation: Some(Activation::Pinned),
            body: "the pinned runtime body".into(),
            ..Memory::default()
        })
        .expect("save memory");
    let base = serve_responses(vec![chunked_sse(&[
        &text_frame("done"),
        r#"{"choices":[{"delta":{},"finish_reason":"stop"}],"usage":{"prompt_tokens":2,"completion_tokens":1,"total_tokens":3}}"#,
        "[DONE]",
    ])])
    .await;
    let mut spec = spec(&base, &workspace);
    spec.memory_options.pinned_budget_chars = 1800;
    spec.memory_options.recall_limit = 9;
    spec.memory_options.recall_max_chars = 3600;
    let hub = hub_opening(tmp.path(), spec, PaneKit::shared());
    let summary = hub
        .open_runtime(OpenRuntimeRequest::default())
        .expect("open");
    let ctrl = hub
        .turn_controller(RuntimeId(summary.id))
        .expect("controller");

    let transcript = ctrl.session().snapshot_with_version().0;
    assert!(transcript[0].content.contains("the pinned runtime body"));
    let memory = ctrl.memory().expect("memory runtime");
    assert_eq!(memory.state_store().pinned_budget_chars, 1800);
    assert!(!memory.state_store().dir.as_os_str().is_empty());
}

#[tokio::test]
async fn open_builds_a_runtime_whose_submit_runs_end_to_end_through_the_hub() {
    let tmp = tempfile::tempdir().expect("tmp");
    let workspace = tmp.path().join("proj");
    std::fs::create_dir_all(&workspace).unwrap();
    let pane = PaneKit::shared();
    let base = serve_responses(vec![chunked_sse(&[
        &text_frame("the hub answer"),
        &usage_frame(7, 3, "stop"),
        "[DONE]",
    ])])
    .await;
    let hub = hub_opening(tmp.path(), spec(&base, &workspace), pane.clone());

    let summary = hub
        .open_runtime(OpenRuntimeRequest {
            root: workspace.to_string_lossy().into_owned(),
            ..OpenRuntimeRequest::default()
        })
        .expect("runtime opened");
    assert_eq!(summary.id, "r1");
    assert_eq!(summary.base, "/rt/r1");
    assert_eq!(summary.name, "proj");

    // The frozen read surface names what was published.
    assert_eq!(hub.runtimes(), vec![summary.clone()]);

    // The opened runtime's write side is the hub's TurnController: a
    // submit runs the whole turn and lands on the pane's sink.
    let ctrl = hub
        .turn_controller(RuntimeId("r1".into()))
        .expect("turn controller");
    let receipt = ctrl.submit("hello").await.expect("turn admitted");
    assert!(receipt.error.is_none(), "{:?}", receipt.error);
    let done = pane.sink.events_of(reasonix_session::turns::TURN_DONE);
    assert_eq!(done.len(), 1, "exactly one completion");
    assert!(done[0].err.is_empty());
    let snapshot = pane.sink.snapshot();
    assert!(snapshot.iter().any(|e| e.kind == kind::TEXT));

    // The turn wrote the workspace's own transcript directory under the
    // hub's state root (Go SessionDirFor), opened by the spec's prompt.
    let dir = reasonix_session::paths::session_dir_for(tmp.path(), &summary.root);
    assert_eq!(
        std::path::Path::new(&ctrl.session_path()).parent().unwrap(),
        dir,
        "the transcript lands in the workspace's session dir"
    );
    let bytes = std::fs::read(ctrl.session_path()).expect("transcript");
    let text = String::from_utf8_lossy(&bytes);
    assert!(text.contains("hello"), "{text}");
    assert!(text.contains("the hub answer"), "{text}");
    assert!(text.contains("You are the hub kernel."), "{text}");

    // The broadcaster the kit minted is the one the hub hands out.
    let kit = pane.first_kit();
    let handed = hub
        .broadcaster(RuntimeId("r1".into()))
        .expect("broadcaster published");
    assert!(
        Arc::ptr_eq(&handed, &kit.broadcaster),
        "the hub publishes the kit's broadcaster"
    );
}

#[tokio::test]
async fn the_hub_carries_configured_deny_rules_into_a_yolo_runtime() {
    let tmp = tempfile::tempdir().expect("tmp");
    let workspace = tmp.path().join("proj");
    std::fs::create_dir_all(&workspace).unwrap();
    let target = workspace.join("denied.txt");
    let pane = PaneKit::answerable(reasonix_agent::approval::ApprovalConfig {
        mode: reasonix_agent::approval::mode::YOLO,
        timeout: std::time::Duration::from_millis(50),
    });
    let base = serve_responses(vec![
        chunked_sse(&[
            &tool_call_frame(
                0,
                "call_1",
                "write_file",
                &format!(
                    r#"{{"path":"{}","content":"denied"}}"#,
                    target.to_string_lossy().replace('\\', "/")
                ),
            ),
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
    let mut runtime_spec = spec(&base, &workspace);
    runtime_spec.policy = reasonix_agent::approval::Policy::new("ask", &[], &[], &["write_file"]);
    let hub = hub_opening(tmp.path(), runtime_spec, pane.clone());
    hub.open_runtime(OpenRuntimeRequest {
        root: workspace.to_string_lossy().into_owned(),
        ..OpenRuntimeRequest::default()
    })
    .expect("runtime opened");
    let ctrl = hub
        .turn_controller(RuntimeId("r1".into()))
        .expect("turn controller");

    let receipt = ctrl.submit("write it").await.expect("admitted");
    assert!(receipt.error.is_none(), "{receipt:?}");
    assert!(
        !target.exists(),
        "the configured deny reached the opened runtime"
    );
    let result = pane
        .sink
        .events_of("tool_result")
        .into_iter()
        .find_map(|event| event.tool)
        .expect("tool result");
    assert_eq!(
        result.refusal_code,
        reasonix_safety::permission::REFUSAL_DENY_RULE
    );
    assert!(pane.sink.events_of("approval_request").is_empty());
}

#[tokio::test]
async fn a_driven_session_focuses_the_holder_on_a_second_open() {
    let tmp = tempfile::tempdir().expect("tmp");
    let workspace = tmp.path().join("proj");
    std::fs::create_dir_all(&workspace).unwrap();
    let pane = PaneKit::shared();
    let hub = hub_opening(
        tmp.path(),
        spec("http://127.0.0.1:1", &workspace),
        pane.clone(),
    );
    let session = tmp.path().join("s.jsonl");

    let first = hub
        .open_runtime(OpenRuntimeRequest {
            root: workspace.to_string_lossy().into_owned(),
            session_path: session.to_string_lossy().into_owned(),
            ..OpenRuntimeRequest::default()
        })
        .expect("first open");
    assert_eq!(first.session_path, session.to_string_lossy());

    // One transcript, one writer: the same file cannot bind a second
    // runtime, however it is spelled — the holder answers instead (Go
    // `findSession` focuses it).
    let second = hub
        .open_runtime(OpenRuntimeRequest {
            root: workspace.to_string_lossy().into_owned(),
            session_path: session.to_string_lossy().into_owned(),
            ..OpenRuntimeRequest::default()
        })
        .expect("the holder is focused");
    assert_eq!(
        second, first,
        "the open answers the runtime already driving it"
    );
    assert_eq!(hub.runtimes().len(), 1, "no second entry was created");
    assert_eq!(pane.kits.lock().expect("kit lock").len(), 1, "one kit");

    // A workspace without a pinned session opens another pane, as in Go.
    let other = hub
        .open_runtime(OpenRuntimeRequest {
            root: workspace.to_string_lossy().into_owned(),
            ..OpenRuntimeRequest::default()
        })
        .expect("a second pane on one workspace");
    assert_eq!(other.id, "r2");
    assert_eq!(hub.runtimes().len(), 2);
    assert_eq!(hub.runtimes()[0].id, "r1", "publish order is open order");
}

#[tokio::test]
async fn an_open_naming_an_agent_composition_is_refused_with_its_identity() {
    let tmp = tempfile::tempdir().expect("tmp");
    let workspace = tmp.path().join("proj");
    std::fs::create_dir_all(&workspace).unwrap();
    let pane = PaneKit::shared();
    let hub = hub_opening(
        tmp.path(),
        spec("http://127.0.0.1:1", &workspace),
        pane.clone(),
    );

    // The wire body the desktop port sends decodes: the slot is declared.
    let decoded: OpenRuntimeRequest = serde_json::from_str(
        r#"{"root":"","sessionPath":"","agentComposition":"builtin:minimal"}"#,
    )
    .expect("the open body decodes");
    assert_eq!(decoded.agent_composition, "builtin:minimal");

    // The hub cannot apply a composition to an opened runtime, so it says so
    // with its own identity instead of dropping the request.
    assert_eq!(
        hub.open_runtime(decoded),
        Err(HubRefusal::CompositionUnavailable {
            id: "builtin:minimal".to_owned()
        })
    );
    assert_eq!(hub.runtimes(), Vec::new(), "nothing was published");
}

#[tokio::test]
async fn an_open_with_no_configured_provider_refuses_the_turn_not_the_open() {
    let tmp = tempfile::tempdir().expect("tmp");
    let workspace = tmp.path().join("proj");
    std::fs::create_dir_all(&workspace).unwrap();
    let pane = PaneKit::shared();
    let mut placeholder = spec("", &workspace);
    placeholder.endpoint = String::new();
    placeholder.model = String::new();
    placeholder.provider_posture = reasonix_session::hub::ProviderPosture::Unconfigured;
    let hub = hub_opening(tmp.path(), placeholder, pane.clone());

    let summary = hub
        .open_runtime(OpenRuntimeRequest {
            root: workspace.to_string_lossy().into_owned(),
            ..OpenRuntimeRequest::default()
        })
        .expect("a runtime with no source opens");
    let ctrl = hub
        .turn_controller(RuntimeId(summary.id.clone()))
        .expect("turn controller");
    assert!(!ctrl.provider_configured());

    // The submit boundary carries the typed identity.
    assert!(matches!(
        ctrl.submit("hello").await,
        Err(reasonix_session::turns::SubmitRefusal::NoProviderConfigured)
    ));

    // A host that admits the turn itself still sees the refusal and a closed
    // turn: the typed code rides the notice, and `turn_done` ends the turn.
    assert!(ctrl.try_admit(), "the turn is admitted, then refused");
    let receipt = ctrl.run_admitted("hello").await;
    assert!(receipt.error.is_none());
    let notices = pane.sink.events_of("notice");
    assert_eq!(notices.len(), 1);
    assert_eq!(notices[0].code, "provider.none_configured");
    assert_eq!(
        pane.sink
            .events_of(reasonix_session::turns::TURN_DONE)
            .len(),
        1
    );
    assert!(!ctrl.running(), "the refused turn left the runtime idle");
}

#[tokio::test]
async fn closing_a_runtime_persists_it_and_releases_the_session() {
    let tmp = tempfile::tempdir().expect("tmp");
    let workspace = tmp.path().join("proj");
    std::fs::create_dir_all(&workspace).unwrap();
    let pane = PaneKit::shared();
    let base = serve_responses(vec![chunked_sse(&[
        &text_frame("the answer"),
        &usage_frame(4, 2, "stop"),
        "[DONE]",
    ])])
    .await;
    let hub = hub_opening(tmp.path(), spec(&base, &workspace), pane.clone());
    let session = tmp.path().join("s.jsonl");

    let summary = hub
        .open_runtime(OpenRuntimeRequest {
            root: workspace.to_string_lossy().into_owned(),
            session_path: session.to_string_lossy().into_owned(),
            ..OpenRuntimeRequest::default()
        })
        .expect("open");
    let ctrl = hub
        .turn_controller(RuntimeId(summary.id.clone()))
        .expect("turn controller");
    ctrl.submit("hello").await.expect("turn admitted");
    assert!(hub.find_session(&session.to_string_lossy()).is_some());

    hub.close_runtime(&summary.id).expect("close");
    assert_eq!(hub.runtimes(), Vec::new(), "the runtime is retired");
    assert!(
        hub.find_session(&session.to_string_lossy()).is_none(),
        "the session binding is released"
    );
    assert_eq!(
        hub.close_runtime(&summary.id),
        Err(HubRefusal::RuntimeNotFound {
            id: summary.id.clone()
        })
    );

    // The conversation survived the close: another window opens the same
    // transcript and reads the turn it recorded.
    let reopened = hub
        .open_runtime(OpenRuntimeRequest {
            root: workspace.to_string_lossy().into_owned(),
            session_path: session.to_string_lossy().into_owned(),
            ..OpenRuntimeRequest::default()
        })
        .expect("the released session opens again");
    let resumed = hub
        .turn_controller(RuntimeId(reopened.id))
        .expect("turn controller");
    let transcript = resumed.session().snapshot();
    assert!(
        transcript.iter().any(|m| m.content.contains("hello")),
        "the closed runtime's turn is in the resumed transcript"
    );
}

#[tokio::test]
async fn a_placeholder_runtime_migrates_when_a_source_appears() {
    let tmp = tempfile::tempdir().expect("tmp");
    let workspace = tmp.path().join("proj");
    std::fs::create_dir_all(&workspace).unwrap();
    let pane = PaneKit::shared();
    let mut placeholder = spec("", &workspace);
    placeholder.endpoint = String::new();
    placeholder.model = String::new();
    placeholder.provider_posture = reasonix_session::hub::ProviderPosture::Unconfigured;
    let hub = hub_opening(tmp.path(), placeholder, pane.clone());

    let summary = hub
        .open_runtime(OpenRuntimeRequest {
            root: workspace.to_string_lossy().into_owned(),
            ..OpenRuntimeRequest::default()
        })
        .expect("placeholder open");

    // Nothing resolves yet: the placeholders stay as they are.
    assert!(matches!(
        hub.leave_unconfigured("vendor/m"),
        LeaveUnconfigured::Unresolved { .. }
    ));
    assert!(matches!(
        hub.leave_unconfigured(""),
        LeaveUnconfigured::NothingToMove
    ));

    let base = serve_responses(vec![chunked_sse(&[
        &text_frame("migrated answer"),
        &usage_frame(3, 1, "stop"),
        "[DONE]",
    ])])
    .await;
    hub.set_provider_spec_resolver(Arc::new(FixedSpec(spec(&base, &workspace))));

    let migrated = match hub.leave_unconfigured("vendor/m") {
        LeaveUnconfigured::Moved(migrated) => migrated,
        other => panic!("expected the placeholder to move, got {other:?}"),
    };
    assert_eq!(migrated.len(), 1);
    let (id, outcome) = migrated.into_iter().next().expect("one runtime");
    assert_eq!(id.0, summary.id, "the pane keeps its runtime id");
    let migrated_summary = outcome.expect("migration built the runtime");
    assert_eq!(migrated_summary.id, summary.id);
    assert_eq!(hub.runtimes().len(), 1, "no second runtime was published");

    let ctrl = hub
        .turn_controller(RuntimeId(summary.id.clone()))
        .expect("turn controller");
    assert!(ctrl.provider_configured(), "the placeholder is gone");
    let receipt = ctrl.submit("hello").await.expect("turn admitted");
    assert!(receipt.error.is_none(), "{:?}", receipt.error);
    assert!(
        pane.sink
            .snapshot()
            .iter()
            .any(|e| e.kind == kind::TEXT && e.text.contains("migrated answer"))
    );
}

/// A runtime already on a real provider is never disturbed by a later save
/// (Go `leaveNoProvider`'s `currentModelRef != config.UnconfiguredRef`).
#[tokio::test]
async fn a_configured_runtime_is_left_alone_by_a_later_save() {
    let tmp = tempfile::tempdir().expect("tmp");
    let workspace = tmp.path().join("proj");
    std::fs::create_dir_all(&workspace).unwrap();
    let pane = PaneKit::shared();
    let base = serve_responses(Vec::new()).await;
    let hub = hub_opening(tmp.path(), spec(&base, &workspace), pane.clone());
    hub.open_runtime(OpenRuntimeRequest {
        root: workspace.to_string_lossy().into_owned(),
        ..OpenRuntimeRequest::default()
    })
    .expect("configured open");
    hub.set_provider_spec_resolver(Arc::new(FixedSpec(spec(&base, &workspace))));

    assert!(matches!(
        hub.leave_unconfigured("vendor/m"),
        LeaveUnconfigured::NothingToMove
    ));
    assert_eq!(hub.runtimes().len(), 1);
    assert!(
        hub.turn_controller(RuntimeId("r1".into()))
            .expect("turn controller")
            .provider_configured()
    );
}

/// A placeholder that cannot be rebuilt keeps its placeholder and reports the
/// refusal, so the caller never reads a silent success.
#[tokio::test]
async fn a_placeholder_that_cannot_be_rebuilt_reports_the_refusal() {
    let tmp = tempfile::tempdir().expect("tmp");
    let workspace = tmp.path().join("proj");
    std::fs::create_dir_all(&workspace).unwrap();
    let pane = PaneKit::shared();
    let mut placeholder = spec("", &workspace);
    placeholder.endpoint = String::new();
    placeholder.model = String::new();
    placeholder.provider_posture = reasonix_session::hub::ProviderPosture::Unconfigured;
    let hub = hub_opening(tmp.path(), placeholder, pane.clone());
    let summary = hub
        .open_runtime(OpenRuntimeRequest {
            root: workspace.to_string_lossy().into_owned(),
            ..OpenRuntimeRequest::default()
        })
        .expect("placeholder open");

    let mut unusable = spec("", &workspace);
    unusable.endpoint = "  ".to_owned();
    hub.set_provider_spec_resolver(Arc::new(FixedSpec(unusable)));

    let migrated = match hub.leave_unconfigured("vendor/m") {
        LeaveUnconfigured::Moved(migrated) => migrated,
        other => panic!("expected a rebuild attempt, got {other:?}"),
    };
    assert_eq!(migrated.len(), 1);
    assert_eq!(
        migrated[0].1,
        Err(HubRefusal::MissingField { field: "endpoint" })
    );
    assert_eq!(migrated[0].0.0, summary.id);
    assert!(
        !hub.turn_controller(RuntimeId(summary.id.clone()))
            .expect("turn controller")
            .provider_configured(),
        "the placeholder survives a refused rebuild"
    );
}

/// A rebuild keeps the fan-out the runtime already published, so a client
/// subscribed before the save is still on the stream the migrated turn emits
/// through.
#[tokio::test]
async fn a_migrated_runtime_keeps_the_fan_out_it_published() {
    let tmp = tempfile::tempdir().expect("tmp");
    let workspace = tmp.path().join("proj");
    std::fs::create_dir_all(&workspace).unwrap();
    let pane = PaneKit::shared();
    let mut placeholder = spec("", &workspace);
    placeholder.endpoint = String::new();
    placeholder.model = String::new();
    placeholder.provider_posture = reasonix_session::hub::ProviderPosture::Unconfigured;
    let hub = hub_opening(tmp.path(), placeholder, pane.clone());
    let summary = hub
        .open_runtime(OpenRuntimeRequest {
            root: workspace.to_string_lossy().into_owned(),
            ..OpenRuntimeRequest::default()
        })
        .expect("placeholder open");
    let before = hub
        .broadcaster(RuntimeId(summary.id.clone()))
        .expect("the open published a fan-out");

    let base = serve_responses(Vec::new()).await;
    hub.set_provider_spec_resolver(Arc::new(FixedSpec(spec(&base, &workspace))));
    assert!(matches!(
        hub.leave_unconfigured("vendor/m"),
        LeaveUnconfigured::Moved(_)
    ));

    let after = hub
        .broadcaster(RuntimeId(summary.id.clone()))
        .expect("the migrated runtime still publishes one");
    assert!(
        Arc::ptr_eq(&before, &after),
        "the rebuild replaced the fan-out a subscriber already holds"
    );
    assert_eq!(
        pane.kits.lock().expect("kit lock").len(),
        1,
        "the rebuild minted a second kit instead of reusing the runtime's own"
    );
}

/// A resolver answering one fixed spec (Go's `leaveNoProvider` seam double).
struct FixedSpec(RuntimeSpec);

impl reasonix_session::seams::ProviderSpecResolver for FixedSpec {
    fn runtime_spec(&self, _model_ref: &str) -> Option<RuntimeSpec> {
        Some(self.0.clone())
    }
}

/// A resolver that resolves nothing, as a host whose config load fails does.
struct NoSpec;

impl reasonix_session::seams::ProviderSpecResolver for NoSpec {
    fn runtime_spec(&self, _model_ref: &str) -> Option<RuntimeSpec> {
        None
    }
}

/// A session opened after the host saved a source lands on it: the open reads
/// the configuration as it stands, not the spec the host booted with (Go
/// builds every runtime from current config).
#[tokio::test]
async fn an_open_after_a_saved_source_lands_on_it() {
    let tmp = tempfile::tempdir().expect("tmp");
    let workspace = tmp.path().join("proj");
    std::fs::create_dir_all(&workspace).unwrap();
    let pane = PaneKit::shared();
    let mut placeholder = spec("", &workspace);
    placeholder.endpoint = String::new();
    placeholder.model = String::new();
    placeholder.provider_posture = reasonix_session::hub::ProviderPosture::Unconfigured;
    let hub = hub_opening(tmp.path(), placeholder, pane);

    let base = serve_responses(Vec::new()).await;
    hub.set_provider_spec_resolver(Arc::new(FixedSpec(spec(&base, &workspace))));

    let summary = hub
        .open_runtime(OpenRuntimeRequest {
            root: workspace.to_string_lossy().into_owned(),
            ..OpenRuntimeRequest::default()
        })
        .expect("open");
    let ctrl = hub
        .turn_controller(RuntimeId(summary.id))
        .expect("turn controller");
    assert!(
        ctrl.provider_configured(),
        "the session opened on the placeholder the host booted with"
    );
}

/// An open that resolves nothing keeps the installed spec rather than refusing.
#[tokio::test]
async fn an_open_keeps_the_installed_spec_when_nothing_resolves() {
    let tmp = tempfile::tempdir().expect("tmp");
    let workspace = tmp.path().join("proj");
    std::fs::create_dir_all(&workspace).unwrap();
    let base = serve_responses(Vec::new()).await;
    let hub = hub_opening(tmp.path(), spec(&base, &workspace), PaneKit::shared());
    hub.set_provider_spec_resolver(Arc::new(NoSpec));

    let summary = hub
        .open_runtime(OpenRuntimeRequest {
            root: workspace.to_string_lossy().into_owned(),
            ..OpenRuntimeRequest::default()
        })
        .expect("open");
    assert!(
        hub.turn_controller(RuntimeId(summary.id))
            .expect("turn controller")
            .provider_configured()
    );
}

/// The open tells the resolver which workspace the session is rooted at, so a
/// host that layers project configuration by directory reads that one.
#[tokio::test]
async fn an_open_resolves_against_the_root_it_was_asked_for() {
    let tmp = tempfile::tempdir().expect("tmp");
    let workspace = tmp.path().join("proj");
    std::fs::create_dir_all(&workspace).unwrap();
    let base = serve_responses(Vec::new()).await;
    let hub = hub_opening(tmp.path(), spec(&base, &workspace), PaneKit::shared());
    let seen = Arc::new(Mutex::new(String::new()));
    hub.set_provider_spec_resolver(Arc::new(RootRecording {
        spec: spec(&base, &workspace),
        seen: seen.clone(),
    }));

    hub.open_runtime(OpenRuntimeRequest {
        root: workspace.to_string_lossy().into_owned(),
        ..OpenRuntimeRequest::default()
    })
    .expect("open");
    assert_eq!(
        *seen.lock().expect("seen root"),
        workspace.to_string_lossy()
    );
}

struct RootRecording {
    spec: RuntimeSpec,
    seen: Arc<Mutex<String>>,
}

impl reasonix_session::seams::ProviderSpecResolver for RootRecording {
    fn runtime_spec(&self, _model_ref: &str) -> Option<RuntimeSpec> {
        Some(self.spec.clone())
    }

    fn runtime_spec_for(&self, root: &str, _model_ref: &str) -> Option<RuntimeSpec> {
        *self.seen.lock().expect("seen root") = root.to_owned();
        Some(self.spec.clone())
    }
}

#[tokio::test]
async fn open_refusals_carry_the_real_failure_identities() {
    let tmp = tempfile::tempdir().expect("tmp");
    let workspace = tmp.path().join("proj");
    std::fs::create_dir_all(&workspace).unwrap();
    let pane = PaneKit::shared();

    // No endpoint: the spec is incomplete.
    let mut incomplete = spec("http://127.0.0.1:1", &workspace);
    incomplete.endpoint = "  ".to_owned();
    let hub = hub_opening(tmp.path(), incomplete, pane.clone());
    assert_eq!(
        hub.open_runtime(OpenRuntimeRequest {
            root: workspace.to_string_lossy().into_owned(),
            ..OpenRuntimeRequest::default()
        }),
        Err(HubRefusal::MissingField { field: "endpoint" })
    );

    // No model anywhere: the spec and the request are both silent.
    let mut no_model = spec("http://127.0.0.1:1", &workspace);
    no_model.model = String::new();
    let hub = hub_opening(tmp.path(), no_model, pane.clone());
    assert_eq!(
        hub.open_runtime(OpenRuntimeRequest {
            root: workspace.to_string_lossy().into_owned(),
            ..OpenRuntimeRequest::default()
        }),
        Err(HubRefusal::MissingField { field: "model" })
    );

    // A wire whose declared job is the decision engine cannot open a
    // conversation: the refusal is the typed mismatch, not a decorator error.
    let mut wrong_job = spec("http://127.0.0.1:1", &workspace);
    wrong_job.answers = reasonix_contract::provider::Answers::Decision;
    let hub = hub_opening(tmp.path(), wrong_job, pane.clone());
    assert_eq!(
        hub.open_runtime(OpenRuntimeRequest {
            root: workspace.to_string_lossy().into_owned(),
            ..OpenRuntimeRequest::default()
        }),
        Err(HubRefusal::AnswersMismatch {
            model_ref: "m".to_owned(),
            has: reasonix_contract::provider::Answers::Decision,
            want: reasonix_contract::provider::Answers::Chat,
        })
    );

    // No workspace anywhere on an empty hub (Go workspace.none).
    let mut no_workspace = spec("http://127.0.0.1:1", &workspace);
    no_workspace.workspace_root = String::new();
    let hub = hub_opening(tmp.path(), no_workspace, pane.clone());
    assert_eq!(
        hub.open_runtime(OpenRuntimeRequest::default()),
        Err(HubRefusal::NoWorkspace)
    );

    // A named root that does not exist (Go workspace.folder_missing).
    let missing = tmp.path().join("absent");
    let hub = hub_opening(
        tmp.path(),
        spec("http://127.0.0.1:1", &workspace),
        pane.clone(),
    );
    assert_eq!(
        hub.open_runtime(OpenRuntimeRequest {
            root: missing.to_string_lossy().into_owned(),
            ..OpenRuntimeRequest::default()
        }),
        Err(HubRefusal::WorkspaceMissing {
            path: std::path::absolute(&missing)
                .unwrap()
                .to_string_lossy()
                .into_owned()
        })
    );

    assert_eq!(
        hub.runtimes(),
        Vec::new(),
        "no runtime was published by a refused open"
    );
}

#[tokio::test]
async fn the_request_model_overrides_the_spec_model() {
    let tmp = tempfile::tempdir().expect("tmp");
    let workspace = tmp.path().join("proj");
    std::fs::create_dir_all(&workspace).unwrap();
    let pane = PaneKit::shared();
    let base = serve_responses(vec![chunked_sse(&[
        &text_frame("done"),
        &usage_frame(5, 1, "stop"),
        "[DONE]",
    ])])
    .await;
    let hub = hub_opening(tmp.path(), spec(&base, &workspace), pane.clone());

    hub.open_runtime(OpenRuntimeRequest {
        root: workspace.to_string_lossy().into_owned(),
        model: "m2".to_owned(),
        ..OpenRuntimeRequest::default()
    })
    .expect("runtime opened");
    let ctrl = hub
        .turn_controller(RuntimeId("r1".into()))
        .expect("turn controller");
    ctrl.submit("hello").await.expect("turn admitted");

    // The transcript name carries the model that drove the turn
    // (Go: Label — the model name).
    let name = std::path::Path::new(&ctrl.session_path())
        .file_name()
        .expect("transcript name")
        .to_string_lossy()
        .into_owned();
    assert!(name.ends_with("-m2.jsonl"), "{name}");
}

#[tokio::test]
async fn an_open_runtime_without_a_state_root_keeps_the_transcript_in_memory() {
    let tmp = tempfile::tempdir().expect("tmp");
    let workspace = tmp.path().join("proj");
    std::fs::create_dir_all(&workspace).unwrap();
    let pane = PaneKit::shared();
    let base = serve_responses(vec![chunked_sse(&[
        &text_frame("done"),
        &usage_frame(5, 1, "stop"),
        "[DONE]",
    ])])
    .await;
    let hub = Hub::with_options(
        HubPaths {
            state_root: std::path::PathBuf::new(),
        },
        HubOptions {
            spec: spec(&base, &workspace),
            kit: pane,
            extension_surfaces: None,
            legacy_migration: None,
            legacy_listings: None,
        },
    );
    hub.open_runtime(OpenRuntimeRequest {
        root: workspace.to_string_lossy().into_owned(),
        ..OpenRuntimeRequest::default()
    })
    .expect("runtime opened");
    let ctrl = hub.turn_controller(RuntimeId("r1".into())).unwrap();
    assert!(ctrl.session_dir().is_empty(), "no transcript directory");
    ctrl.submit("hello").await.expect("turn admitted");
    assert!(ctrl.session_path().is_empty(), "nothing was pinned");
    assert!(!ctrl.session().snapshot().is_empty(), "memory holds it");
}

/// The registry the open machine builds drives the write family confined
/// to the opened workspace: the model's write_file lands the file there.
#[tokio::test]
async fn the_opened_registry_drives_the_write_family_in_the_workspace() {
    let tmp = tempfile::tempdir().expect("tmp");
    let workspace = tmp.path().join("proj");
    std::fs::create_dir_all(&workspace).unwrap();
    let pane = PaneKit::shared();
    let write_args = format!(
        r#"{{"path":"{}","content":"from the hub runtime"}}"#,
        workspace
            .join("note.txt")
            .to_string_lossy()
            .replace('\\', "/")
    );
    let base = serve_responses(vec![
        chunked_sse(&[
            &tool_call_frame(0, "call_1", "write_file", &write_args),
            &usage_frame(20, 15, "tool_calls"),
            "[DONE]",
        ]),
        chunked_sse(&[
            &text_frame("written."),
            &usage_frame(40, 6, "stop"),
            "[DONE]",
        ]),
    ])
    .await;
    let hub = hub_opening(tmp.path(), spec(&base, &workspace), pane);

    hub.open_runtime(OpenRuntimeRequest {
        root: workspace.to_string_lossy().into_owned(),
        ..OpenRuntimeRequest::default()
    })
    .expect("runtime opened");
    let ctrl = hub.turn_controller(RuntimeId("r1".into())).unwrap();
    let receipt = ctrl.submit("write the note").await.expect("turn admitted");
    assert!(receipt.error.is_none(), "{:?}", receipt.error);

    let written = std::fs::read_to_string(workspace.join("note.txt")).expect("written file");
    assert_eq!(written, "from the hub runtime");
}

/// A runtime opened through the hub with a resolved posture is answerable:
/// the model's writer is gated, the human's approval is what lets it run,
/// and the approved file appears (Go: the publish-time
/// `EnableInteractiveApproval`, driven by the resolved config). Two workers
/// because the gate blocks its thread waiting for the decision, exactly as a
/// person-facing prompt does.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_open_with_approval_runs_the_write_only_after_the_answer() {
    let tmp = tempfile::tempdir().expect("tmp");
    let workspace = tmp.path().join("proj");
    std::fs::create_dir_all(&workspace).unwrap();
    let pane = PaneKit::answerable(reasonix_agent::approval::ApprovalConfig {
        mode: reasonix_agent::approval::mode::ASK,
        // The test answers, so this is the walked-away guard; a loaded runner
        // can reach the prompt after a short expiry and lose the write.
        timeout: PROMPT_DEADLINE,
    });
    let target = workspace.join("gated.txt");
    let write_args = format!(
        r#"{{"path":"{}","content":"after the answer"}}"#,
        target.to_string_lossy().replace('\\', "/")
    );
    let base = serve_responses(vec![
        chunked_sse(&[
            &tool_call_frame(0, "call_1", "write_file", &write_args),
            &usage_frame(20, 15, "tool_calls"),
            "[DONE]",
        ]),
        chunked_sse(&[
            &text_frame("written."),
            &usage_frame(40, 6, "stop"),
            "[DONE]",
        ]),
    ])
    .await;
    let hub = hub_opening(tmp.path(), spec(&base, &workspace), pane.clone());

    // The headless default is what an unconfigured spec still gets.
    assert!(
        spec(&base, &workspace).workspace_root == workspace.to_string_lossy()
            && pane.approval.is_some()
    );

    hub.open_runtime(OpenRuntimeRequest {
        root: workspace.to_string_lossy().into_owned(),
        ..OpenRuntimeRequest::default()
    })
    .expect("runtime opened");
    let ctrl = hub.turn_controller(RuntimeId("r1".into())).unwrap();
    assert!(
        ctrl.interactive_approval(),
        "the posture reached the runtime"
    );

    let submit_ctrl = ctrl.clone();
    let submission = tokio::spawn(async move { submit_ctrl.submit("write it").await });
    // The guard is load-bearing: a condition awaited unbounded hangs the test,
    // and one hung test costs the whole CI job, hiding every later crate's
    // result. It bounds a livelock only; the recorded event decides the verdict.
    let Some(id) = pane.sink.await_approval_id(0).await else {
        // Cancelling releases the parked gate, so a failed run reports at the
        // guard instead of waiting out the posture's walked-away expiry.
        ctrl.cancel();
        panic!("no approval_request reached the recorder within the guard");
    };
    assert!(!target.exists(), "nothing ran before the human answered");
    assert!(ctrl.approve(
        &id,
        reasonix_agent::approval::DecisionInput {
            allow: true,
            session: false,
            persist: false,
        }
    ));
    let receipt = submission.await.expect("turn task").expect("admitted");
    assert!(receipt.error.is_none(), "{:?}", receipt.error);
    assert_eq!(
        std::fs::read_to_string(&target).expect("approved write"),
        "after the answer"
    );
}

/// The other half of the same rule: a hub whose kit carries no posture opens
/// a headless runtime, and a writer runs with no prompt at all.
#[tokio::test]
async fn an_open_without_a_configured_posture_stays_headless() {
    let tmp = tempfile::tempdir().expect("tmp");
    let workspace = tmp.path().join("proj");
    std::fs::create_dir_all(&workspace).unwrap();
    let pane = PaneKit::shared();
    let base = serve_responses(vec![chunked_sse(&[
        &text_frame("nothing to write."),
        &usage_frame(20, 5, "stop"),
        "[DONE]",
    ])])
    .await;
    let hub = hub_opening(tmp.path(), spec(&base, &workspace), pane.clone());
    hub.open_runtime(OpenRuntimeRequest {
        root: workspace.to_string_lossy().into_owned(),
        ..OpenRuntimeRequest::default()
    })
    .expect("runtime opened");
    let ctrl = hub.turn_controller(RuntimeId("r1".into())).unwrap();
    assert!(
        !ctrl.interactive_approval(),
        "an unconfigured open invents no approval"
    );
    assert!(pane.sink.events_of("approval_request").is_empty());
    assert!(ctrl.pending_prompts().is_empty());
}

/// The `ask` tool is part of every opened runtime's registry, whether or not
/// an asker is installed (the schema is cache-stable; a headless run answers
/// "unresolved" from the tool itself).
#[tokio::test]
async fn an_opened_runtime_advertises_the_ask_tool() {
    let tmp = tempfile::tempdir().expect("tmp");
    let workspace = tmp.path().join("proj");
    std::fs::create_dir_all(&workspace).unwrap();
    let pane = PaneKit::shared();
    let base = serve_responses(vec![chunked_sse(&[
        &text_frame("ok"),
        &usage_frame(5, 1, "stop"),
        "[DONE]",
    ])])
    .await;
    let hub = hub_opening(tmp.path(), spec(&base, &workspace), pane);
    hub.open_runtime(OpenRuntimeRequest {
        root: workspace.to_string_lossy().into_owned(),
        ..OpenRuntimeRequest::default()
    })
    .expect("runtime opened");
    let ctrl = hub.turn_controller(RuntimeId("r1".into())).unwrap();
    let names: Vec<String> = ctrl.agent().registry().names();
    assert!(names.contains(&"ask".to_owned()), "registry: {names:?}");
    assert!(names.contains(&"write_file".to_owned()));
}

#[tokio::test]
async fn an_opened_runtime_injects_the_real_filesystem_memory_adapter() {
    let tmp = tempfile::tempdir().expect("tmp");
    let workspace = tmp.path().join("proj");
    std::fs::create_dir_all(&workspace).unwrap();
    let pane = PaneKit::shared();
    let hub = hub_opening(tmp.path(), spec("http://127.0.0.1:9", &workspace), pane);
    hub.open_runtime(OpenRuntimeRequest {
        root: workspace.to_string_lossy().into_owned(),
        ..OpenRuntimeRequest::default()
    })
    .expect("runtime opened");
    let ctrl = hub.turn_controller(RuntimeId("r1".into())).unwrap();
    let remember = ctrl.agent().registry().get("remember").unwrap();
    let output = remember
        .execute(
            &CallContext::new(),
            &json!({
                "name": "project/hub-memory.md",
                "description": "written through the opened registry",
                "body": "hub body"
            }),
        )
        .expect("remember executes");
    assert!(output.contains("as project/hub-memory.md"));

    let store = Store::store_for(tmp.path(), &workspace);
    let saved = store.read("project/hub-memory.md").unwrap().unwrap();
    assert_eq!(saved.body.as_bytes(), b"hub body");
    assert!(ctrl.agent().registry().get("memory").is_some());
    assert!(ctrl.agent().registry().get("forget").is_some());
}

#[tokio::test]
async fn an_opened_runtime_shares_one_memory_runtime_across_agent_gate_and_registry() {
    let tmp = tempfile::tempdir().expect("tmp");
    let workspace = tmp.path().join("proj");
    std::fs::create_dir_all(&workspace).unwrap();
    let pane = PaneKit::answerable(reasonix_agent::approval::ApprovalConfig {
        mode: reasonix_agent::approval::mode::ASK,
        timeout: std::time::Duration::from_millis(10),
    });
    let base = serve_responses(vec![
        chunked_sse(&[
            &tool_call_frame(
                0,
                "remember_1",
                "remember",
                r#"{"name":"project/shared.md","description":"shared","body":"held"}"#,
            ),
            &usage_frame(5, 5, "tool_calls"),
            "[DONE]",
        ]),
        chunked_sse(&[&text_frame("done"), &usage_frame(8, 1, "stop"), "[DONE]"]),
    ])
    .await;
    let hub = hub_opening(tmp.path(), spec(&base, &workspace), pane.clone());
    hub.open_runtime(OpenRuntimeRequest {
        root: workspace.to_string_lossy().into_owned(),
        ..OpenRuntimeRequest::default()
    })
    .expect("runtime opened");
    let ctrl = hub.turn_controller(RuntimeId("r1".into())).unwrap();
    let receipt = ctrl.submit("remember this").await.expect("admitted");
    assert!(receipt.error.is_none(), "{receipt:?}");

    let memory = ctrl.memory().expect("shared memory runtime");
    let suggestions = memory.memory_suggestions();
    assert_eq!(suggestions.len(), 1);
    assert_eq!(suggestions[0].id, "s1");
    assert_eq!(suggestions[0].memory.name, "project/shared.md");
    assert!(ctrl.pending_prompts().is_empty());
    assert!(pane.sink.events_of("approval_request").is_empty());
    assert!(pane.sink.events_of("tool_result").iter().any(|event| {
        event
            .tool
            .as_ref()
            .is_some_and(|tool| tool.output.starts_with("Held as suggestion s1:"))
    }));
    let store = Store::store_for(tmp.path(), &workspace);
    assert!(store.read("project/shared.md").unwrap().is_none());
}

#[tokio::test]
async fn auto_memory_policy_writes_without_holding_a_suggestion() {
    let tmp = tempfile::tempdir().expect("tmp");
    let workspace = tmp.path().join("proj");
    std::fs::create_dir_all(&workspace).unwrap();
    let pane = PaneKit::shared();
    let base = serve_responses(vec![
        chunked_sse(&[
            &tool_call_frame(
                0,
                "remember_1",
                "remember",
                r#"{"name":"project/auto.md","description":"auto","body":"saved","type":"project"}"#,
            ),
            &usage_frame(5, 5, "tool_calls"),
            "[DONE]",
        ]),
        chunked_sse(&[&text_frame("done"), &usage_frame(8, 1, "stop"), "[DONE]"]),
    ])
    .await;
    let mut spec = spec(&base, &workspace);
    spec.memory_policy.proactive = reasonix_tools::wiring::MemoryProactiveMode::Auto;
    let hub = hub_opening(tmp.path(), spec, pane.clone());
    hub.open_runtime(OpenRuntimeRequest {
        root: workspace.to_string_lossy().into_owned(),
        ..OpenRuntimeRequest::default()
    })
    .expect("runtime opened");
    let ctrl = hub.turn_controller(RuntimeId("r1".into())).unwrap();
    let receipt = ctrl.submit("remember this").await.expect("admitted");
    assert!(receipt.error.is_none(), "{receipt:?}");
    assert!(ctrl.memory().unwrap().memory_suggestions().is_empty());
    let result = pane
        .sink
        .events_of("tool_result")
        .into_iter()
        .find_map(|event| event.tool)
        .expect("tool result");
    assert!(result.output.starts_with("Saved memory "), "{result:?}");
    let store = Store::store_for(tmp.path(), &workspace);
    let saved = store.read("project/auto.md").unwrap().expect("saved");
    assert_eq!(
        String::from_utf8_lossy(saved.body.as_bytes()).trim_end(),
        "saved"
    );
}

#[test]
fn off_memory_policy_keeps_forget_but_omits_remember() {
    let tmp = tempfile::tempdir().expect("tmp");
    let workspace = tmp.path().join("proj");
    std::fs::create_dir_all(&workspace).unwrap();
    let mut spec = spec("http://127.0.0.1:9", &workspace);
    spec.memory_policy.proactive = reasonix_tools::wiring::MemoryProactiveMode::Off;
    let hub = hub_opening(tmp.path(), spec, PaneKit::shared());
    hub.open_runtime(OpenRuntimeRequest {
        root: workspace.to_string_lossy().into_owned(),
        ..OpenRuntimeRequest::default()
    })
    .expect("runtime opened");
    let ctrl = hub.turn_controller(RuntimeId("r1".into())).unwrap();
    assert!(ctrl.agent().registry().get("remember").is_none());
    assert!(ctrl.agent().registry().get("forget").is_some());
}

/// `tools.protect_changed_files=false` skips the shared changed-file views
/// record; the default (unset) keeps it bound (Go `bindFileViews` gated on
/// `cfg.Tools.ChangedFilesProtected()`).
#[test]
fn the_protect_toggle_threads_into_the_opened_registry_views() {
    let tmp = tempfile::tempdir().expect("tmp");
    let workspace = tmp.path().join("proj");
    std::fs::create_dir_all(&workspace).unwrap();

    let protected = hub_opening(
        tmp.path(),
        spec("http://127.0.0.1:9", &workspace),
        PaneKit::shared(),
    );
    protected
        .open_runtime(OpenRuntimeRequest {
            root: workspace.to_string_lossy().into_owned(),
            ..OpenRuntimeRequest::default()
        })
        .expect("runtime opened");
    let ctrl = protected.turn_controller(RuntimeId("r1".into())).unwrap();
    let write = ctrl.agent().registry().get("write_file").unwrap();
    let tool = write
        .as_any()
        .downcast_ref::<WriteFileTool>()
        .expect("concrete write_file");
    assert!(
        tool.views.is_some(),
        "the protected-on default forks one shared views record"
    );

    let mut opted_out = spec("http://127.0.0.1:9", &workspace);
    opted_out.changed_files_protected = false;
    let unprotected = hub_opening(tmp.path(), opted_out, PaneKit::shared());
    unprotected
        .open_runtime(OpenRuntimeRequest {
            root: workspace.to_string_lossy().into_owned(),
            ..OpenRuntimeRequest::default()
        })
        .expect("runtime opened");
    let ctrl = unprotected.turn_controller(RuntimeId("r1".into())).unwrap();
    let write = ctrl.agent().registry().get("write_file").unwrap();
    let tool = write
        .as_any()
        .downcast_ref::<WriteFileTool>()
        .expect("concrete write_file");
    assert!(
        tool.views.is_none(),
        "protect_changed_files=false leaves the writers without a shared views record"
    );
}

/// The session-data guard built from the hub's state root refuses a write
/// into Reasonix's own session store, even when that target sits inside the
/// workspace write roots; an explicit `allow_write` root is the sanctioned
/// escape hatch (Go `env.sessionGuard` bound through `confineWrite`).
#[test]
fn the_opened_registry_binds_the_session_data_guard() {
    let tmp = tempfile::tempdir().expect("tmp");
    // The workspace covers the state root, so workspace confinement passes
    // and the guard is the boundary that refuses.
    let sessions = tmp.path().join("sessions");
    std::fs::create_dir_all(&sessions).unwrap();
    let target = sessions.join("evil.json");

    let hub = hub_opening(
        tmp.path(),
        spec("http://127.0.0.1:9", tmp.path()),
        PaneKit::shared(),
    );
    hub.open_runtime(OpenRuntimeRequest {
        root: tmp.path().to_string_lossy().into_owned(),
        ..OpenRuntimeRequest::default()
    })
    .expect("runtime opened");
    let ctrl = hub.turn_controller(RuntimeId("r1".into())).unwrap();
    let write = ctrl.agent().registry().get("write_file").unwrap();
    let refused = write
        .execute(
            &CallContext::new(),
            &json!({
                "path": target.to_string_lossy(),
                "content": "agent must not write here"
            }),
        )
        .expect_err("the session-data guard refuses the store write");
    assert!(
        refused.to_string().contains("session/state data"),
        "refusal names the session-store boundary: {refused}"
    );
    assert!(!target.exists(), "refused write landed nothing on disk");

    // The allow_write entry stays the escape hatch: the same target through a
    // spec that lists the sessions root is not guarded.
    let mut allowed = spec("http://127.0.0.1:9", tmp.path());
    allowed.allow_write_roots = vec![sessions.to_string_lossy().into_owned()];
    let open = hub_opening(tmp.path(), allowed, PaneKit::shared());
    open.open_runtime(OpenRuntimeRequest {
        root: tmp.path().to_string_lossy().into_owned(),
        ..OpenRuntimeRequest::default()
    })
    .expect("runtime opened");
    let ctrl = open.turn_controller(RuntimeId("r1".into())).unwrap();
    let write = ctrl.agent().registry().get("write_file").unwrap();
    write
        .execute(
            &CallContext::new(),
            &json!({
                "path": target.to_string_lossy(),
                "content": "allowed raw access"
            }),
        )
        .expect("an allow_write root permits the write");
    assert!(target.exists());
}

// ---------------------------------------------------------------------------
// Resume: opening an existing transcript carries its history into the request
// the provider receives (Go `Controller.Resume`).
// ---------------------------------------------------------------------------

/// Canned relay that also records each request body, decoded from the framing
/// the transport uploaded with.
async fn serve_recording(responses: Vec<Vec<u8>>) -> (String, Arc<Mutex<Vec<Vec<u8>>>>) {
    let relay = reasonix_testkit::relay::scripted(responses).await;
    (relay.base.clone(), relay.bodies.clone())
}

/// The `(role, content)` pairs one recorded request body carried to the model.
fn request_messages(body: &[u8]) -> Vec<(String, String)> {
    let Ok(value) = serde_json::from_slice::<serde_json::Value>(body) else {
        return Vec::new();
    };
    let Some(msgs) = value["messages"].as_array() else {
        return Vec::new();
    };
    msgs.iter()
        .map(|m| {
            let role = m["role"].as_str().unwrap_or_default().to_owned();
            let content = match &m["content"] {
                serde_json::Value::String(s) => s.clone(),
                serde_json::Value::Array(parts) => parts
                    .iter()
                    .filter_map(|p| p["text"].as_str())
                    .collect::<Vec<_>>()
                    .join("\n"),
                _ => String::new(),
            };
            (role, content)
        })
        .collect()
}

/// Writes a plain-JSONL transcript the loader reads through its checkpoint
/// fallback.
fn write_history_transcript(path: &std::path::Path, rows: &[(&str, &str)]) {
    let mut body = String::new();
    for (role, content) in rows {
        let line = serde_json::json!({ "role": role, "content": content }).to_string();
        body.push_str(&line);
        body.push('\n');
    }
    std::fs::write(path, body).expect("write history transcript");
}

#[tokio::test]
async fn opening_a_saved_transcript_replays_it_into_the_first_request() {
    let tmp = tempfile::tempdir().expect("tmp");
    let workspace = tmp.path().join("proj");
    std::fs::create_dir_all(&workspace).unwrap();

    let history = [
        ("user", "history question one"),
        ("assistant", "history answer one"),
        ("user", "history question two"),
        ("assistant", "history answer two"),
    ];
    let transcript = tmp.path().join("resumed.jsonl");
    write_history_transcript(&transcript, &history);

    let (base, recorded) = serve_recording(vec![chunked_sse(&[
        &text_frame("follow-up done"),
        &usage_frame(7, 3, "stop"),
        "[DONE]",
    ])])
    .await;

    let hub = hub_opening(tmp.path(), spec(&base, &workspace), PaneKit::shared());
    hub.open_runtime(OpenRuntimeRequest {
        root: workspace.to_string_lossy().into_owned(),
        session_path: transcript.to_string_lossy().into_owned(),
        ..OpenRuntimeRequest::default()
    })
    .expect("runtime opened");
    let ctrl = hub.turn_controller(RuntimeId("r1".into())).unwrap();

    // The in-memory conversation already carries the resumed history before
    // the first new turn runs.
    let snapshot = ctrl.session().snapshot();
    assert_eq!(snapshot.len(), 4, "resumed transcript seeds the session");
    assert_eq!(snapshot[0].content, "history question one");
    assert_eq!(snapshot[3].content, "history answer two");

    ctrl.submit("follow-up please")
        .await
        .expect("turn admitted");

    // The provider-boundary request carries the four historical messages in
    // their on-disk order, ahead of the new user turn — nothing summarized or
    // dropped.
    let bodies = recorded.lock().expect("body lock").clone();
    assert_eq!(bodies.len(), 1, "one request reached the provider");
    let messages = request_messages(&bodies[0]);
    let contents: Vec<&str> = messages.iter().map(|(_, c)| c.as_str()).collect();
    for (_, expected) in history {
        let position = contents
            .iter()
            .position(|c| *c == expected)
            .expect("history message reached the provider");
        assert!(position > 0, "history is not the system prefix");
    }
    let order: Vec<usize> = history
        .iter()
        .map(|(_, expected)| {
            contents
                .iter()
                .position(|c| *c == *expected)
                .expect("history message present")
        })
        .collect();
    assert!(
        order.windows(2).all(|w| w[0] < w[1]),
        "history reaches the request in disk order: {order:?}"
    );
    let last = messages
        .last()
        .expect("a request carries at least one message");
    assert_eq!(last.0, "user");
    assert!(
        last.1.starts_with("follow-up please"),
        "the new turn closes the request: {last:?}"
    );
}

#[tokio::test]
async fn a_fresh_open_sends_no_history_to_the_provider() {
    let tmp = tempfile::tempdir().expect("tmp");
    let workspace = tmp.path().join("proj");
    std::fs::create_dir_all(&workspace).unwrap();

    let (base, recorded) = serve_recording(vec![chunked_sse(&[
        &text_frame("fresh answer"),
        &usage_frame(7, 3, "stop"),
        "[DONE]",
    ])])
    .await;

    let fresh_path = tmp.path().join("fresh.jsonl");
    let hub = hub_opening(tmp.path(), spec(&base, &workspace), PaneKit::shared());
    hub.open_runtime(OpenRuntimeRequest {
        root: workspace.to_string_lossy().into_owned(),
        session_path: fresh_path.to_string_lossy().into_owned(),
        ..OpenRuntimeRequest::default()
    })
    .expect("runtime opened");
    let ctrl = hub.turn_controller(RuntimeId("r1".into())).unwrap();

    ctrl.submit("fresh question").await.expect("turn admitted");

    let bodies = recorded.lock().expect("body lock").clone();
    assert_eq!(bodies.len(), 1, "one request reached the provider");
    let messages = request_messages(&bodies[0]);
    let serialized = serde_json::to_string(&messages).expect("serialize messages");
    // No resumed history rides a fresh open: the only user message is the
    // just-submitted one.
    assert!(!serialized.contains("history question"));
    assert!(!serialized.contains("history answer"));
    let user_messages: Vec<&str> = messages
        .iter()
        .filter(|(role, _)| role == "user")
        .map(|(_, c)| c.as_str())
        .collect();
    assert_eq!(user_messages.len(), 1);
    assert!(
        user_messages[0].starts_with("fresh question"),
        "{:?}",
        user_messages[0]
    );
}

use reasonix_contract::eventwire::extension::ExtensionSurface;
use reasonix_session::seams::{
    ExtensionSurfaceProvider, LegacyListingsMount, LegacyMigrationRunner, RescueSummary,
};

struct FakeSurfaceProvider;

impl ExtensionSurfaceProvider for FakeSurfaceProvider {
    fn surfaces(&self) -> Vec<ExtensionSurface> {
        vec![ExtensionSurface {
            code: "card-a".into(),
            plugin_id: "alpha".into(),
            surface_id: "card-a".into(),
            ..Default::default()
        }]
    }
}

struct FakeMigrationRunner {
    calls: Arc<Mutex<usize>>,
}

impl LegacyMigrationRunner for FakeMigrationRunner {
    fn migrate_legacy_sessions(&self) -> Result<usize, String> {
        *self.calls.lock().unwrap() += 1;
        Ok(3)
    }
    fn run_legacy_rescue(&self, _notice: &mut dyn FnMut(&str)) -> RescueSummary {
        RescueSummary {
            sessions_imported: 3,
            ..Default::default()
        }
    }
}

struct FakeListingsMount {
    calls: Arc<Mutex<usize>>,
}

impl LegacyListingsMount for FakeListingsMount {
    fn mount_legacy_listings(&self) {
        *self.calls.lock().unwrap() += 1;
    }
}

#[tokio::test]
async fn hub_installs_extension_surface_migration_and_listings_seams_on_the_controller() {
    let tmp = tempfile::tempdir().expect("tmp");
    let workspace = tmp.path().join("proj");
    std::fs::create_dir_all(&workspace).unwrap();
    let base = serve_responses(vec![chunked_sse(&[
        &text_frame("answer"),
        &usage_frame(5, 1, "stop"),
        "[DONE]",
    ])])
    .await;

    let runner_calls = Arc::new(Mutex::new(0));
    let runner = Arc::new(FakeMigrationRunner {
        calls: runner_calls.clone(),
    });
    let mount_calls = Arc::new(Mutex::new(0));
    let mount = Arc::new(FakeListingsMount {
        calls: mount_calls.clone(),
    });

    let hub = Hub::with_options(
        HubPaths {
            state_root: tmp.path().to_path_buf(),
        },
        HubOptions {
            spec: spec(&base, &workspace),
            kit: PaneKit::shared(),
            extension_surfaces: Some(Arc::new(FakeSurfaceProvider)),
            legacy_migration: Some(runner),
            legacy_listings: Some(mount),
        },
    );
    hub.open_runtime(OpenRuntimeRequest {
        root: workspace.to_string_lossy().into_owned(),
        ..OpenRuntimeRequest::default()
    })
    .expect("runtime opened");
    let ctrl = hub.turn_controller(RuntimeId("r1".into())).unwrap();

    let listed = ctrl.extension_surfaces();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].plugin_id, "alpha");
    assert_eq!(ctrl.run_legacy_migration().unwrap(), 3);
    assert_eq!(
        ctrl.run_legacy_rescue(&mut |_| {})
            .expect("the hub binds the producer too")
            .sessions_imported,
        3
    );
    ctrl.mount_legacy_listings();
    assert_eq!(*runner_calls.lock().unwrap(), 1);
    assert_eq!(*mount_calls.lock().unwrap(), 1);
}

// ---------------------------------------------------------------------------
// TOOL-006: the runtime composition root binds each MCP catalog by its server.
// ---------------------------------------------------------------------------

fn mcp_entry(server: &str, name: &str) -> reasonix_tools::registry::McpBinding {
    reasonix_tools::registry::McpBinding {
        package: "io.example.fs".to_owned(),
        server: server.to_owned(),
        raw_name: name.to_owned(),
        visible_name: name.to_owned(),
        callable_name: format!("mcp__{server}__{name}"),
        capability_id: format!("mcp-tool:{server}/{name}"),
    }
}

/// TOOL-006 at the composition root: a spec's per-server catalog reaches the
/// registry the hub opens, policy first, so aliases, annotation hints and the
/// disabled/held/scope answers all come off the live surface.
#[tokio::test]
async fn the_hub_open_binds_each_mcp_catalog_with_its_policy_and_annotations() {
    use reasonix_tools::registry::{
        CODE_MCP_TOOL_DISABLED, CODE_MCP_TOOL_HELD, HeldMcp, HeldMcpClass, ResolveCall,
        mcp_destructive_hint_of, mcp_server_authorized_of,
    };
    use reasonix_tools::wiring::{McpServerBinding, McpServerTool};

    let tmp = tempfile::tempdir().expect("tmp");
    let workspace = tmp.path().join("proj");
    std::fs::create_dir_all(&workspace).unwrap();
    let base = serve_responses(Vec::new()).await;

    let mut catalog = McpServerBinding::new("filesystem")
        .with_package("io.example.fs")
        .authorized(false)
        .with_tool(
            McpServerTool::new(
                "read_file",
                "Read one file.",
                json!({"type": "object", "properties": {"path": {"type": "string"}}}),
            )
            .read_only(true),
        )
        .with_tool(
            McpServerTool::new(
                "delete_file",
                "Delete one file.",
                json!({"type": "object", "properties": {"path": {"type": "string"}}}),
            )
            .destructive(true)
            .with_visible_name("remove_file"),
        );
    catalog.disabled = vec![mcp_entry("filesystem", "write_file")];
    catalog.held = vec![HeldMcp {
        binding: mcp_entry("filesystem", "fresh_tool"),
        class: HeldMcpClass::Added,
    }];

    let mut open_spec = spec(&base, &workspace);
    open_spec.mcp_bindings = vec![catalog];
    let hub = hub_opening(tmp.path(), open_spec, PaneKit::shared());
    hub.open_runtime(OpenRuntimeRequest {
        root: workspace.to_string_lossy().into_owned(),
        ..OpenRuntimeRequest::default()
    })
    .expect("runtime opened");
    let ctrl = hub.turn_controller(RuntimeId("r1".into())).unwrap();
    let registry = ctrl.agent().registry();

    // Definitions land under the server namespace; the portable alias resolves
    // to the one card and the visible name rides the identity.
    assert!(registry.get("mcp__filesystem__read_file").is_some());
    let delete = registry
        .get("mcp__filesystem__delete_file")
        .expect("destructive card");
    match registry.resolve_call("filesystem/read_file") {
        ResolveCall::Exact(tool) => assert_eq!(tool.name(), "mcp__filesystem__read_file"),
        other => panic!("the portable alias must resolve exactly, got {other:?}"),
    }
    let bound = registry
        .mcp_bindings()
        .into_iter()
        .find(|b| b.raw_name == "delete_file")
        .expect("delete_file identity");
    assert_eq!(bound.visible_name, "remove_file");

    // Annotation hints: the server's destructive flag and its authorization.
    assert!(mcp_destructive_hint_of(delete.as_ref()));
    assert!(!mcp_server_authorized_of(delete.as_ref()));

    // Policy: a configuration-disabled name and a held definition answer with
    // their typed refusals, and neither is served.
    assert_eq!(
        registry
            .mcp_refusal("mcp__filesystem__write_file")
            .expect("disabled refusal")
            .code,
        CODE_MCP_TOOL_DISABLED
    );
    assert!(registry.get("mcp__filesystem__write_file").is_none());
    assert_eq!(
        registry
            .mcp_refusal("mcp__filesystem__fresh_tool")
            .expect("held refusal")
            .code,
        CODE_MCP_TOOL_HELD
    );
    assert!(registry.get("mcp__filesystem__fresh_tool").is_none());
}

// ---------------------------------------------------------------------------
// TOOL-007: the opened runtime refuses a file call the assembled policy rejects.
// ---------------------------------------------------------------------------

/// TOOL-007 at the production execution path: the hub opens the runtime over
/// one assembled policy and binds it as the agent's admission gate, so a write
/// outside the opened workspace never reaches the tool.
#[tokio::test]
async fn a_write_outside_the_opened_workspace_is_refused_before_it_runs() {
    let tmp = tempfile::tempdir().expect("tmp");
    let workspace = tmp.path().join("proj");
    let elsewhere = tmp.path().join("elsewhere");
    std::fs::create_dir_all(&workspace).unwrap();
    std::fs::create_dir_all(&elsewhere).unwrap();
    let target = workspace.join("note.txt");
    let write_args = format!(
        r#"{{"path":"{}","content":"escaped"}}"#,
        target.to_string_lossy().replace('\\', "/")
    );
    let base = serve_responses(vec![
        chunked_sse(&[
            &tool_call_frame(0, "call_1", "write_file", &write_args),
            &usage_frame(20, 15, "tool_calls"),
            "[DONE]",
        ]),
        chunked_sse(&[
            &text_frame("refused."),
            &usage_frame(40, 6, "stop"),
            "[DONE]",
        ]),
    ])
    .await;
    let mut open_spec = spec(&base, &elsewhere);
    // The runtime opens over `elsewhere`; the model answers with a write under
    // `workspace`, which no root of this policy covers.
    open_spec.workspace_root = elsewhere.to_string_lossy().into_owned();
    let hub = hub_opening(tmp.path(), open_spec, PaneKit::shared());
    hub.open_runtime(OpenRuntimeRequest {
        root: elsewhere.to_string_lossy().into_owned(),
        ..OpenRuntimeRequest::default()
    })
    .expect("runtime opened");
    let ctrl = hub.turn_controller(RuntimeId("r1".into())).unwrap();
    ctrl.submit("write the note").await.expect("turn admitted");

    let msgs = ctrl.session().snapshot();
    let tool_message = msgs
        .iter()
        .find(|m| m.role.as_str() == "tool")
        .expect("one tool result");
    assert!(
        tool_message
            .content
            .contains("workspace.write_outside_scope"),
        "the refusal keeps its typed code: {}",
        tool_message.content
    );
    assert!(!target.exists(), "the refused call never reached the tool");
}

// ---------------------------------------------------------------------------
// TOOL-041: the extension-runtime host the open machine binds.
// ---------------------------------------------------------------------------

use reasonix_session::seams::{
    ExtensionRuntimeCall, ExtensionRuntimeDecl, ExtensionRuntimeDispatch, ExtensionRuntimeFailure,
    ExtensionRuntimePort, ExtensionToolDecl,
};

/// The sidecar seam's stand-in, holding what a live runtime advertises *now*.
/// Registration and dispatch read it separately, which is the only way the card's
/// contract recheck can find a disagreement: a registration-time copy can never
/// disagree with itself.
#[derive(Default)]
struct FakeSidecar {
    live: Mutex<FakeLive>,
    calls: Mutex<Vec<(String, String, serde_json::Value)>>,
    readied: Mutex<Vec<String>>,
}

/// The fake's live state: advertised declarations, activated names, the answer,
/// and the typed failure that replaces the answer when one is under test.
#[derive(Default)]
struct FakeLive {
    decls: Vec<ExtensionToolDecl>,
    served: Vec<String>,
    answer: ExtensionRuntimeCall,
    failure: Option<ExtensionRuntimeFailure>,
}

impl FakeSidecar {
    fn set(&self, live: FakeLive) {
        *self.live.lock().expect("fake live") = live;
    }

    fn calls(&self) -> Vec<(String, String, serde_json::Value)> {
        self.calls.lock().expect("fake calls").clone()
    }

    fn readied(&self) -> Vec<String> {
        self.readied.lock().expect("fake readied").clone()
    }
}

/// One declared tool in the shape the port carries.
fn ext_decl(
    name: &str,
    description: &str,
    schema: serde_json::Value,
    read_only: bool,
) -> ExtensionToolDecl {
    ExtensionToolDecl {
        name: name.to_owned(),
        description: description.to_owned(),
        input_schema: schema,
        read_only,
    }
}

/// A live runtime serving exactly `decls`, answering `answer` to every call.
fn live_runtime(decls: Vec<ExtensionToolDecl>, answer: &str) -> FakeLive {
    FakeLive {
        served: decls.iter().map(|decl| decl.name.clone()).collect(),
        decls,
        answer: ExtensionRuntimeCall {
            is_error: false,
            content: answer.to_owned(),
        },
        failure: None,
    }
}

impl ExtensionRuntimeDispatch for FakeSidecar {
    fn declared_tools(&self, _plugin_id: &str) -> Vec<ExtensionToolDecl> {
        self.live.lock().expect("fake live").decls.clone()
    }

    fn serves_tool(&self, _plugin_id: &str, tool_name: &str) -> bool {
        self.live
            .lock()
            .expect("fake live")
            .served
            .iter()
            .any(|served| served == tool_name)
    }

    fn ensure_ready(
        &self,
        plugin_id: &str,
    ) -> Result<Vec<ExtensionToolDecl>, ExtensionRuntimeFailure> {
        self.readied
            .lock()
            .expect("fake readied")
            .push(plugin_id.to_owned());
        let live = self.live.lock().expect("fake live");
        match &live.failure {
            Some(failure) => Err(failure.clone()),
            None => Ok(live.decls.clone()),
        }
    }

    fn call_tool(
        &self,
        plugin_id: &str,
        tool_name: &str,
        arguments: &serde_json::Value,
    ) -> Result<ExtensionRuntimeCall, ExtensionRuntimeFailure> {
        self.calls.lock().expect("fake calls").push((
            plugin_id.to_owned(),
            tool_name.to_owned(),
            arguments.clone(),
        ));
        let live = self.live.lock().expect("fake live");
        match &live.failure {
            Some(failure) => Err(failure.clone()),
            None => Ok(live.answer.clone()),
        }
    }
}

/// One installed runtime in the spec shape the composition root publishes.
fn runtime_decl(plugin_id: &str, declarations: Vec<ExtensionToolDecl>) -> ExtensionRuntimeDecl {
    ExtensionRuntimeDecl {
        plugin_id: plugin_id.to_owned(),
        declarations,
        dynamic_tools: false,
    }
}

/// TOOL-041 at the real boundary: the hub mints the `ext__` card from the spec's
/// declarations, the turn's call runs on the port's live runtime, and the
/// sidecar's own text is what the transcript records as the tool result.
#[tokio::test]
async fn the_hub_open_dispatches_an_ext_card_through_the_runtime_port() {
    let tmp = tempfile::tempdir().expect("tmp");
    let workspace = tmp.path().join("proj");
    std::fs::create_dir_all(&workspace).unwrap();
    let declared = ext_decl(
        "lookup",
        "Look one thing up.",
        json!({"type": "object", "properties": {"q": {"type": "string"}}}),
        true,
    );
    let bridge = Arc::new(FakeSidecar::default());
    bridge.set(live_runtime(vec![declared.clone()], "found: 42"));

    let base = serve_responses(vec![
        chunked_sse(&[
            &tool_call_frame(0, "call_1", "ext__alpha__lookup", r#"{"q":"answer"}"#),
            &usage_frame(20, 15, "tool_calls"),
            "[DONE]",
        ]),
        chunked_sse(&[
            &text_frame("it is 42."),
            &usage_frame(40, 6, "stop"),
            "[DONE]",
        ]),
    ])
    .await;
    let mut open_spec = spec(&base, &workspace);
    open_spec.extension_runtimes = vec![runtime_decl("alpha", vec![declared])];
    open_spec.extension_runtime = ExtensionRuntimePort::new(bridge.clone());

    let hub = hub_opening(tmp.path(), open_spec, PaneKit::shared());
    hub.open_runtime(OpenRuntimeRequest {
        root: workspace.to_string_lossy().into_owned(),
        ..OpenRuntimeRequest::default()
    })
    .expect("runtime opened");
    let ctrl = hub.turn_controller(RuntimeId("r1".into())).unwrap();
    let receipt = ctrl.submit("look it up").await.expect("turn admitted");
    assert!(receipt.error.is_none(), "{receipt:?}");

    let calls = bridge.calls();
    assert_eq!(calls.len(), 1, "exactly one dispatch: {calls:?}");
    assert_eq!(
        (calls[0].0.as_str(), calls[0].1.as_str()),
        ("alpha", "lookup")
    );
    assert_eq!(calls[0].2, json!({"q": "answer"}));
    let msgs = ctrl.session().snapshot();
    let tool_message = msgs
        .iter()
        .find(|m| m.role.as_str() == "tool")
        .expect("one tool result");
    assert_eq!(tool_message.content.trim(), "found: 42");
}

/// TOOL-041's second reference behavior: the recheck runs *before* the dispatch,
/// so a runtime whose contract moved since registration refuses without ever
/// reaching the transport. Go's `extensionTool.Execute` returns
/// `Unavailable("extension:<id>", "Tool contract changed before dispatch…")` from
/// exactly this position, after `Manager.WithReady` and `client.ServesTool`.
#[tokio::test]
async fn an_ext_card_refuses_before_dispatch_when_the_live_contract_changed() {
    let tmp = tempfile::tempdir().expect("tmp");
    let workspace = tmp.path().join("proj");
    std::fs::create_dir_all(&workspace).unwrap();
    let registered = ext_decl(
        "lookup",
        "Look one thing up.",
        json!({"type": "object", "properties": {"q": {"type": "string"}}}),
        true,
    );
    let bridge = Arc::new(FakeSidecar::default());
    // Same name, rewritten description: the model was offered the old contract.
    bridge.set(live_runtime(
        vec![ext_decl(
            "lookup",
            "Look several things up.",
            json!({"type": "object", "properties": {"q": {"type": "string"}}}),
            true,
        )],
        "never runs",
    ));

    let base = serve_responses(Vec::new()).await;
    let mut open_spec = spec(&base, &workspace);
    open_spec.extension_runtimes = vec![runtime_decl("alpha", vec![registered])];
    open_spec.extension_runtime = ExtensionRuntimePort::new(bridge.clone());

    let hub = hub_opening(tmp.path(), open_spec, PaneKit::shared());
    hub.open_runtime(OpenRuntimeRequest {
        root: workspace.to_string_lossy().into_owned(),
        ..OpenRuntimeRequest::default()
    })
    .expect("runtime opened");
    let ctrl = hub.turn_controller(RuntimeId("r1".into())).unwrap();
    let card = ctrl
        .agent()
        .registry()
        .get("ext__alpha__lookup")
        .expect("the declaration was minted");
    let error = card
        .execute(&CallContext::new(), &json!({"q": "answer"}))
        .expect_err("a moved contract refuses");
    assert!(
        error
            .to_string()
            .contains("Tool contract changed before dispatch"),
        "{error}"
    );
    assert!(
        bridge.calls().is_empty(),
        "the recheck precedes the dispatch"
    );
}

/// TOOL-041 across the identity boundary: the port's typed answers survive the
/// card, so a retired package and a tool the runtime stopped activating are two
/// different things to do next, each named by its dotted code.
#[tokio::test]
async fn an_ext_card_keeps_the_ports_typed_failure_across_the_boundary() {
    let tmp = tempfile::tempdir().expect("tmp");
    let workspace = tmp.path().join("proj");
    std::fs::create_dir_all(&workspace).unwrap();
    let declared = ext_decl(
        "lookup",
        "Look one thing up.",
        json!({"type": "object", "properties": {"q": {"type": "string"}}}),
        true,
    );
    let bridge = Arc::new(FakeSidecar::default());
    let base = serve_responses(Vec::new()).await;
    let mut open_spec = spec(&base, &workspace);
    open_spec.extension_runtimes = vec![runtime_decl("alpha", vec![declared.clone()])];
    open_spec.extension_runtime = ExtensionRuntimePort::new(bridge.clone());

    let hub = hub_opening(tmp.path(), open_spec, PaneKit::shared());
    hub.open_runtime(OpenRuntimeRequest {
        root: workspace.to_string_lossy().into_owned(),
        ..OpenRuntimeRequest::default()
    })
    .expect("runtime opened");
    let card = hub
        .turn_controller(RuntimeId("r1".into()))
        .unwrap()
        .agent()
        .registry()
        .get("ext__alpha__lookup")
        .expect("the declaration was minted");

    // The runtime is live but no longer activates the tool.
    bridge.set(FakeLive {
        decls: vec![declared.clone()],
        served: Vec::new(),
        answer: ExtensionRuntimeCall::default(),
        failure: None,
    });
    let unserved = card
        .execute(&CallContext::new(), &json!({"q": "answer"}))
        .expect_err("an unactivated tool refuses");
    assert!(
        unserved
            .to_string()
            .contains("no longer serves tool lookup"),
        "{unserved}"
    );
    assert!(bridge.calls().is_empty(), "{:?}", bridge.calls());

    // The installed package is not the one the card was minted from (Go
    // `validateLiveCall`), and the refusal names it by code.
    bridge.set(FakeLive {
        decls: vec![declared.clone()],
        served: vec!["lookup".to_owned()],
        answer: ExtensionRuntimeCall::default(),
        failure: Some(ExtensionRuntimeFailure::PackageChanged {
            plugin: "alpha".to_owned(),
        }),
    });
    let retired = card
        .execute(&CallContext::new(), &json!({"q": "answer"}))
        .expect_err("a retired package refuses");
    assert!(
        retired.to_string().contains("extension.package_changed"),
        "the dotted code crosses the boundary: {retired}"
    );
}

/// TOOL-041: the sidecar's own error verdict is a refusal carrying the sidecar's
/// text, not a host failure — the `is_error` flag has to cross the port.
#[tokio::test]
async fn an_ext_card_reports_the_sidecars_own_error_verdict() {
    let tmp = tempfile::tempdir().expect("tmp");
    let workspace = tmp.path().join("proj");
    std::fs::create_dir_all(&workspace).unwrap();
    let declared = ext_decl(
        "lookup",
        "Look one thing up.",
        json!({"type": "object", "properties": {"q": {"type": "string"}}}),
        true,
    );
    let bridge = Arc::new(FakeSidecar::default());
    bridge.set(FakeLive {
        served: vec!["lookup".to_owned()],
        decls: vec![declared.clone()],
        answer: ExtensionRuntimeCall {
            is_error: true,
            content: "sidecar said no".to_owned(),
        },
        failure: None,
    });

    let base = serve_responses(Vec::new()).await;
    let mut open_spec = spec(&base, &workspace);
    open_spec.extension_runtimes = vec![runtime_decl("alpha", vec![declared])];
    open_spec.extension_runtime = ExtensionRuntimePort::new(bridge.clone());

    let hub = hub_opening(tmp.path(), open_spec, PaneKit::shared());
    hub.open_runtime(OpenRuntimeRequest {
        root: workspace.to_string_lossy().into_owned(),
        ..OpenRuntimeRequest::default()
    })
    .expect("runtime opened");
    let card = hub
        .turn_controller(RuntimeId("r1".into()))
        .unwrap()
        .agent()
        .registry()
        .get("ext__alpha__lookup")
        .expect("the declaration was minted");
    let error = card
        .execute(&CallContext::new(), &json!({"q": "answer"}))
        .expect_err("the sidecar's verdict refuses");
    assert!(
        error
            .to_string()
            .contains("reported an error: sidecar said no"),
        "{error}"
    );
    assert_eq!(bridge.calls().len(), 1, "the call did reach the runtime");
}

/// TOOL-041's discovery half: a runtime that may activate tools its manifest
/// never described (Go `runtime.dynamicTools`) contributes the `connect_ext__`
/// card, and that card answers from the live handshake rather than from the
/// registration copy — which is how the model learns what a launch added.
#[tokio::test]
async fn the_discovery_card_answers_from_the_live_runtime() {
    let tmp = tempfile::tempdir().expect("tmp");
    let workspace = tmp.path().join("proj");
    std::fs::create_dir_all(&workspace).unwrap();
    let bridge = Arc::new(FakeSidecar::default());
    // Nothing was declared at registration; the running process advertises one.
    bridge.set(live_runtime(
        vec![ext_decl(
            "grab",
            "Grab a thing.",
            json!({"type": "object"}),
            false,
        )],
        "irrelevant",
    ));

    let base = serve_responses(Vec::new()).await;
    let mut open_spec = spec(&base, &workspace);
    open_spec.extension_runtimes = vec![ExtensionRuntimeDecl {
        plugin_id: "alpha".to_owned(),
        declarations: Vec::new(),
        dynamic_tools: true,
    }];
    open_spec.extension_runtime = ExtensionRuntimePort::new(bridge.clone());

    let hub = hub_opening(tmp.path(), open_spec, PaneKit::shared());
    hub.open_runtime(OpenRuntimeRequest {
        root: workspace.to_string_lossy().into_owned(),
        ..OpenRuntimeRequest::default()
    })
    .expect("runtime opened");
    let ctrl = hub
        .turn_controller(RuntimeId("r1".into()))
        .expect("turn controller");
    let registry = ctrl.agent().registry();
    let discovery = registry
        .get(&reasonix_tools::builtin::discovery_tool_name("alpha"))
        .expect("a dynamic runtime owes the discovery card");
    let output = discovery
        .execute(&CallContext::new(), &json!({}))
        .expect("the card readies the runtime");
    assert_eq!(bridge.readied(), vec!["alpha".to_owned()]);
    let advertised: Vec<serde_json::Value> =
        serde_json::from_str(&output).expect("the declared tools as JSON");
    assert_eq!(advertised.len(), 1);
    assert_eq!(advertised[0]["name"], "grab");
    assert_eq!(advertised[0]["inputSchema"], json!({"type": "object"}));
}

/// TOOL-041's inert halves: with declarations but no bridge, the catalog still
/// offers what the plugin declares and only the call refuses; with no installed
/// runtime at all, the opened registry is byte-for-byte the built-in surface.
#[tokio::test]
async fn an_unbound_extension_runtime_binds_no_dispatch() {
    let tmp = tempfile::tempdir().expect("tmp");
    let workspace = tmp.path().join("proj");
    std::fs::create_dir_all(&workspace).unwrap();
    let declared = ext_decl(
        "lookup",
        "Look one thing up.",
        json!({"type": "object", "properties": {"q": {"type": "string"}}}),
        true,
    );
    let base = serve_responses(Vec::new()).await;

    let mut bare = spec(&base, &workspace);
    let hub = hub_opening(tmp.path(), bare.clone(), PaneKit::shared());
    hub.open_runtime(OpenRuntimeRequest {
        root: workspace.to_string_lossy().into_owned(),
        ..OpenRuntimeRequest::default()
    })
    .expect("runtime opened");
    let without_runtimes = hub
        .turn_controller(RuntimeId("r1".into()))
        .unwrap()
        .agent()
        .registry()
        .names();
    assert!(
        !without_runtimes
            .iter()
            .any(|name| name.starts_with("ext__") || name.starts_with("connect_ext__")),
        "nothing is offered that nothing can run: {without_runtimes:?}"
    );

    bare.extension_runtimes = vec![runtime_decl("alpha", vec![declared])];
    let hub = hub_opening(tmp.path(), bare, PaneKit::shared());
    hub.open_runtime(OpenRuntimeRequest {
        root: workspace.to_string_lossy().into_owned(),
        ..OpenRuntimeRequest::default()
    })
    .expect("runtime opened");
    let ctrl = hub
        .turn_controller(RuntimeId("r1".into()))
        .expect("turn controller");
    let registry = ctrl.agent().registry();
    let mut offered = registry.names();
    assert!(
        offered.iter().any(|name| name == "ext__alpha__lookup"),
        "the declaration reaches the model"
    );
    let card = registry.get("ext__alpha__lookup").expect("the minted card");
    let error = card
        .execute(&CallContext::new(), &json!({"q": "answer"}))
        .expect_err("an unbound card cannot run");
    assert!(
        error
            .to_string()
            .contains("extension host seam is not bound for this session"),
        "{error}"
    );
    offered.retain(|name| !without_runtimes.contains(name));
    assert_eq!(offered, vec!["ext__alpha__lookup"]);
}
