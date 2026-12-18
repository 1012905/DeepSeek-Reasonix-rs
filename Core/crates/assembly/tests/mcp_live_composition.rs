//! MCP-036 on the production assembly: a live server pins the catalog it
//! listed, and a catalog that drifts on refresh blocks the next `tools/call`
//! with a typed refusal before the transport is touched.
//!
//! The connection is assembled by `McpHostAssembly::connect_live`, the entry
//! the composition root exposes for a dialed connection, with a fake transport
//! and a scripted clock — the two process-local seams the ext tests replace.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use serde_json::{Value, json};

use reasonix_assembly::mcp_host::McpHostAssembly;
use reasonix_assembly::mcp_live::{LiveCallError, LiveStart, LiveStartError};
use reasonix_ext::mcp::{
    CatalogCell, CatalogRead, CatalogReader, CatalogTool, CompositionError, Era, HostedClient,
    McpTool, RefreshScheduler, RefreshWait, SharedRouter, Spec, TimerStop, ToolCatalog, Transport,
    TransportError, build_tool_catalog,
};

fn spec() -> Spec {
    let mut spec = Spec::new("demo");
    spec.workspace_root = "/home/reasonix/project".to_owned();
    spec
}

fn tool(name: &str) -> McpTool {
    McpTool {
        name: name.to_owned(),
        description: format!("the {name} tool"),
        input_schema: Some(json!({"type": "object"})),
        ..McpTool::default()
    }
}

fn tool_wire(tool: &McpTool) -> Value {
    json!({
        "name": tool.name,
        "description": tool.description,
        "inputSchema": tool.input_schema,
    })
}

/// A server that answers the handshake and lists whatever catalog it is
/// currently scripted with, so a refresh can see the tool set move.
struct FakeServer {
    listing: Mutex<Vec<McpTool>>,
    calls: Mutex<Vec<String>>,
    call_replies: Mutex<VecDeque<Value>>,
    notifications: Mutex<Vec<String>>,
    declared: bool,
    era: Era,
}

impl FakeServer {
    fn new(names: &[&str], declared: bool) -> Arc<Self> {
        Arc::new(Self {
            listing: Mutex::new(names.iter().map(|name| tool(name)).collect()),
            calls: Mutex::new(Vec::new()),
            call_replies: Mutex::new(VecDeque::new()),
            notifications: Mutex::new(Vec::new()),
            declared,
            era: Era::legacy(),
        })
    }

    fn set_listing(&self, names: &[&str]) {
        *self.listing.lock().expect("listing mutex") =
            names.iter().map(|name| tool(name)).collect();
    }

    fn listing(&self) -> Vec<McpTool> {
        self.listing.lock().expect("listing mutex").clone()
    }

    fn reply_call(&self, value: Value) {
        self.call_replies
            .lock()
            .expect("replies mutex")
            .push_back(value);
    }

    fn calls(&self) -> Vec<String> {
        self.calls.lock().expect("calls mutex").clone()
    }

    fn notifications(&self) -> Vec<String> {
        self.notifications
            .lock()
            .expect("notifications mutex")
            .clone()
    }

    fn count(&self, method: &str) -> usize {
        self.calls().iter().filter(|call| *call == method).count()
    }
}

impl Transport for FakeServer {
    fn call(&self, method: &str, _params: Option<&Value>) -> Result<Value, TransportError> {
        self.calls
            .lock()
            .expect("calls mutex")
            .push(method.to_owned());
        match method {
            // No modern reply: the session falls back to initialize.
            "server/discover" => Err(TransportError::NoReply),
            "initialize" => Ok(json!({
                "protocolVersion": "2024-11-05",
                "capabilities": {"tools": {"listChanged": self.declared}},
                "serverInfo": {"name": "fake", "version": "1"},
            })),
            "tools/list" => Ok(json!({
                "tools": self.listing().iter().map(tool_wire).collect::<Vec<_>>(),
                "ttlMs": 45_000,
            })),
            "tools/call" => self
                .call_replies
                .lock()
                .expect("replies mutex")
                .pop_front()
                .ok_or(TransportError::NoReply),
            _ => Err(TransportError::NoReply),
        }
    }

    fn notify(&self, method: &str, _params: Option<&Value>) -> Result<(), TransportError> {
        self.notifications
            .lock()
            .expect("notifications mutex")
            .push(method.to_owned());
        Ok(())
    }

    fn era(&self) -> &Era {
        &self.era
    }
}

#[derive(Default)]
struct ScriptedScheduler {
    runs: Mutex<Vec<Box<dyn FnOnce() + Send + Sync>>>,
    timers: Mutex<Vec<Arc<AtomicBool>>>,
}

impl ScriptedScheduler {
    fn run(&self) {
        loop {
            let run = self.runs.lock().expect("runs mutex").pop();
            let Some(run) = run else { return };
            run();
        }
    }

    fn armed(&self) -> usize {
        self.timers
            .lock()
            .expect("timers mutex")
            .iter()
            .filter(|flag| !flag.load(Ordering::SeqCst))
            .count()
    }
}

impl RefreshScheduler for ScriptedScheduler {
    fn spawn(&self, run: Box<dyn FnOnce() + Send + Sync>) {
        self.runs.lock().expect("runs mutex").push(run);
    }

    fn after(&self, _delay_ms: u64, run: Box<dyn FnOnce() + Send + Sync>) -> TimerStop {
        let cancelled = Arc::new(AtomicBool::new(false));
        let flag = cancelled.clone();
        self.timers.lock().expect("timers mutex").push(flag);
        TimerStop::new(move || {
            cancelled.store(true, Ordering::SeqCst);
            let _ = run;
        })
    }
}

struct NoWait;

impl RefreshWait for NoWait {
    fn wait(&self, _delay_ms: u64, cancelled: &AtomicBool) -> bool {
        !cancelled.load(Ordering::SeqCst)
    }
}

fn started(server: &Arc<FakeServer>, generation: u64) -> LiveStart {
    LiveStart {
        spec: spec(),
        transport: server.clone(),
        router: Some(Arc::new(SharedRouter::new())),
        generation,
    }
}

#[test]
fn a_drifted_catalog_blocks_the_tools_call_on_the_assembled_connection() {
    let scheduler = Arc::new(ScriptedScheduler::default());
    let assembly = McpHostAssembly::with_clock(scheduler.clone(), Arc::new(NoWait));
    let server = FakeServer::new(&["echo"], true);
    let live = assembly
        .connect_live(started(&server, 1))
        .expect("the server starts");

    let pinned = live.fingerprint().to_owned();
    assert!(
        server
            .notifications()
            .iter()
            .any(|method| method == "notifications/initialized"),
        "the session completed the handshake before the catalog was pinned"
    );
    let guard = assembly
        .host()
        .composition_guard("demo")
        .expect("the listed catalog is pinned");
    assert_eq!(guard.fingerprint(), pinned);
    assert!(
        Arc::ptr_eq(&guard, &live.tools().composition_guard()),
        "the adapter and the session hold one guard object"
    );
    assert!(
        Arc::ptr_eq(
            &guard,
            &live
                .client()
                .tool_list_watch()
                .expect("watch")
                .composition_guard()
                .expect("the connection answers to the same guard")
        ),
        "the refresh hook reads that same guard"
    );

    // The control: while the catalog matches, the call reaches the transport.
    let watch = live.client().tool_list_watch().expect("watch");
    watch.note_ttl(Some(45_000));
    server.reply_call(json!({"content": [{"type": "text", "text": "ok"}]}));
    let out = live
        .tools()
        .call_tool("echo", json!({"msg": "hi"}))
        .expect("a matching contract runs the call");
    assert_eq!(out["content"][0]["text"], "ok");
    assert_eq!(server.count("tools/call"), 1);

    // A refresh lists a catalog that moved away from the binding.
    server.set_listing(&["echo", "extra"]);
    watch.request_refresh();
    scheduler.run();

    assert_eq!(
        live.client().catalog().fingerprint(),
        Some(pinned.clone()),
        "the drifted catalog is neither installed nor published"
    );
    assert_eq!(guard.last_ruling().reason_code(), "differs_from_binding");
    assert_eq!(
        scheduler.armed(),
        1,
        "the refused refresh re-armed its hint"
    );

    let err = live
        .tools()
        .call_tool("echo", json!({"msg": "hi"}))
        .expect_err("a drifted contract refuses the next call");
    assert!(
        matches!(
            err,
            LiveCallError::Composition(CompositionError::ContractChangedSession(ref name))
                if name == "demo"
        ),
        "{err:?}"
    );
    assert_eq!(
        err.to_string(),
        "MCP demo tool contract changed; this session cannot continue"
    );
    assert_eq!(
        server.count("tools/call"),
        1,
        "the refused call started no transport work"
    );

    assembly.close();
}

#[test]
fn a_reconnect_reuses_the_pinned_guard_and_a_drift_still_blocks() {
    let scheduler = Arc::new(ScriptedScheduler::default());
    let assembly = McpHostAssembly::with_clock(scheduler.clone(), Arc::new(NoWait));
    let first = FakeServer::new(&["echo"], true);
    let original = assembly
        .connect_live(started(&first, 1))
        .expect("first start");
    let guard = assembly.host().composition_guard("demo").expect("pinned");

    let second = FakeServer::new(&["echo"], true);
    let replacement = assembly
        .connect_live(started(&second, 2))
        .expect("a replacement presenting the same catalog");

    assert!(
        Arc::ptr_eq(&guard, &replacement.tools().composition_guard()),
        "a reconnect re-binds the stored guard, not a fresh one"
    );
    assert!(Arc::ptr_eq(
        &guard,
        &replacement
            .client()
            .tool_list_watch()
            .expect("watch")
            .composition_guard()
            .expect("the replacement connection is rebound")
    ));
    assert!(
        original.client().is_closed(),
        "the displaced connection is closed"
    );

    second.set_listing(&["echo", "extra"]);
    replacement
        .client()
        .tool_list_watch()
        .expect("watch")
        .request_refresh();
    scheduler.run();

    assert_eq!(
        replacement.client().catalog().fingerprint(),
        Some(guard.fingerprint().to_owned()),
        "the pinned catalog stands on the replacement too"
    );
    let err = replacement
        .tools()
        .call_tool("echo", json!({}))
        .expect_err("the replacement cannot outrun the binding");
    assert!(
        matches!(
            err,
            LiveCallError::Composition(CompositionError::ContractChangedSession(_))
        ),
        "{err:?}"
    );

    assembly.close();
}

#[test]
fn a_reconnect_with_a_different_catalog_is_refused_before_it_publishes() {
    let assembly = McpHostAssembly::new();
    let first = FakeServer::new(&["echo"], true);
    assembly
        .connect_live(started(&first, 1))
        .expect("first start");

    let second = FakeServer::new(&["echo", "extra"], true);
    let err = match assembly.connect_live(started(&second, 2)) {
        Ok(_) => panic!("a moved contract cannot reconnect"),
        Err(err) => err,
    };

    assert!(
        matches!(
            err,
            LiveStartError::Composition(CompositionError::ContractDiffers(ref name))
                if name == "demo"
        ),
        "{err:?}"
    );
    assert!(
        assembly.host().lookup_client("demo").is_some(),
        "the refused replacement published nothing"
    );
    assert_eq!(second.count("tools/call"), 0);

    assembly.close();
}

#[test]
fn an_unpinned_connection_stays_out_of_the_guard() {
    let assembly = McpHostAssembly::new();
    let cell = CatalogCell::new();
    cell.install(catalog_of(&["echo"]));
    let listing = catalog_of(&["echo"]);
    let reader: Arc<dyn CatalogReader> =
        Arc::new(move || Ok(CatalogRead::new(listing.clone(), None)));
    let watch = assembly.watch(spec(), None, false, reader, cell);
    let client = RawClient::watched("demo", watch);
    assembly
        .replace_server_backend("demo", Some(client), 1, None)
        .expect("an unpinned connection publishes");

    assert!(assembly.host().composition_guard("demo").is_none());
    assembly
        .host()
        .check_tool_call("demo")
        .expect("nothing was pinned for this server");
    assert!(assembly.host().composition_contract_error().is_none());

    assembly.close();
}

struct RawClient {
    name: String,
    watch: Arc<reasonix_ext::mcp::ToolListWatch>,
}

impl RawClient {
    fn watched(name: &str, watch: Arc<reasonix_ext::mcp::ToolListWatch>) -> Arc<Self> {
        Arc::new(Self {
            name: name.to_owned(),
            watch,
        })
    }
}

impl HostedClient for RawClient {
    fn name(&self) -> &str {
        &self.name
    }

    fn tool_list_watch(&self) -> Option<Arc<reasonix_ext::mcp::ToolListWatch>> {
        Some(self.watch.clone())
    }

    fn close(&self) {}
}

fn catalog_of(names: &[&str]) -> ToolCatalog {
    let spec = spec();
    let listed: Vec<McpTool> = names.iter().map(|name| tool(name)).collect();
    let listed_refs: Vec<&McpTool> = listed.iter().collect();
    let (infos, tools) = build_tool_catalog(&spec, &listed_refs, &|schema| Ok(schema.clone()));
    ToolCatalog {
        infos,
        tools,
        held: Vec::new(),
        followed: Vec::new(),
        fingerprint: names.join("+"),
    }
}

#[test]
fn the_listed_tools_become_the_registrable_catalog() {
    let assembly = McpHostAssembly::new();
    let server = FakeServer::new(&["echo", "search"], true);
    let live = assembly.connect_live(started(&server, 1)).expect("starts");

    let catalog = live.client().catalog().catalog().expect("installed");
    let names: Vec<String> = catalog
        .tools
        .iter()
        .map(|tool: &CatalogTool| tool.name.clone())
        .collect();
    assert_eq!(names, vec!["mcp__demo__echo", "mcp__demo__search"]);
    assert_eq!(catalog.fingerprint, live.fingerprint());

    assembly.close();
}
