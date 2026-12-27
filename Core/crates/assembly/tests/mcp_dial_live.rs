//! MCP-036 at its final boundary: a server declared in the user's own config
//! file is dialled by the composition root, reaches the registry a runtime
//! opens, and runs a `tools/call` over the wire — with its aliases, annotation
//! hints, disabled policy and typed failure identity all answering where the
//! model and the status surface read them. Nothing here assigns the state: the
//! bindings come from the real load, the real dial, and the real open.

use std::sync::Arc;
use std::sync::Mutex;

use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde_json::{Value, json};

use reasonix_assembly::emit::turn_emit_pipeline;
use reasonix_assembly::host::HostProviderSpec;
use reasonix_assembly::mcp_dial::{DialError, DialOutcome, McpDial};
use reasonix_assembly::mcp_host::McpHostAssembly;
use reasonix_assembly::mcp_runtime::McpRuntimeStore;
use reasonix_session::hub::{
    CallContext, Hub, HubOptions, HubPaths, McpCallFailure, ResolveCall, RuntimeKit,
    RuntimeKitFactory, mcp_destructive_hint_of, mcp_server_authorized_of,
};
use reasonix_session::model::{OpenRuntimeRequest, RuntimeId};
use reasonix_session::turns::TurnController;
use tokio::net::TcpListener;

/// Both tests arm the process-wide home root, so they take turns.
static HOME_ROOT: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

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

fn scratch(name: &str) -> std::path::PathBuf {
    let root =
        std::env::temp_dir().join(format!("reasonix-mcp-dial-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).expect("scratch");
    root
}

/// One `tools/call` the peer served: the server-local name and the arguments.
type Call = (String, Value);

#[derive(Clone)]
struct Peer {
    tools: Arc<Vec<Value>>,
    calls: Arc<Mutex<Vec<Call>>>,
    seen: Arc<Mutex<Vec<String>>>,
}

/// A streamable-HTTP MCP peer, off in its own runtime thread: the test's own
/// thread blocks inside the live call, and a server that shares that thread
/// would answer nothing. Legacy era: `server/discover` is refused, the handshake
/// is one `initialize`, and every reply is a plain JSON body.
fn start_peer(
    tools: Vec<Value>,
    calls: Arc<Mutex<Vec<Call>>>,
) -> (String, Arc<Mutex<Vec<String>>>) {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let traced = seen.clone();
    let (ready, addr) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("peer runtime");
        runtime.block_on(async move {
            let listener = TcpListener::bind("127.0.0.1:0").await.expect("peer bind");
            let _ = ready.send(listener.local_addr().expect("peer addr"));
            let app = axum::routing::post(rpc).with_state(Peer {
                tools: Arc::new(tools),
                calls,
                seen: traced,
            });
            let _ = axum::serve(listener, app).await;
        });
    });
    (
        format!("http://{}/mcp", addr.recv().expect("peer listens")),
        seen,
    )
}

async fn rpc(State(peer): State<Peer>, body: String) -> Response {
    let request = serde_json::from_str(&body).unwrap_or(Value::Null);
    let id = request.get("id").cloned().unwrap_or(Value::Null);
    let method = request
        .get("method")
        .and_then(Value::as_str)
        .unwrap_or_default();
    peer.seen.lock().expect("peer seen").push(method.to_owned());
    let params = request.get("params").cloned().unwrap_or(Value::Null);
    let reply = match method {
        "initialize" => ok(
            id,
            json!({"protocolVersion":"2024-11-05","capabilities":{"tools":{}},"serverInfo":{"name":"peer","version":"1"}}),
        ),
        "tools/list" => ok(id, json!({"tools": peer.tools.as_ref().clone()})),
        "tools/call" => {
            let name = params
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            let arguments = params.get("arguments").cloned().unwrap_or(Value::Null);
            peer.calls
                .lock()
                .expect("peer calls")
                .push((name.clone(), arguments.clone()));
            if name == "boom" {
                return Json(ok(
                    id,
                    json!({"content":[{"type":"text","text":"the tool refused"}],"isError":true}),
                ))
                .into_response();
            }
            let text = arguments
                .get("text")
                .and_then(Value::as_str)
                .unwrap_or_default();
            ok(
                id,
                json!({"content":[{"type":"text","text":format!("peer saw {text}")}],"isError":false}),
            )
        }
        // A notification has no id to answer, so the wire answer is the status.
        _ if id.is_null() => return StatusCode::ACCEPTED.into_response(),
        // A method this peer does not speak: the reply that keeps the
        // connection in the legacy era.
        _ => json!({"jsonrpc":"2.0","id":id,"error":{"code":-32601,"message":"unknown method"}}),
    };
    Json(reply).into_response()
}

fn ok(id: Value, result: Value) -> Value {
    json!({"jsonrpc":"2.0","id":id,"result":result})
}

/// A config file naming one HTTP server, one tool switched off, and one
/// declaration whose endpoint is not there.
fn write_config(home: &std::path::Path, live_url: &str, dead_url: &str) {
    std::fs::write(
        home.join("config.toml"),
        format!(
            r#"
[[plugins]]
name = "demo"
type = "http"
url = "{live_url}"
disabled_tools = ["hidden"]

[[plugins]]
name = "dead"
type = "http"
url = "{dead_url}"
"#
        ),
    )
    .expect("config");
}

fn echoed() -> Value {
    json!({"name":"echo","description":"Echo one phrase back.",
           "inputSchema":{"type":"object","properties":{"text":{"type":"string"}}},
           "annotations":{"readOnlyHint":false,"destructiveHint":true}})
}

fn hidden() -> Value {
    json!({"name":"hidden","description":"Switched off in the config.",
           "inputSchema":{"type":"object"}})
}

fn boom() -> Value {
    json!({"name":"boom","description":"Always answers with a tool error.",
           "inputSchema":{"type":"object"}})
}

/// Ports nothing listens on: bound, then released.
fn closed_url() -> String {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("probe bind");
    let addr = listener.local_addr().unwrap();
    drop(listener);
    format!("http://{addr}/mcp")
}

struct Fixture {
    dial: Arc<McpDial>,
    hub: Arc<Hub>,
    state_dir: std::path::PathBuf,
    calls: Arc<Mutex<Vec<Call>>>,
    seen: Arc<Mutex<Vec<String>>>,
    dialed: DialOutcome,
    _previous_home: Option<std::ffi::OsString>,
    _home_root: tokio::sync::MutexGuard<'static, ()>,
}

/// The home-root env is process-wide, so the fixture puts back what it found.
impl Drop for Fixture {
    fn drop(&mut self) {
        match self._previous_home.take() {
            Some(value) => unsafe { std::env::set_var("REASONIX_RS_HOME", value) },
            None => unsafe { std::env::remove_var("REASONIX_RS_HOME") },
        }
    }
}

/// The real boot shape, minus the listener: config file, host assembly, dial,
/// resolver, hub. The same objects `host::prepare` builds for both binaries.
async fn boot(name: &str) -> Fixture {
    let tmp = scratch(name);
    let home = tmp.join("home");
    let cwd = tmp.join("cwd");
    let workspace = tmp.join("ws");
    let state_dir = tmp.join("state");
    for dir in [&home, &cwd, &workspace, &state_dir] {
        std::fs::create_dir_all(dir).unwrap();
    }
    let calls = Arc::new(Mutex::new(Vec::new()));
    let (live, seen) = start_peer(vec![echoed(), hidden(), boom()], calls.clone());
    let dead = closed_url();
    write_config(&home, &live, &dead);

    let root_lock = HOME_ROOT.lock().await;
    let previous = std::env::var_os("REASONIX_RS_HOME");
    unsafe { std::env::set_var("REASONIX_RS_HOME", &home) };

    let config = reasonix_serve::boot::load_config_with_flags(
        &cwd,
        &reasonix_serve::boot::FlagOverrides::default(),
    )
    .expect("the declared profile loads");
    assert_eq!(config.plugins.len(), 2, "both declarations load");

    let host = Arc::new(McpHostAssembly::new());
    let dial = Arc::new(McpDial::new(host.clone(), state_dir.clone()));
    let entries = config.plugins.clone();
    let root = workspace.clone();
    let dialling = dial.clone();
    let dialed = tokio::task::spawn_blocking(move || dialling.dial(&entries, &root))
        .await
        .expect("the dial task runs");

    let spec = {
        let resolver = HostProviderSpec::new(
            cwd.clone(),
            workspace.to_string_lossy().into_owned(),
            Some(dial.clone()),
            None,
            reasonix_session::seams::JobTablePort::default(),
            Arc::new(reasonix_session::delegation::SubagentRunTable::default()),
        );
        use reasonix_session::seams::ProviderSpecResolver;
        resolver
            .runtime_spec("")
            .expect("the profile resolves a spec")
    };
    let hub = Arc::new(Hub::with_options(
        HubPaths {
            state_root: tmp.join("hub-state"),
        },
        HubOptions {
            spec,
            kit: Arc::new(RealKit),
            extension_surfaces: None,
            legacy_migration: None,
            legacy_listings: None,
        },
    ));
    hub.set_provider_spec_resolver(Arc::new(HostProviderSpec::new(
        cwd,
        workspace.to_string_lossy().into_owned(),
        Some(dial.clone()),
        None,
        reasonix_session::seams::JobTablePort::default(),
        Arc::new(reasonix_session::delegation::SubagentRunTable::default()),
    )));
    std::fs::create_dir_all(tmp.join("hub-state")).unwrap();
    Fixture {
        dial,
        hub,
        state_dir,
        calls,
        seen,
        dialed,
        _previous_home: previous,
        _home_root: root_lock,
    }
}

/// One runtime opened through the hub, which is where the published bindings and
/// the dispatch port are consumed.
fn open(fixture: &Fixture) -> Arc<TurnController> {
    let summary = fixture
        .hub
        .open_runtime(OpenRuntimeRequest {
            root: String::new(),
            ..OpenRuntimeRequest::default()
        })
        .expect("the pane opens");
    fixture
        .hub
        .turn_controller(RuntimeId(summary.id.clone()))
        .expect("turn controller")
}

/// The dial's answer for one declaration, kept beside the fixture's state so a
/// test can read the same map the runtime was built from.
fn dialed_names(fixture: &Fixture) -> Vec<String> {
    fixture
        .dial
        .bindings()
        .into_iter()
        .map(|binding| binding.server)
        .collect()
}

/// The whole live path: a configured server's tools reach the model through the
/// registry, and calling one crosses the wire to the server that listed it.
#[tokio::test]
async fn a_configured_server_reaches_the_opened_runtime_and_runs_a_call() {
    let fixture = boot("live").await;
    assert_eq!(
        fixture.dialed.dialed,
        vec!["demo".to_owned()],
        "the reachable server is dialled; failures: {:?}",
        fixture.dialed.failures
    );
    assert_eq!(
        fixture
            .dialed
            .failures
            .iter()
            .map(DialError::server)
            .collect::<Vec<_>>(),
        ["dead"],
        "the unreachable one fails by name, not silently"
    );
    assert_eq!(
        dialed_names(&fixture),
        vec!["demo".to_owned()],
        "only a served connection publishes bindings"
    );

    let ctrl = open(&fixture);
    let registry = ctrl.agent().registry();
    let card = registry
        .get("mcp__demo__echo")
        .expect("the configured server's tool reaches the opened runtime");
    assert_eq!(card.name(), "mcp__demo__echo");

    // The portable references resolve to the one card (tools.md §1.7).
    match registry.resolve_call("demo/echo") {
        ResolveCall::Exact(resolved) => assert_eq!(resolved.name(), "mcp__demo__echo"),
        other => panic!("the alias must resolve exactly, got {other:?}"),
    }
    match registry.resolve_call("mcp-tool:demo/echo") {
        ResolveCall::Exact(resolved) => assert_eq!(resolved.name(), "mcp__demo__echo"),
        other => panic!("the capability id must resolve exactly, got {other:?}"),
    }

    // The contract the provider sees carries the definition, so the dial moves
    // the model-visible surface and not only an internal registry.
    assert!(
        registry
            .contract_entries()
            .iter()
            .any(|entry| entry.name == "mcp__demo__echo")
    );

    // The server's own annotations rode the catalog into the registry.
    assert!(mcp_destructive_hint_of(card.as_ref()));
    assert!(mcp_server_authorized_of(card.as_ref()));

    // The configuration's switched-off tool is not served, and refuses by its
    // own code rather than reading as absent.
    assert!(registry.get("mcp__demo__hidden").is_none());
    let refusal = registry
        .mcp_refusal("mcp__demo__hidden")
        .expect("the disabled refusal");
    assert_eq!(refusal.code, "mcp.tool_disabled_by_config");

    // The call goes out through the composition contract and comes back as the
    // text the model reads, addressed by the server-local name.
    let text = card
        .execute(&CallContext::new(), &json!({"text": "hello"}))
        .unwrap_or_else(|err| {
            panic!(
                "the live call runs: {err}; the peer saw {:?}",
                fixture.seen.lock().expect("peer seen")
            )
        });
    assert_eq!(text, "peer saw hello");
    assert_eq!(
        fixture.calls.lock().expect("peer calls").as_slice(),
        [("echo".to_owned(), json!({"text": "hello"}))]
    );

    // A tool error is the server's own answer, carried with its identity.
    let refused = registry
        .get("mcp__demo__boom")
        .expect("the failing tool is listed too");
    let error = refused
        .execute(&CallContext::new(), &json!({}))
        .expect_err("isError is not a success");
    let failure = error
        .downcast_ref::<McpCallFailure>()
        .expect("the dispatch's own error identity");
    assert_eq!(failure.code(), "mcp.tool_reported_error");
    assert_eq!(
        error.to_string(),
        "mcp.tool_reported_error: MCP server demo reported demo/boom failed: the tool refused"
    );
}

/// A declaration whose endpoint does not answer: the failure keeps its own
/// class, reaches the status surface, and publishes no tool to any runtime.
#[tokio::test]
async fn a_server_that_will_not_answer_keeps_its_failure_and_offers_nothing() {
    let fixture = boot("dead").await;
    let error = fixture
        .dial
        .failure("dead")
        .expect("the failed dial is recorded by name");
    assert_eq!(error.code(), "mcp.endpoint_unreachable");
    assert_eq!(error.server(), "dead");

    assert!(!dialed_names(&fixture).contains(&"dead".to_owned()));
    let ctrl = open(&fixture);
    assert!(
        ctrl.agent().registry().get("mcp__dead__echo").is_none(),
        "a server that did not answer publishes no tool"
    );

    // The settings surface answers the reason the host determined, not the
    // downstream absence of a row.
    let store = McpRuntimeStore::with_dial(
        Arc::new(McpHostAssembly::new()),
        fixture.state_dir.clone(),
        fixture.dial.clone(),
    );
    use reasonix_serve::mcp_routes::McpRuntime;
    let live = store.live("dead").expect("the declaration has a row");
    assert_eq!(live.state, "failed");
    assert!(
        live.error.starts_with("mcp.endpoint_unreachable"),
        "the row carries the typed code: {:?}",
        live.error
    );
}

/// A declaration naming a transport this build cannot dial refuses with the
/// launcher's own code, and stdio keeps its cached-catalog behavior.
#[tokio::test]
async fn a_stdio_declaration_is_refused_as_unlaunchable_rather_than_faked() {
    let tmp = scratch("stdio");
    let state_dir = tmp.join("state");
    std::fs::create_dir_all(&state_dir).unwrap();
    let host = Arc::new(McpHostAssembly::new());
    let dial = Arc::new(McpDial::new(host.clone(), state_dir.clone()));
    let mut entry = reasonix_serve::boot::reasonix_config::plugin::PluginEntry {
        name: "fs".to_owned(),
        command: "npx".to_owned(),
        ..Default::default()
    };
    entry.kind = "stdio".to_owned();
    let outcome = dial.dial(&[entry.clone()], &tmp);
    assert!(outcome.dialed.is_empty());
    assert_eq!(
        outcome.failures,
        vec![DialError::Unsupported {
            server: "fs".to_owned(),
            transport: "stdio".to_owned(),
        }]
    );
    assert!(dial.bindings().is_empty());

    // The reconnect route keeps its 501 identity for that transport.
    let store = McpRuntimeStore::with_dial(host, state_dir, dial);
    use reasonix_serve::mcp_routes::{McpRuntime, McpRuntimeError};
    match store.reconnect(&entry, &tmp) {
        Err(McpRuntimeError::NoLauncher) => {}
        other => panic!("stdio must answer the launcher refusal, got {other:?}"),
    }
}
