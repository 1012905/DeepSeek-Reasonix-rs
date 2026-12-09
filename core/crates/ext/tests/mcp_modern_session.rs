//! Modern-era session behaviour: `server/discover` negotiation, capability
//! recording from a discovery result, the replacement-connection handshake,
//! and the multi-round input path (MCP-015).
//!
//! Oracle: `internal/ext/plugin/protocol_modern.go` (`probe`, `connect`,
//! `handshakeOn`, `callModern`, `answerInputRequests`); contract
//! `docs/contracts/mcp.md` §10.
//!
//! The transport is a scripted double: no subprocess, so the state machine and
//! every error identity are pinned without depending on a live server.

use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Mutex};

use serde_json::{Value, json};

use reasonix_ext::mcp::elicit::{Elicit, ElicitReply, ElicitRequest};
use reasonix_ext::mcp::lifecycle::{Spec, TransportKind};
use reasonix_ext::mcp::seam::{Transport, TransportError};
use reasonix_ext::mcp::session::{
    ProbeRecovery, Session, SessionError, TaskFollow, format_timeout,
};
use reasonix_ext::mcp::tasks::McpTask;
use reasonix_ext::mcp::version::{
    DISCOVER_METHOD, Era, MODERN_PROBE_WAIT_MS, MODERN_PROTOCOL_VERSION, OLDEST_PROTOCOL_VERSION,
    PROTOCOL_VERSION, TASKS_EXTENSION,
};

type Replies = VecDeque<Result<Value, TransportError>>;

#[derive(Default)]
struct Inner {
    calls: Vec<(String, Option<Value>)>,
    notifications: Vec<(String, Option<Value>)>,
    versions: Vec<String>,
    script: BTreeMap<String, Replies>,
}

struct Scripted {
    inner: Arc<Mutex<Inner>>,
    era: Era,
}

impl Scripted {
    fn new() -> Self {
        Self {
            inner: Arc::new(Mutex::new(Inner::default())),
            era: Era::legacy(),
        }
    }

    fn script(&self, method: &str, replies: Vec<Result<Value, TransportError>>) {
        self.inner
            .lock()
            .expect("scripted mutex")
            .script
            .insert(method.to_string(), replies.into());
    }

    fn calls(&self) -> Vec<(String, Option<Value>)> {
        self.inner.lock().expect("scripted mutex").calls.clone()
    }

    fn call_names(&self) -> Vec<String> {
        self.calls().into_iter().map(|(method, _)| method).collect()
    }

    fn notifications(&self) -> Vec<(String, Option<Value>)> {
        self.inner
            .lock()
            .expect("scripted mutex")
            .notifications
            .clone()
    }

    fn versions(&self) -> Vec<String> {
        self.inner.lock().expect("scripted mutex").versions.clone()
    }

    fn last_params(&self, method: &str) -> Option<Value> {
        self.calls()
            .into_iter()
            .rev()
            .find(|(name, _)| name == method)
            .and_then(|(_, params)| params)
    }
}

impl Transport for Scripted {
    fn call(&self, method: &str, params: Option<&Value>) -> Result<Value, TransportError> {
        let mut inner = self.inner.lock().expect("scripted mutex");
        inner.calls.push((method.to_string(), params.cloned()));
        match inner.script.get_mut(method) {
            Some(replies) => replies.pop_front().unwrap_or(Err(TransportError::NoReply)),
            None => Err(TransportError::NoReply),
        }
    }

    fn notify(&self, method: &str, params: Option<&Value>) -> Result<(), TransportError> {
        let mut inner = self.inner.lock().expect("scripted mutex");
        inner
            .notifications
            .push((method.to_string(), params.cloned()));
        Ok(())
    }

    fn era(&self) -> &Era {
        &self.era
    }
}

impl reasonix_ext::mcp::session::ProtocolVersioned for Scripted {
    fn set_protocol_version(&self, version: &str) {
        self.inner
            .lock()
            .expect("scripted mutex")
            .versions
            .push(version.to_string());
    }
}

struct RestartOnce {
    restarts: Mutex<Vec<()>>,
    fail: bool,
}

impl RestartOnce {
    fn new(fail: bool) -> Self {
        Self {
            restarts: Mutex::new(Vec::new()),
            fail,
        }
    }

    fn count(&self) -> usize {
        self.restarts.lock().expect("restart mutex").len()
    }
}

impl ProbeRecovery for RestartOnce {
    fn restart_after_unanswered_probe(&self) -> Result<(), TransportError> {
        self.restarts.lock().expect("restart mutex").push(());
        if self.fail {
            return Err(TransportError::Io("the child refused to restart".into()));
        }
        Ok(())
    }
}

struct Accepting {
    seen: Mutex<Vec<String>>,
}

impl Elicit for Accepting {
    fn elicit(
        &self,
        request: &ElicitRequest,
    ) -> Result<ElicitReply, reasonix_ext::mcp::elicit::ElicitStop> {
        self.seen
            .lock()
            .expect("elicit mutex")
            .push(request.message.clone());
        let mut values = BTreeMap::new();
        values.insert("name".to_string(), vec!["ada".to_string()]);
        Ok(ElicitReply {
            declined: false,
            action: "accept".to_string(),
            values,
        })
    }
}

struct Followed {
    calls: Mutex<Vec<String>>,
}

impl TaskFollow for Followed {
    fn follow(&self, task: &McpTask, _request: &Value) -> Result<Value, SessionError> {
        self.calls
            .lock()
            .expect("follow mutex")
            .push(task.task_id.clone());
        Ok(json!({"content": [{"type": "text", "text": "task done"}]}))
    }
}

fn spec(name: &str, workspace_root: &str) -> Spec {
    let mut spec = Spec::new(name);
    spec.transport = TransportKind::StreamableHttp.canonical().to_string();
    spec.workspace_root = workspace_root.to_string();
    spec
}

fn session(spec: Spec, transport: Arc<Scripted>) -> Session {
    Session::new(spec, Era::legacy(), transport)
}

fn discover_reply(versions: &[&str], capabilities: Value) -> Value {
    json!({
        "supportedVersions": versions,
        "capabilities": capabilities,
        "instructions": "  modern server  ",
    })
}

fn input_required(requests: Value, state: Option<&str>) -> Value {
    match state {
        Some(state) => json!({
            "resultType": "input_required",
            "inputRequests": requests,
            "requestState": state,
        }),
        None => json!({
            "resultType": "input_required",
            "inputRequests": requests,
        }),
    }
}

fn elicitation_request() -> Value {
    json!({
        "method": "elicitation/create",
        "params": {
            "message": "Who is this?",
            "requestedSchema": {
                "type": "object",
                "properties": {"name": {"type": "string"}},
                "required": ["name"]
            }
        }
    })
}

#[test]
fn modern_probe_negotiates_the_era_without_initialize() {
    let transport = Arc::new(Scripted::new());
    transport.script(
        DISCOVER_METHOD,
        vec![Ok(discover_reply(
            &["2027-01-01", MODERN_PROTOCOL_VERSION],
            json!({"tools": {}, "prompts": {}, "resources": {}}),
        ))],
    );
    let session = session(spec("demo", "/home/reasonix/project"), transport.clone());

    session
        .connect(TransportKind::StreamableHttp)
        .expect("modern connect");

    assert_eq!(session.era(), Era::modern(MODERN_PROTOCOL_VERSION));
    assert_eq!(transport.call_names(), vec![DISCOVER_METHOD.to_string()]);
    assert!(
        transport.notifications().is_empty(),
        "a modern connection opens no session, so nothing is initialized"
    );

    let params = transport
        .last_params(DISCOVER_METHOD)
        .expect("probe params");
    let meta = &params["_meta"];
    assert_eq!(
        meta["io.modelcontextprotocol/protocolVersion"],
        json!(MODERN_PROTOCOL_VERSION)
    );
    assert_eq!(
        meta["io.modelcontextprotocol/clientInfo"]["name"],
        json!("reasonix")
    );
    let capabilities = &meta["io.modelcontextprotocol/clientCapabilities"];
    assert!(capabilities["elicitation"]["form"].is_object());
    assert!(capabilities["extensions"][TASKS_EXTENSION].is_object());
    assert!(capabilities["roots"].is_object());

    // Capability presence, instructions trimming: Go `connect` after a probe.
    assert!(session.has_tools());
    assert!(session.has_prompts());
    assert!(session.has_resources());
    assert_eq!(session.instructions(), "modern server");
    assert!(
        !session.declares_tool_list_changed(),
        "a modern connect records no initialize-declared list_changed"
    );
}

#[test]
fn legacy_answer_falls_back_to_the_initialize_handshake() {
    let transport = Arc::new(Scripted::new());
    transport.script(DISCOVER_METHOD, vec![Ok(json!({"tools": []}))]);
    transport.script(
        "initialize",
        vec![Ok(json!({
            "protocolVersion": PROTOCOL_VERSION,
            "capabilities": {"tools": {"listChanged": true}}
        }))],
    );
    let session = session(spec("demo", ""), transport.clone());

    session
        .connect(TransportKind::StreamableHttp)
        .expect("legacy fallback");

    assert_eq!(session.era(), Era::legacy());
    assert_eq!(
        transport.call_names(),
        vec!["server/discover".to_string(), "initialize".to_string()]
    );
    let notifications = transport.notifications();
    assert_eq!(notifications.len(), 1);
    assert_eq!(notifications[0].0, "notifications/initialized");
    assert!(session.declares_tool_list_changed());
}

#[test]
fn unsupported_version_error_with_a_modern_list_stays_modern() {
    let transport = Arc::new(Scripted::new());
    transport.script(
        DISCOVER_METHOD,
        vec![Err(TransportError::Rpc(
            reasonix_ext::mcp::wire::RpcError {
                code: -32022,
                message: "unsupported".to_string(),
                data: Some(json!({"supported": [MODERN_PROTOCOL_VERSION]})),
            },
        ))],
    );
    let session = session(spec("demo", ""), transport.clone());

    session
        .connect(TransportKind::StreamableHttp)
        .expect("the answer names a revision both sides speak");

    assert_eq!(session.era(), Era::modern(MODERN_PROTOCOL_VERSION));
    assert_eq!(transport.call_names(), vec![DISCOVER_METHOD.to_string()]);
}

#[test]
fn implementation_defined_code_without_revisions_falls_back() {
    let transport = Arc::new(Scripted::new());
    transport.script(
        DISCOVER_METHOD,
        vec![Err(TransportError::Rpc(
            reasonix_ext::mcp::wire::RpcError {
                code: -32020,
                message: "header mismatch".to_string(),
                data: None,
            },
        ))],
    );
    transport.script(
        "initialize",
        vec![Ok(json!({"protocolVersion": PROTOCOL_VERSION}))],
    );
    let session = session(spec("demo", ""), transport.clone());

    session
        .connect(TransportKind::StreamableHttp)
        .expect("fallback handshake");

    assert_eq!(session.era(), Era::legacy());
    assert_eq!(
        transport.call_names(),
        vec!["server/discover".to_string(), "initialize".to_string()]
    );
}

#[test]
fn unanswered_probe_restarts_the_child_then_initializes() {
    let transport = Arc::new(Scripted::new());
    transport.script(
        "initialize",
        vec![Ok(json!({"protocolVersion": PROTOCOL_VERSION}))],
    );
    let recovery = Arc::new(RestartOnce::new(false));
    let session =
        session(spec("demo", ""), transport.clone()).with_probe_recovery(recovery.clone());

    session
        .connect(TransportKind::Stdio)
        .expect("restart then handshake");

    assert_eq!(recovery.count(), 1, "the child is restarted exactly once");
    assert_eq!(session.era(), Era::legacy());
    assert_eq!(
        transport.call_names(),
        vec!["server/discover".to_string(), "initialize".to_string()]
    );
}

#[test]
fn unanswered_probe_without_recovery_still_initializes() {
    let transport = Arc::new(Scripted::new());
    transport.script(
        "initialize",
        vec![Ok(json!({"protocolVersion": PROTOCOL_VERSION}))],
    );
    let session = session(spec("demo", ""), transport.clone());

    session
        .connect(TransportKind::Stdio)
        .expect("the handshake is not skipped when no restart seam is attached");

    assert_eq!(
        transport.call_names(),
        vec!["server/discover".to_string(), "initialize".to_string()]
    );
}

#[test]
fn a_restart_that_fails_stops_the_connect() {
    let transport = Arc::new(Scripted::new());
    transport.script(
        "initialize",
        vec![Ok(json!({"protocolVersion": PROTOCOL_VERSION}))],
    );
    let recovery = Arc::new(RestartOnce::new(true));
    let session =
        session(spec("demo", ""), transport.clone()).with_probe_recovery(recovery.clone());

    let err = session
        .connect(TransportKind::Stdio)
        .expect_err("a child that cannot be restarted fails the connect");
    assert_eq!(
        err.to_string(),
        "plugin \"demo\": restart after unanswered server/discover: the child refused to restart"
    );
    assert_eq!(recovery.count(), 1);
    assert_eq!(transport.call_names(), vec!["server/discover".to_string()]);
}

#[test]
fn sse_never_probes_an_era() {
    let transport = Arc::new(Scripted::new());
    transport.script(
        "initialize",
        vec![Ok(json!({"protocolVersion": PROTOCOL_VERSION}))],
    );
    let session = session(spec("demo", ""), transport.clone());

    session.connect(TransportKind::Sse).expect("legacy only");

    assert_eq!(session.era(), Era::legacy());
    assert_eq!(transport.call_names(), vec!["initialize".to_string()]);
}

#[test]
fn a_modern_server_sharing_no_revision_fails_with_the_plugin_prefix() {
    let transport = Arc::new(Scripted::new());
    transport.script(
        DISCOVER_METHOD,
        vec![Ok(discover_reply(&["2027-01-01"], json!({})))],
    );
    let session = session(spec("demo", ""), transport.clone());

    let err = session
        .connect(TransportKind::StreamableHttp)
        .expect_err("no shared revision");
    assert_eq!(
        err.to_string(),
        "plugin \"demo\": MCP server chose a protocol version this client does not support \
         (2027-01-01)"
    );
    assert!(
        transport.notifications().is_empty(),
        "falling back would speak a protocol the server said it does not"
    );
}

#[test]
fn an_oldest_only_discovery_still_runs_the_handshake() {
    let transport = Arc::new(Scripted::new());
    transport.script(
        DISCOVER_METHOD,
        vec![Ok(discover_reply(&[OLDEST_PROTOCOL_VERSION], json!({})))],
    );
    transport.script(
        "initialize",
        vec![Ok(json!({"protocolVersion": OLDEST_PROTOCOL_VERSION}))],
    );
    let session = session(spec("demo", ""), transport.clone());

    session
        .connect(TransportKind::StreamableHttp)
        .expect("legacy revision served");

    assert_eq!(session.era(), Era::legacy());
    assert_eq!(
        transport.call_names(),
        vec!["server/discover".to_string(), "initialize".to_string()]
    );
}

#[test]
fn modern_dispatch_states_the_era_on_every_request() {
    let transport = Arc::new(Scripted::new());
    transport.script("ping", vec![Ok(json!({}))]);
    let session = Session::new(
        spec("demo", "/home/reasonix/project"),
        Era::modern(MODERN_PROTOCOL_VERSION),
        transport.clone(),
    );

    let result = session
        .call("ping", Some(json!({"data": 1})), None)
        .expect("modern ping");

    assert_eq!(result, json!({}));
    let params = transport.last_params("ping").expect("params");
    assert_eq!(params["data"], json!(1));
    assert_eq!(
        params["_meta"]["io.modelcontextprotocol/protocolVersion"],
        json!(MODERN_PROTOCOL_VERSION)
    );
    assert_eq!(
        transport.versions(),
        Vec::<String>::new(),
        "a modern request opens no session"
    );
}

#[test]
fn input_round_answers_roots_and_the_form_then_replays() {
    let transport = Arc::new(Scripted::new());
    transport.script(
        "tools/call",
        vec![
            Ok(input_required(
                json!({
                    "r1": {"method": "roots/list"},
                    "e1": elicitation_request(),
                }),
                Some("state-1"),
            )),
            Ok(json!({"content": [{"type": "text", "text": "done"}]})),
        ],
    );
    let elicitor = Arc::new(Accepting {
        seen: Mutex::new(Vec::new()),
    });
    let session = Session::new(
        spec("demo", "/home/reasonix/project"),
        Era::modern(MODERN_PROTOCOL_VERSION),
        transport.clone(),
    )
    .with_elicit(elicitor.clone());

    let result = session
        .call(
            "tools/call",
            Some(json!({"name": "raw-a", "arguments": {}})),
            None,
        )
        .expect("two rounds converge");

    assert_eq!(result["content"][0]["text"], json!("done"));
    assert_eq!(transport.call_names(), vec!["tools/call", "tools/call"]);

    let replay = transport.last_params("tools/call").expect("replay params");
    assert_eq!(replay["requestState"], json!("state-1"));
    let responses = &replay["inputResponses"];
    let roots = &responses["r1"]["roots"];
    assert!(roots.is_array(), "the workspace root is answered locally");
    assert!(!roots.as_array().expect("roots").is_empty());
    assert_eq!(responses["e1"]["action"], json!("accept"));
    assert_eq!(responses["e1"]["content"]["name"], json!("ada"));
    assert_eq!(
        elicitor.seen.lock().expect("elicit mutex").len(),
        1,
        "the form reached the host once"
    );

    // The first round echoes the caller's params untouched plus the era meta.
    let first = transport.calls()[0].1.clone().expect("first params");
    assert!(first.get("inputResponses").is_none());
    assert_eq!(first["arguments"], json!({}));
}

#[test]
fn an_input_round_the_client_cannot_answer_is_a_typed_error() {
    let transport = Arc::new(Scripted::new());
    transport.script(
        "tools/call",
        vec![Ok(input_required(
            json!({"s1": {"method": "sampling/createMessage"}}),
            None,
        ))],
    );
    let session = Session::new(
        spec("demo", ""),
        Era::modern(MODERN_PROTOCOL_VERSION),
        transport.clone(),
    );

    let err = session
        .call("tools/call", Some(json!({"name": "raw-a"})), None)
        .expect_err("sampling is a capability this client never declared");
    assert_eq!(
        err.to_string(),
        "plugin \"demo\": tools/call: MCP server needs input this client does not provide: \
         sampling/createMessage"
    );
}

#[test]
fn an_round_over_the_bounds_names_the_request_count() {
    let transport = Arc::new(Scripted::new());
    let mut requests = serde_json::Map::new();
    for index in 0..17 {
        requests.insert(format!("r{index}"), json!({"method": "roots/list"}));
    }
    transport.script(
        "tools/call",
        vec![Ok(input_required(Value::Object(requests), None))],
    );
    let session = Session::new(
        spec("demo", ""),
        Era::modern(MODERN_PROTOCOL_VERSION),
        transport.clone(),
    );

    let err = session
        .call("tools/call", Some(json!({"name": "raw-a"})), None)
        .expect_err("seventeen requests is over the bound");
    assert_eq!(
        err.to_string(),
        "plugin \"demo\": tools/call asked for 17 inputs with no of state: MCP input round \
         over this client's bounds"
    );
    assert_eq!(transport.call_names(), vec!["tools/call"]);
}

#[test]
fn a_round_with_too_much_request_state_names_the_size() {
    let transport = Arc::new(Scripted::new());
    let state = "s".repeat((1 << 20) + 1);
    transport.script(
        "tools/call",
        vec![Ok(input_required(
            json!({"r1": {"method": "roots/list"}}),
            Some(&state),
        ))],
    );
    let session = Session::new(
        spec("demo", ""),
        Era::modern(MODERN_PROTOCOL_VERSION),
        transport.clone(),
    );

    let err = session
        .call("tools/call", Some(json!({"name": "raw-a"})), None)
        .expect_err("state over one mebibyte");
    assert_eq!(
        err.to_string(),
        "plugin \"demo\": tools/call asked for 1 inputs with 1048577 bytes of state: MCP \
         input round over this client's bounds"
    );
}

#[test]
fn the_round_bound_is_four() {
    let transport = Arc::new(Scripted::new());
    let mut replies = Vec::new();
    for _ in 0..4 {
        replies.push(Ok(input_required(
            json!({"r1": {"method": "roots/list"}}),
            None,
        )));
    }
    transport.script("tools/call", replies);
    let session = Session::new(
        spec("demo", ""),
        Era::modern(MODERN_PROTOCOL_VERSION),
        transport.clone(),
    );

    let err = session
        .call("tools/call", Some(json!({"name": "raw-a"})), None)
        .expect_err("a server that keeps asking is not converging");
    assert_eq!(
        err.to_string(),
        "plugin \"demo\": tools/call still needed input after 4 rounds"
    );
    assert_eq!(transport.call_names().len(), 4);
}

#[test]
fn a_plain_result_is_returned_after_one_call() {
    let transport = Arc::new(Scripted::new());
    transport.script("tools/list", vec![Ok(json!({"tools": [{"name": "echo"}]}))]);
    let session = Session::new(
        spec("demo", ""),
        Era::modern(MODERN_PROTOCOL_VERSION),
        transport.clone(),
    );

    let result = session
        .call("tools/list", None, None)
        .expect("a result without a resultType is the value");

    assert_eq!(result["tools"][0]["name"], json!("echo"));
    assert_eq!(transport.call_names(), vec!["tools/list"]);
}

#[test]
fn a_tool_call_that_becomes_a_task_hands_off_to_the_driver() {
    let transport = Arc::new(Scripted::new());
    transport.script(
        "tools/call",
        vec![Ok(json!({
            "resultType": "task",
            "taskId": "t-1",
            "status": "working",
            "pollIntervalMs": 1000,
        }))],
    );
    let follower = Arc::new(Followed {
        calls: Mutex::new(Vec::new()),
    });
    let session = Session::new(
        spec("demo", ""),
        Era::modern(MODERN_PROTOCOL_VERSION),
        transport.clone(),
    )
    .with_task_follow(follower.clone());

    let result = session
        .call("tools/call", Some(json!({"name": "raw-a"})), None)
        .expect("the driver supplies the value");

    assert_eq!(result["content"][0]["text"], json!("task done"));
    assert_eq!(
        follower.calls.lock().expect("follow mutex").as_slice(),
        ["t-1".to_string()]
    );
}

#[test]
fn a_task_without_a_driver_is_a_typed_error() {
    let transport = Arc::new(Scripted::new());
    transport.script(
        "tools/call",
        vec![Ok(json!({
            "resultType": "task",
            "taskId": "t-2",
            "status": "working",
        }))],
    );
    let session = Session::new(
        spec("demo", ""),
        Era::modern(MODERN_PROTOCOL_VERSION),
        transport.clone(),
    );

    let err = session
        .call("tools/call", Some(json!({"name": "raw-a"})), None)
        .expect_err("a task body is not a tool result");
    assert_eq!(
        err.to_string(),
        "MCP task \"t-2\" needs the task driver, which this host has not wired"
    );
    assert_eq!(transport.call_names(), vec!["tools/call"]);
}

#[test]
fn a_task_not_from_tools_call_is_left_to_the_caller() {
    let transport = Arc::new(Scripted::new());
    transport.script(
        "tasks/get",
        vec![Ok(
            json!({"resultType": "task", "taskId": "t-3", "status": "working"}),
        )],
    );
    let session = Session::new(
        spec("demo", ""),
        Era::modern(MODERN_PROTOCOL_VERSION),
        transport.clone(),
    );

    let result = session
        .call("tasks/get", Some(json!({"taskId": "t-3"})), None)
        .expect("polling a task returns its body");

    assert_eq!(result["status"], json!("working"));
}

#[test]
fn a_modern_replacement_connection_needs_no_handshake() {
    let original = Arc::new(Scripted::new());
    let session = Session::new(
        spec("demo", ""),
        Era::modern(MODERN_PROTOCOL_VERSION),
        original.clone(),
    );
    let replacement = Arc::new(Scripted::new());

    session
        .handshake_on(replacement.as_ref(), None)
        .expect("nothing to send");

    assert!(
        replacement.calls().is_empty(),
        "a modern server has no session to open"
    );
    assert!(
        replacement.notifications().is_empty(),
        "and no initialized notification to send"
    );
    assert!(
        original.calls().is_empty(),
        "the handshake ran on the replacement, never the original"
    );
}

#[test]
fn a_legacy_replacement_connection_runs_the_handshake_on_it() {
    let session = Session::new(spec("demo", ""), Era::legacy(), Arc::new(Scripted::new()));
    let replacement = Arc::new(Scripted::new());
    replacement.script(
        "initialize",
        vec![Ok(json!({"protocolVersion": PROTOCOL_VERSION}))],
    );

    session
        .handshake_on(replacement.as_ref(), Some(replacement.as_ref()))
        .expect("replacement handshake");

    assert_eq!(replacement.call_names(), vec!["initialize".to_string()]);
    assert_eq!(
        replacement.versions(),
        vec![String::new(), PROTOCOL_VERSION.to_string()],
        "the replacement's own header seam is what moves"
    );
    let notifications = replacement.notifications();
    assert_eq!(notifications.len(), 1);
    assert_eq!(notifications[0].0, "notifications/initialized");
}

#[test]
fn the_probe_budget_is_the_declared_constant() {
    // The transport owns the wall clock; the session declares the budget the
    // seam applies (Go `modernProbeWait`).
    assert_eq!(MODERN_PROBE_WAIT_MS, 3_000);
    assert_eq!(format_timeout(std::time::Duration::from_secs(300)), "300s");
}
