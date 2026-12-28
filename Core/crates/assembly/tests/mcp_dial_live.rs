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




// ---------------------------------------------------------------------------
// CONFIG-027: the dialer wraps what it dials. Go hands every client a
// `newReconnectingTransport` (`plugin.go:1236`) so the *next call* after a drop
// reconnects, and `transport_reconnect.go:79` bounds that to one replacement per
// call. Unwrapped, a restarted server stays dead until somebody presses
// reconnect.
//
// The oracle replays only a connection that died before the request was written
// (`transport_sse.go:274`), which is why this drives the legacy-SSE transport:
// its GET stream ending is exactly that death. Streamable HTTP answers a dead
// endpoint with an unmarked I/O error and Go deliberately leaves it unreplayed.
// ---------------------------------------------------------------------------

/// One restartable legacy-SSE MCP peer on a fixed address. Each generation owns
/// one mailbox: the long-lived GET stream drains it, and every POST drops its
/// answer in and is accepted with no body — the framing the spec's legacy
/// transport actually uses. Retiring a generation closes its stream, which is
/// the state a server restart leaves a held connection in.
struct SsePeer {
    addr: std::net::SocketAddr,
    streams: Arc<AtomicUsize>,
    generations: Arc<Mutex<Vec<Arc<SseGeneration>>>>,
}

/// The live state of one peer generation.
struct SseGeneration {
    mailbox: Mutex<Vec<String>>,
    woke: std::sync::Condvar,
    retired: AtomicBool,
}

impl SseGeneration {
    fn new() -> Self {
        SseGeneration {
            mailbox: Mutex::new(Vec::new()),
            woke: std::sync::Condvar::new(),
            retired: AtomicBool::new(false),
        }
    }
}

impl SsePeer {
    /// Reserves an ephemeral port, releases it, and lets each generation re-bind
    /// the same address so a redial reaches the successor at the same URL.
    fn start() -> Self {
        let probe = std::net::TcpListener::bind("127.0.0.1:0").expect("peer probe bind");
        let addr = probe.local_addr().unwrap();
        drop(probe);
        let peer = SsePeer {
            addr,
            streams: Arc::new(AtomicUsize::new(0)),
            generations: Arc::new(Mutex::new(Vec::new())),
        };
        peer.open_generation();
        peer
    }

    /// Binds one accept loop; a busy port retries until the predecessor frees it.
    fn open_generation(&self) {
        let generation = Arc::new(SseGeneration::new());
        self.generations
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push(generation.clone());
        let addr = self.addr;
        let streams = self.streams.clone();
        std::thread::spawn(move || {
            for _ in 0..200 {
                let Ok(listener) = std::net::TcpListener::bind(addr) else {
                    std::thread::sleep(std::time::Duration::from_millis(25));
                    continue;
                };
                accept_generation(&listener, &generation, &streams);
                return;
            }
        });
    }

    fn url(&self) -> String {
        format!("http://{}/mcp", self.addr)
    }

    /// GET streams served across every generation: one per connection dialed.
    fn stream_count(&self) -> usize {
        self.streams.load(Ordering::SeqCst)
    }

    /// Waits for `want` streams to have been served.
    fn await_streams(&self, want: usize) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while self.stream_count() < want && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert!(
            self.stream_count() >= want,
            "expected {want} GET streams, saw {}",
            self.stream_count()
        );
    }

    /// Ends every live stream and opens a successor on the same address.
    fn restart(&self) {
        let live = self
            .generations
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        for generation in &live {
            generation.retired.store(true, Ordering::SeqCst);
            generation.woke.notify_all();
        }
        // The predecessor has to release the port before the successor binds.
        let started = std::time::Instant::now();
        while std::time::Instant::now() - started < std::time::Duration::from_secs(5) {
            let Ok(probe) = std::net::TcpListener::bind(self.addr) else {
                std::thread::sleep(std::time::Duration::from_millis(20));
                continue;
            };
            drop(probe);
            break;
        }
        self.open_generation();
    }
}

/// Answers one generation's connections: the GET holds its stream and drains the
/// mailbox; each POST queues its answer there and is accepted empty.
fn accept_generation(
    listener: &std::net::TcpListener,
    generation: &Arc<SseGeneration>,
    streams: &Arc<AtomicUsize>,
) {
    for incoming in listener.incoming() {
        let Ok(socket) = incoming else { continue };
        if generation.retired.load(Ordering::SeqCst) {
            return;
        }
        let generation = generation.clone();
        let streams = streams.clone();
        std::thread::spawn(move || serve_connection(socket, &generation, &streams));
    }
}

fn serve_connection(mut socket: TcpStream, generation: &SseGeneration, streams: &Arc<AtomicUsize>) {
    let head = read_head(&mut socket);
    eprintln!("PEER HEAD FULL:\n{head}");
    let first_line = head.lines().next().unwrap_or("").to_string();
    eprintln!("CONN {:?} -> {}", std::thread::current().id(), first_line);
    if head.starts_with("GET ") {
        streams.fetch_add(1, Ordering::SeqCst);
        let _ = socket.write_all(
            b"HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncache-control: no-cache\r\nconnection: close\r\n\r\n",
        );
        let _ = socket.write_all(b"event: endpoint\r\ndata: /messages?session=sse\r\n\r\n");
        let _ = socket.flush();
        // Hold the stream until this generation retires, draining as it goes.
        let mut guard = generation
            .mailbox
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        while !generation.retired.load(Ordering::SeqCst) {
            if guard.is_empty() {
                let (waited, _) = generation
                    .woke
                    .wait_timeout(guard, std::time::Duration::from_millis(50))
                    .expect("mailbox condvar");
                guard = waited;
                continue;
            }
            let queued = std::mem::take(&mut *guard);
            drop(guard);
            for reply in queued {
                let _ = socket
                    .write_all(format!("event: message\r\ndata: {reply}\r\n\r\n").as_bytes());
            }
            let _ = socket.flush();
            guard = generation
                .mailbox
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
        }
        let _ = socket.shutdown(std::net::Shutdown::Both);
        return;
    }
    let body = read_body(&head, &mut socket);
    generation
        .mailbox
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .push(sse_reply_for(&body));
    generation.woke.notify_all();
    eprintln!("PEER POST REPLY sent (gen retired={})", generation.retired.load(Ordering::SeqCst));
    let _ = socket.write_all(
        b"HTTP/1.1 202 Accepted\r\ncontent-type: application/json\r\ncontent-length: 0\r\n\r\n",
    );
    let _ = socket.flush();
    let _ = socket.shutdown(std::net::Shutdown::Both);
}

/// The JSON-RPC answer one posted request deserves.
fn sse_reply_for(body: &str) -> String {
    let request = serde_json::from_str::<Value>(body).unwrap_or(Value::Null);
    let id = request.get("id").cloned().unwrap_or(Value::Null);
    let method = request
        .get("method")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let result = match method {
        "initialize" => json!({"protocolVersion":"2024-11-05","capabilities":{"tools":{}},"serverInfo":{"name":"sse-peer","version":"1"}}),
        "tools/list" => json!({"tools":[{"name":"echo","description":"Echo one phrase back.","inputSchema":{"type":"object"}}]}),
        _ => json!({"content":[{"type":"text","text":"sse peer answered"}],"isError":false}),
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
    peer.await_streams(1);

    // Retire the generation: the open stream ends underneath the held handle.
    peer.restart();

    let answer = dial
        .redial_probe("sse-demo")
        .expect("the next call replays on a replacement connection");
    assert_eq!(answer, "sse peer answered");
    peer.await_streams(2);
    assert_eq!(
        peer.stream_count(),
        2,
        "exactly one replacement stream, never a redial loop"
    );
}
