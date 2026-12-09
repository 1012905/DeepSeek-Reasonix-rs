//! MCP-036 composition guards at the production seams.
//!
//! These tests drive the real path a composition session takes: a `ServerHost`
//! publishes a connection, the session pins the catalog that connection already
//! carries, and the same guard object is then read by
//! `ToolListWatch::run_cycle` on every refresh and by `Session::call` before a
//! `tools/call` reaches its transport. No test-only helper stands in for either
//! hook; the only doubles are the scheduler and the transport, which are
//! process-local seams by design.

use std::collections::{BTreeMap, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use serde_json::{Value, json};

use reasonix_ext::mcp::{
    CatalogCell, CatalogFailure, CatalogRead, CatalogReader, CatalogTool, CompositionError,
    CompositionHook, Era, HostedClient, McpTool, RefreshScheduler, RefreshWait, ServerHost,
    Session, SessionError, SharedRouter, Spec, TimerStop, ToolCatalog, ToolListWatch, Transport,
    TransportError, build_tool_catalog,
};

const TOOLS_CALL: &str = "tools/call";

/// A scheduler the test drives, so a refresh runs where the assertions can see
/// it instead of racing them.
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

/// The debounce wait, resolved immediately: the cycle under test is never the
/// debounce itself.
struct NoWait;

impl RefreshWait for NoWait {
    fn wait(&self, _delay_ms: u64, cancelled: &AtomicBool) -> bool {
        !cancelled.load(Ordering::SeqCst)
    }
}

/// A reader scripted with the catalogs each refresh will list.
fn scripted_reader(catalogs: Vec<ToolCatalog>) -> Arc<dyn CatalogReader> {
    let queue = Arc::new(Mutex::new(VecDeque::from(catalogs)));
    Arc::new(move || {
        let mut queue = queue.lock().expect("reader queue");
        queue
            .pop_front()
            .map(|catalog| CatalogRead::new(catalog, None))
            .ok_or_else(|| CatalogFailure::Names("no catalog scripted".into()))
    })
}

fn spec() -> Spec {
    let mut spec = Spec::new("demo");
    spec.workspace_root = "/home/reasonix/project".to_string();
    spec
}

/// A catalog of the named tools, with a fingerprint that changes when the tool
/// list does — which is all the guard compares.
fn catalog_of(names: &[&str]) -> ToolCatalog {
    let listed: Vec<McpTool> = names
        .iter()
        .map(|name| McpTool {
            name: (*name).to_string(),
            input_schema: Some(json!({"type": "object"})),
            ..Default::default()
        })
        .collect();
    let refs: Vec<&McpTool> = listed.iter().collect();
    let (infos, tools) = build_tool_catalog(&spec(), &refs, &|schema| Ok(schema.clone()));
    ToolCatalog {
        infos,
        tools,
        held: Vec::new(),
        followed: Vec::new(),
        fingerprint: names.join("+"),
    }
}

struct TestClient {
    name: String,
    watch: Arc<ToolListWatch>,
}

impl HostedClient for TestClient {
    fn name(&self) -> &str {
        &self.name
    }

    fn tool_list_watch(&self) -> Option<Arc<ToolListWatch>> {
        Some(self.watch.clone())
    }

    fn close(&self) {}
}

/// A connection over a caller-owned cell, so the test can install the catalog a
/// session would have listed before the pin.
fn connection(
    cell: Arc<CatalogCell>,
    scheduler: Arc<ScriptedScheduler>,
    reads: Vec<ToolCatalog>,
) -> Arc<TestClient> {
    let watch = ToolListWatch::new(
        spec(),
        Some(Arc::new(SharedRouter::new())),
        true,
        scripted_reader(reads),
        cell,
        scheduler,
        Arc::new(NoWait),
    );
    Arc::new(TestClient {
        name: "demo".to_string(),
        watch,
    })
}

fn typed(client: &Arc<TestClient>) -> Arc<dyn HostedClient> {
    client.clone()
}

#[derive(Default)]
struct TransportInner {
    calls: Vec<(String, Option<Value>)>,
    replies: BTreeMap<String, VecDeque<Value>>,
}

/// A transport that records every request before answering it, so a missing
/// record proves no work started.
struct ScriptedTransport {
    inner: Mutex<TransportInner>,
    era: Era,
}

impl ScriptedTransport {
    fn legacy() -> Arc<Self> {
        Arc::new(Self {
            inner: Mutex::new(TransportInner::default()),
            era: Era::legacy(),
        })
    }

    fn reply(&self, method: &str, value: Value) {
        self.inner
            .lock()
            .expect("transport mutex")
            .replies
            .entry(method.to_string())
            .or_default()
            .push_back(value);
    }

    fn calls(&self) -> Vec<String> {
        self.inner
            .lock()
            .expect("transport mutex")
            .calls
            .iter()
            .map(|(method, _)| method.clone())
            .collect()
    }
}

impl Transport for ScriptedTransport {
    fn call(&self, method: &str, params: Option<&Value>) -> Result<Value, TransportError> {
        let mut inner = self.inner.lock().expect("transport mutex");
        inner.calls.push((method.to_string(), params.cloned()));
        inner
            .replies
            .get_mut(method)
            .and_then(|replies| replies.pop_front())
            .ok_or(TransportError::NoReply)
    }

    fn notify(&self, _method: &str, _params: Option<&Value>) -> Result<(), TransportError> {
        Ok(())
    }

    fn era(&self) -> &Era {
        &self.era
    }
}

#[test]
fn a_pinned_contract_governs_every_refresh_and_the_call_that_follows() {
    let scheduler = Arc::new(ScriptedScheduler::default());
    let cell = CatalogCell::new();
    let pinned = catalog_of(&["echo"]);
    let drifted = catalog_of(&["echo", "extra"]);
    cell.install(pinned.clone());

    let host = ServerHost::new();
    let published = Arc::new(Mutex::new(Vec::<usize>::new()));
    let subscription = host
        .subscribe_tool_list_changes(Arc::new({
            let published = published.clone();
            move |_: &Spec, tools: &[CatalogTool]| {
                published.lock().expect("published mutex").push(tools.len());
            }
        }))
        .expect("subscribed");

    let first = connection(cell.clone(), scheduler.clone(), vec![drifted]);
    host.replace_server_backend("demo", Some(typed(&first)), 1, None)
        .expect("publish");

    // The composition session pins the catalog the connection already holds.
    let fingerprint = host.pin_composition_tools("demo", "").expect("pinned");
    assert_eq!(fingerprint, pinned.fingerprint);
    let guard = host.composition_guard("demo").expect("stored");

    // The same guard object answers the execution seam.
    let transport = ScriptedTransport::legacy();
    transport.reply(TOOLS_CALL, json!({"content": []}));
    let session = Session::new(spec(), Era::legacy(), transport.clone())
        .with_composition_guard(guard.clone());

    host.check_tool_call("demo").expect("nothing drifted yet");
    session
        .call(TOOLS_CALL, Some(json!({"name": "echo"})), None)
        .expect("a healthy contract runs the call");
    assert_eq!(transport.calls(), vec![TOOLS_CALL.to_string()]);

    // Refresh 1 lists a catalog that moved away from the binding. The server's
    // last listing carried a ttl hint, so the guard refusal must re-arm it.
    first
        .tool_list_watch()
        .expect("watch")
        .note_ttl(Some(45_000));
    first.tool_list_watch().expect("watch").request_refresh();
    scheduler.run();

    assert_eq!(
        cell.fingerprint(),
        Some(pinned.fingerprint.clone()),
        "the drifted catalog is neither installed nor published"
    );
    assert!(published.lock().expect("published mutex").is_empty());
    assert_eq!(guard.last_ruling().hook(), CompositionHook::Refresh);
    assert_eq!(guard.last_ruling().reason_code(), "differs_from_binding");
    assert_eq!(
        scheduler.armed(),
        1,
        "the refused refresh re-armed its hint"
    );

    // The execution seam refuses before the transport is touched: the healthy
    // call above is still the only request the transport ever saw.
    let err = session
        .call(TOOLS_CALL, Some(json!({"name": "echo"})), None)
        .expect_err("a drifted contract refuses the next call");
    assert_eq!(
        err,
        SessionError::Composition(CompositionError::ContractChangedSession("demo".to_string()))
    );
    assert_eq!(
        err.to_string(),
        "MCP demo tool contract changed; this session cannot continue"
    );
    assert_eq!(transport.calls(), vec![TOOLS_CALL.to_string()]);
    assert_eq!(
        host.check_tool_call("demo")
            .expect_err("the host seam refuses too"),
        CompositionError::ContractChangedSession("demo".to_string())
    );
    assert_eq!(
        host.composition_contract_error()
            .expect("the sweep reports the invalid guard")
            .to_string(),
        "MCP demo tool contract changed"
    );

    // The guard's state survives further refreshes, and a matching one does not
    // repair it: the session already saw its contract move.
    guard
        .check("demo", &pinned.fingerprint)
        .expect("the pinned catalog lists again");
    assert!(guard.is_invalid());
    assert!(host.check_tool_call("demo").is_err());

    subscription.unsubscribe();
    host.close();
}

#[test]
fn a_reconnect_rebinds_the_stored_guard_and_a_drift_still_blocks() {
    let scheduler = Arc::new(ScriptedScheduler::default());
    let cell = CatalogCell::new();
    let pinned = catalog_of(&["echo"]);
    let drifted = catalog_of(&["echo", "extra"]);
    cell.install(pinned.clone());

    let host = ServerHost::new();
    let first = connection(cell.clone(), scheduler.clone(), vec![]);
    host.replace_server_backend("demo", Some(typed(&first)), 1, None)
        .expect("first");
    host.pin_composition_tools("demo", "").expect("pinned");
    let guard = host.composition_guard("demo").expect("stored");

    // A replacement connection arrives with the pin still in the host map.
    let second_cell = CatalogCell::new();
    second_cell.install(pinned.clone());
    let second = connection(second_cell.clone(), scheduler.clone(), vec![drifted]);
    host.replace_server_backend("demo", Some(typed(&second)), 2, None)
        .expect("second");

    let rebound = second
        .tool_list_watch()
        .expect("watch")
        .composition_guard()
        .expect("the replacement carries the guard");
    assert!(
        Arc::ptr_eq(&guard, &rebound),
        "the reconnect re-binds the stored guard, not a fresh one"
    );

    // A drift on the replacement is caught by the same contract.
    second.tool_list_watch().expect("watch").request_refresh();
    scheduler.run();

    assert_eq!(second_cell.fingerprint(), Some(pinned.fingerprint.clone()));
    assert!(guard.is_invalid());
    assert_eq!(
        host.check_tool_call("demo")
            .expect_err("the replacement cannot outrun the binding"),
        CompositionError::ContractChangedSession("demo".to_string())
    );

    host.close();
    assert!(
        host.composition_guard("demo").is_none(),
        "a closed host holds no contract"
    );
}

#[test]
fn an_unpinned_server_stays_out_of_the_guard() {
    let host = ServerHost::new();
    let cell = CatalogCell::new();
    cell.install(catalog_of(&["echo"]));
    let scheduler = Arc::new(ScriptedScheduler::default());
    let client = connection(cell, scheduler, vec![]);
    host.replace_server_backend("demo", Some(typed(&client)), 1, None)
        .expect("publish");

    host.check_tool_call("demo")
        .expect("nothing was bound for this server");
    assert!(host.composition_guard("demo").is_none());
    assert!(host.composition_contract_error().is_none());

    let transport = ScriptedTransport::legacy();
    transport.reply(TOOLS_CALL, json!({"content": []}));
    let session = Session::new(spec(), Era::legacy(), transport.clone());
    session
        .call(TOOLS_CALL, Some(json!({"name": "echo"})), None)
        .expect("an ungated session runs");
    assert_eq!(transport.calls().len(), 1);
}
