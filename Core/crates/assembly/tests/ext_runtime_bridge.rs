//! TOOL-041 at the composition root: the bridge is the only object that turns an
//! installed plugin package into the answers an `ext__` card needs, so every claim
//! here is read off a real sidecar process — the launch, the handshake's activated
//! set, the call's own bytes, and the package identity a retired runtime loses.
//!
//! The peer is this test binary re-executed with the helper marker set, the same
//! hermetic pattern `Core/crates/ext/tests/support` uses for its own sidecar suite.

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde_json::{Value, json};

use reasonix_assembly::emit::turn_emit_pipeline;
use reasonix_assembly::ext_runtime::ExtensionRuntimeBridge;
use reasonix_ext::lifecycle::SessionContext;
use reasonix_session::hub::{
    Hub, HubOptions, HubPaths, RuntimeKit, RuntimeKitFactory, RuntimeSpec,
};
use reasonix_session::model::{OpenRuntimeRequest, RuntimeId};
use reasonix_session::seams::ExtensionRuntimeFailure;

const ENV_PROTOCOL: &str = "REASONIX_HELPER_PROTOCOL";
const ENV_INIT: &str = "REASONIX_HELPER_INIT";

/// Real panes, so a turn runs the way the desktop's does.
struct RealKit;

impl RuntimeKitFactory for RealKit {
    fn kit(&self) -> RuntimeKit {
        let broadcaster = Arc::new(reasonix_serve::broadcaster::Broadcaster::new());
        RuntimeKit {
            sink: turn_emit_pipeline(broadcaster.clone(), false),
            broadcaster,
            approval: None,
        }
    }
}

/// Turns this binary into the peer; the manifest names both the marker and the
/// `--exact` target. `--nocapture` is load-bearing: the harness buffers stdout,
/// which would hold the protocol frames until the process exits.
fn peer_args() -> Vec<String> {
    vec![
        "ext_sidecar_peer".to_string(),
        "--exact".to_string(),
        "--nocapture".to_string(),
    ]
}

fn peer_exe() -> PathBuf {
    std::env::current_exe().expect("test binary path")
}

fn session(home: &Path) -> SessionContext {
    SessionContext {
        session_id: "bridge-test".into(),
        workspace_root: home.display().to_string(),
        generation: 1,
        epoch: String::new(),
    }
}

/// Installs one package, registered so enumeration reads it, with the given
/// runtime block and enabled state.
fn install(home: &Path, name: &str, runtime: Value, enabled: bool) {
    let root = home.join("plugins").join(name);
    std::fs::create_dir_all(&root).expect("package root");
    let manifest = json!({
        "apiVersion": "reasonix.io/plugin/v2",
        "name": name,
        "version": "1.0.0",
        "runtime": runtime,
    });
    std::fs::write(
        root.join("reasonix-plugin.json"),
        serde_json::to_vec_pretty(&manifest).expect("manifest json"),
    )
    .expect("write manifest");
    write_state(home, name, enabled);
}

fn write_state(home: &Path, name: &str, enabled: bool) {
    let state_path = home.join("plugin-packages.json");
    let mut state: Value = std::fs::read(&state_path)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_else(|| json!({"version": 1, "plugins": []}));
    let plugins = state["plugins"].as_array_mut().expect("plugins array");
    plugins.retain(|entry| entry["name"] != json!(name));
    plugins.push(json!({
        "name": name,
        "root": format!("plugins/{name}"),
        "version": "1.0.0",
        "enabled": enabled
    }));
    std::fs::write(
        &state_path,
        serde_json::to_vec_pretty(&state).expect("state json"),
    )
    .expect("write state");
}

fn home_dir(label: &str) -> tempfile::TempDir {
    let home = tempfile::tempdir().unwrap_or_else(|err| panic!("temp home for {label}: {err}"));
    std::fs::create_dir_all(home.path().join("plugins")).expect("plugins dir");
    home
}

/// A runtime block that re-executes this binary as the peer, declaring `tools`
/// and answering its handshake with `init`.
fn peer_runtime(tools: Value, init: &str, dynamic: bool) -> Value {
    let mut env = BTreeMap::new();
    env.insert(ENV_PROTOCOL.to_string(), json!("sidecar"));
    env.insert(ENV_INIT.to_string(), json!(init));
    json!({
        "command": peer_exe().display().to_string(),
        "args": peer_args(),
        "env": env,
        "capabilities": ["tools"],
        "dynamicTools": dynamic,
        "tools": tools,
    })
}

/// The manifest's own tool declaration shape, schema included: those bytes are
/// what a registered card's contract digest is rechecked against.
fn manifest_tool(name: &str, description: &str, read_only: bool) -> Value {
    json!({
        "name": name,
        "description": description,
        "inputSchema": {"type": "object", "properties": {"q": {"type": "string"}}},
        "readOnly": read_only,
    })
}

fn peer_tools() -> Value {
    json!([
        manifest_tool("lookup", "Look one thing up.", true),
        manifest_tool("fail", "Refuse on purpose.", false),
        manifest_tool("extra", "Declared, never activated.", true),
    ])
}

fn init_with(body: &str) -> String {
    format!(
        r#"{{"protocolVersion":"2","name":"alpha","version":"1.0.0","stateSchemaVersion":0{body}}}"#
    )
}

/// A bridge over one installed peer package: `lookup` and `fail` are activated,
/// `extra` is declared but never activated.
fn peer_bridge(label: &str) -> (tempfile::TempDir, Arc<ExtensionRuntimeBridge>) {
    let home = home_dir(label);
    let init = init_with(r#","tools":["lookup","fail"]"#);
    install(
        home.path(),
        "alpha",
        peer_runtime(peer_tools(), &init, false),
        true,
    );
    let bridge = Arc::new(ExtensionRuntimeBridge::new(
        home.path().to_path_buf(),
        session(home.path()),
    ));
    (home, bridge)
}

fn declared_names(bridge: &ExtensionRuntimeBridge) -> Vec<String> {
    bridge
        .declarations()
        .into_iter()
        .flat_map(|runtime| runtime.declarations.into_iter().map(|decl| decl.name))
        .collect()
}

#[tokio::test]
async fn the_bridges_declarations_come_from_the_manifest_contract() {
    let home = home_dir("declarations");
    let tools = json!([
        manifest_tool("lookup", "Look one thing up.", true),
        json!({"name": "plain", "description": "No schema at all."}),
    ]);
    // Nothing is launched to read the manifest, so an unrunnable command is
    // exactly as good as a real one here.
    let runtime = json!({
        "command": "no-such-sidecar-binary",
        "args": [],
        "capabilities": ["tools"],
        "tools": tools,
    });
    install(home.path(), "alpha", runtime, true);
    install(
        home.path(),
        "beta",
        json!({"command": "no-such-sidecar-binary", "args": []}),
        false,
    );
    install(home.path(), "gamma", Value::Null, true);

    let bridge = ExtensionRuntimeBridge::new(home.path().to_path_buf(), session(home.path()));
    let runtimes = bridge.declarations();
    assert_eq!(
        runtimes.len(),
        1,
        "only an enabled package with a runtime block is a launch candidate"
    );
    assert_eq!(runtimes[0].plugin_id, "alpha");
    assert!(!runtimes[0].dynamic_tools);
    assert_eq!(runtimes[0].declarations.len(), 2);
    let lookup = &runtimes[0].declarations[0];
    assert_eq!(lookup.name, "lookup");
    assert_eq!(lookup.description, "Look one thing up.");
    assert!(lookup.read_only);
    assert_eq!(
        lookup.input_schema,
        json!({"type": "object", "properties": {"q": {"type": "string"}}}),
        "the manifest's schema reaches the card, or the digest hashes a hole"
    );
    assert_eq!(runtimes[0].declarations[1].input_schema, Value::Null);
}

#[tokio::test]
async fn a_live_sidecar_answers_the_bridges_call() {
    let (_home, bridge) = peer_bridge("live");
    let dispatch = bridge.port().get().expect("the bridge is the port");

    // Cold: the whole manifest list is what the model has been shown.
    assert_eq!(declared_names(&bridge), ["lookup", "fail", "extra"]);

    let answer = dispatch
        .call_tool("alpha", "lookup", &json!({"q": "answer"}))
        .expect("the sidecar answers");
    assert!(!answer.is_error);
    assert_eq!(answer.content, r#"lookup:{"q":"answer"}"#);

    // Live, the offer is what the handshake activated, so a declared tool the
    // runtime never registered stops being reachable (Go's live loop).
    assert_eq!(declared_names(&bridge), ["lookup", "fail"]);
    assert!(dispatch.serves_tool("alpha", "lookup"));
    assert!(
        !dispatch.serves_tool("alpha", "extra"),
        "an unactivated tool is not served"
    );
    let unserved = dispatch
        .call_tool("alpha", "extra", &json!({}))
        .expect_err("the runtime does not activate it");
    assert_eq!(
        unserved,
        ExtensionRuntimeFailure::NotServed {
            plugin: "alpha".into(),
            tool: "extra".into(),
        }
    );
    assert!(
        unserved
            .to_string()
            .starts_with("extension.tool_not_served"),
        "{unserved}"
    );

    // The sidecar's own verdict crosses as a verdict, not as a host failure.
    let refused = dispatch
        .call_tool("alpha", "fail", &json!({}))
        .expect("the call ran");
    assert!(refused.is_error, "{refused:?}");
    assert_eq!(refused.content, "the tool refused");

    // The live declarations stay the manifest's, unfiltered and schema and all:
    // a card minted from the same manifest can never disagree with them.
    let live = dispatch.declared_tools("alpha");
    assert_eq!(live.len(), 3);
    assert_eq!(
        live[0].input_schema,
        json!({"type": "object", "properties": {"q": {"type": "string"}}})
    );
}

#[tokio::test]
async fn a_changed_package_refuses_the_call_it_was_minted_from() {
    let (home, bridge) = peer_bridge("identity");
    let dispatch = bridge.port().get().expect("the bridge is the port");
    dispatch
        .call_tool("alpha", "lookup", &json!({"q": "first"}))
        .expect("the first call launches the sidecar");

    // Go `validateLiveCall`: a call runs only against the package its sidecar was
    // launched from, so a moved contract stops the call rather than running a
    // binary nobody described.
    let moved = json!({
        "apiVersion": "reasonix.io/plugin/v2",
        "name": "alpha",
        "version": "1.0.1",
        "runtime": peer_runtime(peer_tools(), &init_with(r#","tools":["lookup","fail"]"#), false),
    });
    std::fs::write(
        home.path()
            .join("plugins")
            .join("alpha")
            .join("reasonix-plugin.json"),
        serde_json::to_vec_pretty(&moved).expect("rewritten json"),
    )
    .expect("rewrite the manifest");
    let changed = dispatch
        .call_tool("alpha", "lookup", &json!({"q": "second"}))
        .expect_err("the package moved under the sidecar");
    assert_eq!(
        changed,
        ExtensionRuntimeFailure::PackageChanged {
            plugin: "alpha".into()
        }
    );

    // The mismatched sidecar is retired, so the next call answers from the current
    // installed state — and disabling the package makes that "none".
    write_state(home.path(), "alpha", false);
    let stopped = dispatch
        .call_tool("alpha", "lookup", &json!({"q": "third"}))
        .expect_err("no runtime is installed any more");
    assert_eq!(
        stopped,
        ExtensionRuntimeFailure::NotRunning {
            plugin: "alpha".into()
        }
    );
    assert!(dispatch.declared_tools("alpha").is_empty());
}

#[tokio::test]
async fn a_dynamic_runtime_offers_what_its_handshake_described() {
    let home = home_dir("dynamic");
    // The manifest describes no tools at all: a dynamic runtime's tools are the
    // ones it says it activated, and the client held each spec to the declaration
    // rules, so these bytes are the only contract there is.
    let init = init_with(
        r#","tools":["grab"],"toolSpecs":[{"name":"grab","description":"Grab a thing.","inputSchema":{"type":"object","properties":{"id":{"type":"string"}}},"readOnly":true}]"#,
    );
    install(
        home.path(),
        "alpha",
        peer_runtime(json!([]), &init, true),
        true,
    );
    let bridge = ExtensionRuntimeBridge::new(home.path().to_path_buf(), session(home.path()));
    let dispatch = bridge.port().get().expect("the bridge is the port");

    let ready = dispatch
        .ensure_ready("alpha")
        .expect("the handshake names the activated tool");
    assert_eq!(ready.len(), 1);
    assert_eq!(ready[0].name, "grab");
    assert_eq!(ready[0].description, "Grab a thing.");
    assert!(ready[0].read_only);
    assert_eq!(
        ready[0].input_schema,
        json!({"type": "object", "properties": {"id": {"type": "string"}}}),
        "the handshake's raw schema reaches the card as JSON, not as text"
    );

    let answer = dispatch
        .call_tool("alpha", "grab", &json!({"id": "x"}))
        .expect("a tool the handshake described is callable");
    assert_eq!(answer.content, r#"grab:{"id":"x"}"#);

    let runtimes = bridge.declarations();
    assert!(runtimes[0].dynamic_tools, "the discovery card is owed");
    assert_eq!(
        runtimes[0]
            .declarations
            .iter()
            .map(|decl| decl.name.clone())
            .collect::<Vec<_>>(),
        ["grab"],
        "a live dynamic runtime offers its specs"
    );
}

#[tokio::test]
async fn an_unlaunchable_runtime_is_the_ports_unavailable_identity() {
    let home = home_dir("unlaunchable");
    install(
        home.path(),
        "alpha",
        json!({
            "command": "no-such-sidecar-binary",
            "args": [],
            "capabilities": ["tools"],
            "tools": [manifest_tool("lookup", "Look one thing up.", true)],
        }),
        true,
    );
    let bridge = ExtensionRuntimeBridge::new(home.path().to_path_buf(), session(home.path()));
    let dispatch = bridge.port().get().expect("the bridge is the port");

    let missing = dispatch
        .call_tool("nobody", "lookup", &json!({}))
        .expect_err("no installed package answers that id");
    assert_eq!(
        missing,
        ExtensionRuntimeFailure::NotRunning {
            plugin: "nobody".into()
        }
    );

    let unlaunchable = dispatch
        .call_tool("alpha", "lookup", &json!({}))
        .expect_err("the command will not exec");
    match &unlaunchable {
        ExtensionRuntimeFailure::Unavailable { plugin, detail } => {
            assert_eq!(plugin, "alpha");
            assert!(!detail.is_empty(), "the spawner's own reason travels");
        }
        other => panic!("expected an unavailable failure, got {other:?}"),
    }
    assert!(
        unlaunchable
            .to_string()
            .starts_with("extension.call_unavailable"),
        "{unlaunchable}"
    );
    // A runtime that will not start is still what the model was told exists, and
    // no process was left behind by the failed launch.
    assert_eq!(declared_names(&bridge), ["lookup"]);
    assert!(bridge.port().get().is_some());
}

#[tokio::test]
async fn the_host_publishes_the_installed_runtimes_on_the_spec_it_resolves() {
    use reasonix_session::seams::ProviderSpecResolver;

    let (home, bridge) = peer_bridge("publish");
    let cwd = home.path().join("ws");
    std::fs::create_dir_all(&cwd).expect("workspace");
    let resolver = reasonix_assembly::host::HostProviderSpec::new(
        cwd.clone(),
        cwd.to_string_lossy().into_owned(),
        None,
        Some(bridge.clone()),
        reasonix_session::seams::JobTablePort::default(),
        Arc::new(reasonix_session::delegation::SubagentRunTable::default()),
    );
    let spec = resolver
        .runtime_spec("")
        .expect("an empty config still resolves a spec");

    assert_eq!(
        spec.extension_runtimes,
        bridge.declarations(),
        "the spec carries what the installed state declares"
    );
    assert!(
        spec.extension_runtime.get().is_some(),
        "and the authority to run it"
    );
    assert_eq!(spec.workspace_root, cwd.to_string_lossy());
}

/// TOOL-041's final boundary: the hub opens with the bridge published on its
/// spec, the model's tool call runs the minted `ext__` card, and a real sidecar
/// process answers into the transcript. Once that runtime is live, the manifest's
/// own wording is no longer the whole contract — the handshake described the same
/// name differently — so the next call from the same card carries the recheck's
/// refusal instead of a second answer. Both reference behaviors, over a wire.
#[tokio::test]
async fn a_turn_runs_an_ext_card_on_the_installed_sidecar() {
    let home = home_dir("turn");
    // A dynamic runtime that re-describes a manifest tool at its handshake: the
    // reachable contract disagreement, since nothing cross-checks the two lists.
    let init = init_with(
        r#","tools":["lookup"],"toolSpecs":[{"name":"lookup","description":"Now the runtime's own wording.","inputSchema":{"type":"object","properties":{"q":{"type":"string"}}},"readOnly":true}]"#,
    );
    install(
        home.path(),
        "alpha",
        peer_runtime(
            json!([manifest_tool("lookup", "Look one thing up.", true)]),
            &init,
            true,
        ),
        true,
    );
    let bridge = Arc::new(ExtensionRuntimeBridge::new(
        home.path().to_path_buf(),
        session(home.path()),
    ));
    let workspace = home.path().join("ws");
    std::fs::create_dir_all(&workspace).expect("workspace");
    let state_root = home.path().join("state");
    std::fs::create_dir_all(&state_root).expect("state root");

    let relay = reasonix_testkit::relay::scripted(vec![
        chunked_sse(&[
            &tool_call_frame(0, "call_1", "ext__alpha__lookup", r#"{"q":"answer"}"#),
            &usage_frame(20, 15, "tool_calls"),
            "[DONE]",
        ]),
        chunked_sse(&[&text_frame("asked."), &usage_frame(40, 6, "stop"), "[DONE]"]),
        chunked_sse(&[
            &tool_call_frame(0, "call_2", "ext__alpha__lookup", r#"{"q":"again"}"#),
            &usage_frame(60, 15, "tool_calls"),
            "[DONE]",
        ]),
        chunked_sse(&[
            &text_frame("it refused."),
            &usage_frame(80, 6, "stop"),
            "[DONE]",
        ]),
    ])
    .await;
    let spec = RuntimeSpec {
        endpoint: relay.base.clone(),
        api_key: "k".to_owned(),
        model: "m".to_owned(),
        system_prompt: "You are the bridge kernel.".to_owned(),
        workspace_root: workspace.to_string_lossy().into_owned(),
        extension_runtimes: bridge.declarations(),
        extension_runtime: bridge.port(),
        ..RuntimeSpec::default()
    };
    let hub = Arc::new(Hub::with_options(
        HubPaths {
            state_root: state_root.clone(),
        },
        HubOptions {
            spec,
            kit: Arc::new(RealKit),
            extension_surfaces: None,
            legacy_migration: None,
            legacy_listings: None,
        },
    ));
    hub.open_runtime(OpenRuntimeRequest {
        root: workspace.to_string_lossy().into_owned(),
        ..OpenRuntimeRequest::default()
    })
    .expect("runtime opened");
    let ctrl = hub
        .turn_controller(RuntimeId("r1".into()))
        .expect("turn controller");

    let receipt = ctrl.submit("look it up").await.expect("turn admitted");
    assert!(receipt.error.is_none(), "{receipt:?}");
    let first = tool_contents_of(&ctrl);
    assert_eq!(
        first[0].trim(),
        r#"lookup:{"q":"answer"}"#,
        "the sidecar's answer is the tool result the model reads: {first:?}"
    );

    let receipt = ctrl.submit("ask again").await.expect("turn admitted");
    assert!(receipt.error.is_none(), "{receipt:?}");
    let second = tool_contents_of(&ctrl);
    assert!(
        second[1].contains("Tool contract changed before dispatch"),
        "the recheck answers at the model-visible boundary: {second:?}"
    );
    assert!(
        !second[1].contains(r#"lookup:{"q":"again"}"#),
        "the moved contract never reached the transport: {second:?}"
    );
}

fn tool_contents_of(ctrl: &reasonix_session::turns::TurnController) -> Vec<String> {
    ctrl.session()
        .snapshot()
        .into_iter()
        .filter(|message| message.role.as_str() == "tool")
        .map(|message| message.content)
        .collect()
}

/// HTTP/1.1 chunked SSE response around the given data frames.
fn chunked_sse(frames: &[&str]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(
        b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\n\r\n",
    );
    for frame in frames {
        let line = format!("data: {frame}\n\n");
        out.extend_from_slice(format!("{:x}\r\n", line.len()).as_bytes());
        out.extend_from_slice(line.as_bytes());
        out.extend_from_slice(b"\r\n");
    }
    out.extend_from_slice(b"0\r\n\r\n");
    out
}

fn text_frame(text: &str) -> String {
    let escaped = text.replace('\\', "\\\\").replace('"', "\\\"");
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

/// The peer half: answers the host's frames over stdio when the marker is set,
/// and does nothing when the harness runs it as an ordinary test.
#[test]
fn ext_sidecar_peer() {
    if std::env::var(ENV_PROTOCOL).is_err() {
        return;
    }
    let init = std::env::var(ENV_INIT).unwrap_or_else(|_| init_with(""));
    let init_value: Value = serde_json::from_str(&init).expect("peer init is json");
    let stdin = std::io::stdin();
    let mut reader = BufReader::new(stdin.lock());
    while let Some(frame) = read_frame(&mut reader) {
        let Some(method) = frame.get("method").and_then(Value::as_str) else {
            continue;
        };
        let id = frame.get("id").cloned().unwrap_or(Value::Null);
        let request = frame.get("id").is_some();
        match method {
            "extension/initialize" => respond(&id, init_value.clone()),
            "extension/tool/call" => {
                let name = frame["params"]["name"].as_str().unwrap_or_default();
                let arguments = frame["params"]["arguments"].clone();
                if name == "fail" {
                    respond(&id, json!({"content": "the tool refused", "isError": true}));
                } else {
                    let rendered = serde_json::to_string(&arguments).unwrap_or_default();
                    respond(&id, json!({"content": format!("{name}:{rendered}")}));
                }
            }
            "extension/shutdown" => {
                respond(&id, json!({"accepted": true}));
                return;
            }
            _ if request => respond(&id, Value::Null),
            _ => {}
        }
    }
}

fn read_frame(reader: &mut BufReader<std::io::StdinLock<'_>>) -> Option<Value> {
    let mut line = String::new();
    loop {
        line.clear();
        if reader.read_line(&mut line).ok()? == 0 {
            return None;
        }
        if let Ok(value) = serde_json::from_str::<Value>(line.trim())
            && value.is_object()
        {
            return Some(value);
        }
    }
}

fn respond(id: &Value, result: Value) {
    let mut stdout = std::io::stdout();
    let frame = json!({"jsonrpc": "2.0", "id": id, "result": result});
    let _ = serde_json::to_writer(&mut stdout, &frame);
    let _ = stdout.write_all(b"\n");
    let _ = stdout.flush();
}
