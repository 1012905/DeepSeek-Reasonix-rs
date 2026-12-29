//! MCP-036 at its final boundary: a server declared in the user's own config
//! file is dialled by the composition root, reaches the registry a runtime
//! opens, and runs a `tools/call` over the wire — with its aliases, annotation
//! hints, disabled policy and typed failure identity all answering where the
//! model and the status surface read them. Nothing here assigns the state: the
//! bindings come from the real load, the real dial, and the real open.

use std::io::{Read as _, Write as _};
use std::net::TcpStream;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Condvar, Mutex};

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
use reasonix_serve::boot::reasonix_config::capability_activation::{
    ActivationScope, ActivationStore,
};
use reasonix_serve::boot::reasonix_config::plugin::{PluginEntry, PluginSource};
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

/// The process-wide home root, put back whether the test finishes or panics.
struct HomeGuard(Option<std::ffi::OsString>);

impl HomeGuard {
    /// Points the process home at `dir`, keeping what it replaced.
    fn set(dir: &std::path::Path) -> Self {
        let previous = std::env::var_os("REASONIX_RS_HOME");
        unsafe { std::env::set_var("REASONIX_RS_HOME", dir) };
        Self(previous)
    }
}

impl Drop for HomeGuard {
    fn drop(&mut self) {
        match self.0.take() {
            Some(value) => unsafe { std::env::set_var("REASONIX_RS_HOME", value) },
            None => unsafe { std::env::remove_var("REASONIX_RS_HOME") },
        }
    }
}

struct Fixture {
    dial: Arc<McpDial>,
    hub: Arc<Hub>,
    state_dir: std::path::PathBuf,
    calls: Arc<Mutex<Vec<Call>>>,
    seen: Arc<Mutex<Vec<String>>>,
    dialed: DialOutcome,
    _home: HomeGuard,
    _home_root: tokio::sync::MutexGuard<'static, ()>,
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
    let home_guard = HomeGuard::set(&home);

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
        _home: home_guard,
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
    let mut entry = PluginEntry {
        name: "fs".to_owned(),
        command: "npx".to_owned(),
        // The load tags provenance and the dial reads it, so the declaration
        // has to carry the source a user's own config file gives it.
        source: PluginSource::UserConfig,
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

/// The activation record governs the boot dial: a server that arrives with the
/// workspace stays down until somebody agrees to it here, and a switch the user
/// pulls is what the next dial reads rather than only what the file says.
#[tokio::test]
async fn a_repository_declared_server_does_not_dial_until_it_is_agreed_to() {
    let tmp = scratch("gate");
    let home = tmp.join("home");
    let root = tmp.join("ws");
    let state_dir = tmp.join("state");
    for dir in [&home, &root, &state_dir] {
        std::fs::create_dir_all(dir).unwrap();
    }
    let _home_root = HOME_ROOT.lock().await;
    let _home = HomeGuard::set(&home);
    let root_text = root.to_string_lossy().into_owned();
    let (live, _seen) = start_peer(vec![echoed()], Arc::new(Mutex::new(Vec::new())));
    let host = Arc::new(McpHostAssembly::new());
    let dial = McpDial::new(host.clone(), state_dir);
    let store = ActivationStore::new(&home);

    // A clone chose this command; nobody here has answered for it.
    let clone = PluginEntry {
        name: "clone".to_owned(),
        kind: "http".to_owned(),
        url: live.clone(),
        source: PluginSource::ProjectMcpJson,
        ..Default::default()
    };
    // The user's own declaration must not be quieted by that same gate.
    let own = PluginEntry {
        name: "own".to_owned(),
        kind: "http".to_owned(),
        url: live,
        source: PluginSource::UserConfig,
        ..Default::default()
    };

    let outcome = dial.dial(&[clone.clone(), own.clone()], &root);
    assert_eq!(
        outcome.dialed,
        vec!["own".to_owned()],
        "an undecided repository declaration never reaches the wire: {outcome:?}"
    );
    assert!(
        outcome.failures.is_empty(),
        "withheld is not broken: {outcome:?}"
    );
    assert!(
        store.mcp_awaiting_decision(&clone, &root_text),
        "the clone is off without having been switched off"
    );

    store
        .set_mcp_enabled(&clone, &root_text, ActivationScope::Project, true)
        .expect("agree to this declaration");
    let agreed = dial.dial(&[clone], &root);
    assert_eq!(
        agreed.dialed,
        vec!["clone".to_owned()],
        "the row the store holds is what starts the server: {agreed:?}"
    );

    store
        .set_mcp_enabled(&own, &root_text, ActivationScope::Global, false)
        .expect("switch off");
    let off = dial.dial(&[own], &root);
    assert!(
        off.dialed.is_empty(),
        "a switched-off declaration never dials: {off:?}"
    );
}

/// One legacy-SSE MCP peer that restarts without ever releasing its port.
///
/// A restart is an epoch bump: retiring closes the streams that epoch owns,
/// while the listener they were accepted on stays bound. Re-binding the port
/// instead makes the successor's readiness unobservable, because a connect can
/// land in the retiring listener's backlog and be refused before the successor
/// binds — the wrapper then dials into nothing and reports a dead server.
struct SsePeer {
    addr: std::net::SocketAddr,
    epochs: Arc<Mutex<Vec<Arc<SseEpoch>>>>,
}

/// One live server generation: the sessions it issues, and the mailbox the GET
/// stream it handed out drains.
struct SseEpoch {
    number: usize,
    mailbox: Mutex<Vec<String>>,
    woke: Condvar,
    retired: AtomicBool,
    /// GET streams this generation served: one per connection dialled on it.
    streams: AtomicUsize,
}

impl SseEpoch {
    fn new(number: usize) -> Self {
        SseEpoch {
            number,
            mailbox: Mutex::new(Vec::new()),
            woke: Condvar::new(),
            retired: AtomicBool::new(false),
            streams: AtomicUsize::new(0),
        }
    }
}

impl SsePeer {
    /// Binds the one listener this peer keeps for its whole life, then opens the
    /// first generation on it.
    fn start() -> Self {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("peer bind");
        let peer = SsePeer {
            addr: listener.local_addr().expect("peer addr"),
            epochs: Arc::new(Mutex::new(Vec::new())),
        };
        peer.open_epoch();
        let epochs = peer.epochs.clone();
        std::thread::spawn(move || {
            for incoming in listener.incoming() {
                let Ok(socket) = incoming else { continue };
                let epoch = latest(&epochs);
                let tracked = epochs.clone();
                std::thread::spawn(move || serve_connection(socket, epoch, &tracked));
            }
        });
        peer
    }

    fn open_epoch(&self) -> Arc<SseEpoch> {
        let next = self
            .epochs
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .len()
            + 1;
        let epoch = Arc::new(SseEpoch::new(next));
        self.epochs
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push(epoch.clone());
        epoch
    }

    fn url(&self) -> String {
        format!("http://{}/mcp", self.addr)
    }

    /// Ends the live generation and opens its successor on the same address. The
    /// client's held stream dies here, which is the state a restarted server
    /// leaves a connection in; nothing about the port changes.
    fn restart(&self) -> usize {
        let live = latest(&self.epochs);
        live.retired.store(true, Ordering::SeqCst);
        let guard = live
            .mailbox
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        live.woke.notify_all();
        drop(guard);
        let next = self.open_epoch();
        next.number
    }

    /// GET streams one generation has served.
    fn stream_count(&self, number: usize) -> usize {
        self.epochs
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .iter()
            .find(|epoch| epoch.number == number)
            .map(|epoch| epoch.streams.load(Ordering::SeqCst))
            .unwrap_or(0)
    }

    fn await_streams(&self, number: usize, want: usize) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while self.stream_count(number) < want && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert!(
            self.stream_count(number) >= want,
            "epoch {number} served {} streams, wanted {want}",
            self.stream_count(number)
        );
    }
}

/// The generation a new connection joins, which is always the newest one.
fn latest(epochs: &Arc<Mutex<Vec<Arc<SseEpoch>>>>) -> Arc<SseEpoch> {
    let guard = epochs
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    guard.last().expect("peer always has a live epoch").clone()
}

/// Serves one request: a GET holds its stream against its own epoch, a POST is
/// answered by whichever epoch issued the session it names.
fn serve_connection(
    mut socket: TcpStream,
    epoch: Arc<SseEpoch>,
    epochs: &Arc<Mutex<Vec<Arc<SseEpoch>>>>,
) {
    let head = read_head(&mut socket);
    if head.starts_with("GET ") {
        serve_stream(socket, &epoch);
        return;
    }
    let body = read_body(&head, &mut socket);
    // A successor never answers for its predecessor's session, so a request that
    // still carries a retired epoch's id gets no reply at all.
    let target = session_epoch(&head, epochs).filter(|epoch| !epoch.retired.load(Ordering::SeqCst));
    let Some(target) = target else {
        let _ = socket.write_all(b"HTTP/1.1 404 Not Found\r\ncontent-length: 0\r\n\r\n");
        let _ = socket.flush();
        return;
    };
    target
        .mailbox
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .push(sse_reply_for(&body, target.number));
    let guard = target
        .mailbox
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    target.woke.notify_all();
    drop(guard);
    let _ = socket.write_all(
        b"HTTP/1.1 202 Accepted\r\ncontent-type: application/json\r\ncontent-length: 0\r\n\r\n",
    );
    let _ = socket.flush();
}

/// Holds one GET stream open, forwarding its epoch's replies, until that epoch is
/// retired — the moment a redial becomes both necessary and safe to replay.
fn serve_stream(mut socket: TcpStream, epoch: &SseEpoch) {
    epoch.streams.fetch_add(1, Ordering::SeqCst);
    let _ = socket.write_all(
        b"HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncache-control: no-cache\r\nconnection: close\r\n\r\n",
    );
    let _ = socket.write_all(
        format!(
            "event: endpoint\r\ndata: /messages?session=e{}\r\n\r\n",
            epoch.number
        )
        .as_bytes(),
    );
    let _ = socket.flush();
    let mut guard = epoch
        .mailbox
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    while !epoch.retired.load(Ordering::SeqCst) {
        if guard.is_empty() {
            let (waited, _) = epoch
                .woke
                .wait_timeout(guard, std::time::Duration::from_millis(50))
                .expect("mailbox condvar");
            guard = waited;
            continue;
        }
        let queued = std::mem::take(&mut *guard);
        drop(guard);
        for reply in queued {
            let _ = socket.write_all(format!("event: message\r\ndata: {reply}\r\n\r\n").as_bytes());
        }
        let _ = socket.flush();
        guard = epoch
            .mailbox
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
    }
    let _ = socket.shutdown(std::net::Shutdown::Both);
}

/// The epoch a posted request was addressed to, read off the session its endpoint
/// event carried.
fn session_epoch(head: &str, epochs: &Arc<Mutex<Vec<Arc<SseEpoch>>>>) -> Option<Arc<SseEpoch>> {
    let path = head.lines().next()?.split_whitespace().nth(1)?;
    let session = path
        .split('?')
        .nth(1)
        .unwrap_or_default()
        .split("session=e")
        .nth(1)
        .unwrap_or_default();
    let digits: String = session.chars().take_while(char::is_ascii_digit).collect();
    let Ok(number) = digits.parse::<usize>() else {
        return None;
    };
    let guard = epochs
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    guard.iter().find(|epoch| epoch.number == number).cloned()
}

/// The JSON-RPC answer one posted request deserves, naming the epoch that wrote
/// it so a reply can be traced to the connection that carried it.
fn sse_reply_for(body: &str, epoch: usize) -> String {
    let request = serde_json::from_str::<Value>(body).unwrap_or(Value::Null);
    let id = request.get("id").cloned().unwrap_or(Value::Null);
    let method = request
        .get("method")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let result = match method {
        "initialize" => {
            json!({"protocolVersion":"2024-11-05","capabilities":{"tools":{}},"serverInfo":{"name":"sse-peer","version":"1"}})
        }
        "tools/list" => {
            json!({"tools":[{"name":"echo","description":"Echo one phrase back.","inputSchema":{"type":"object"}}]})
        }
        _ => {
            json!({"content":[{"type":"text","text":format!("epoch {epoch} answered")}],"isError":false})
        }
    };
    json!({"jsonrpc":"2.0","id":id,"result":result}).to_string()
}

fn read_head(socket: &mut TcpStream) -> String {
    let mut buf = Vec::new();
    let mut byte = [0u8; 1];
    let mut blank_runs = 0;
    while blank_runs < 2 && buf.len() < 16_384 {
        match socket.read(&mut byte) {
            Ok(0) => break,
            Ok(_) => {
                buf.push(byte[0]);
                if byte[0] == b'\n' {
                    blank_runs += 1;
                } else if byte[0] != b'\r' {
                    blank_runs = 0;
                }
            }
            Err(_) => break,
        }
    }
    String::from_utf8_lossy(&buf).into_owned()
}

fn read_body(head: &str, socket: &mut TcpStream) -> String {
    let mut length = 0usize;
    for line in head.lines() {
        if line.to_ascii_lowercase().starts_with("content-length:") {
            length = line
                .split_once(':')
                .map(|(_, rest)| rest.trim().parse().unwrap_or(0))
                .unwrap_or(0);
        }
    }
    let mut body = vec![0u8; length];
    if length > 0 {
        let _ = socket.read_exact(&mut body);
    }
    String::from_utf8_lossy(&body).into_owned()
}

/// The dialer hands the host a reconnecting handle, so a dropped SSE stream is
/// recovered by the next call instead of staying dead until a manual reconnect.
#[test]
fn a_dropped_sse_stream_is_recovered_by_the_next_call() {
    let tmp = scratch("rewrap-sse");
    let state_dir = tmp.join("state");
    std::fs::create_dir_all(&state_dir).unwrap();
    let peer = SsePeer::start();

    let host = Arc::new(McpHostAssembly::new());
    let dial = McpDial::new(host.clone(), state_dir);
    let entry = reasonix_serve::boot::reasonix_config::plugin::PluginEntry {
        name: "sse-demo".to_owned(),
        kind: "sse".to_owned(),
        url: peer.url(),
        ..Default::default()
    };
    let dialed = dial
        .dial_one(&entry, &tmp)
        .expect("the sse server dials and lists");
    assert_eq!(dialed.listed, 1, "the peer publishes one tool");
    peer.await_streams(1, 1);

    // The stream ends underneath the held handle. Whether the next call replays
    // depends on the client having observed that end: a request written first is
    // a mid-request death, which the oracle deliberately leaves unreplayed.
    assert_eq!(peer.restart(), 2, "the restart opened the successor epoch");

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    let mut last = String::new();
    let answer = loop {
        match dial.redial_probe("sse-demo") {
            Ok(answer) => break answer,
            Err(error) => {
                last = error.to_string();
                if std::time::Instant::now() >= deadline {
                    panic!("the row never recovered on a replacement connection: {last}");
                }
                std::thread::sleep(std::time::Duration::from_millis(25));
            }
        }
    };
    assert_eq!(
        answer, "epoch 2 answered",
        "a retired epoch's session is unanswered, so only the replacement's \
         stream can carry this text back"
    );
    assert_eq!(
        peer.stream_count(2),
        1,
        "exactly one replacement stream, never a redial loop (recovered after a \
         mid-request death reported as: {last})"
    );
    assert_eq!(
        peer.stream_count(1),
        1,
        "the first call's own stream is not re-dialled twice"
    );
}
