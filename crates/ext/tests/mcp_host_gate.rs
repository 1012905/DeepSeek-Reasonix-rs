//! The host-level tool-list subscription gate and the stable server proxy
//! (MCP-028, MCP-035).
//!
//! Oracle: `internal/ext/plugin/tool_list_changed.go` (host half) and
//! `proxy.go`. Contract `docs/contracts/mcp.md` §23 and §29.
//!
//! No subprocess is involved: the client, the clock and the catalog reader are
//! doubles, so the gate's identity rules and the proxy's lifecycle are pinned
//! without a live server.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use serde_json::json;

use reasonix_ext::mcp::catalog::{
    CatalogFailure, CatalogTool, TOOL_LIST_CHANGED_METHOD, ToolCatalog, build_tool_catalog,
};
use reasonix_ext::mcp::catalog_gate::{
    CatalogCell, CatalogRead, CatalogReader, RefreshScheduler, RefreshWait, TimerStop,
    ToolListWatch,
};
use reasonix_ext::mcp::lifecycle::Spec;
use reasonix_ext::mcp::notifications::SharedRouter;
use reasonix_ext::mcp::proxy::{HostedClient, ProxyError, ServerHost};
use reasonix_ext::mcp::registration_scope::RegistrationScope;
use reasonix_ext::mcp::types::McpTool;

type QueuedTimer = (u64, Box<dyn FnOnce() + Send + Sync>, Arc<AtomicBool>);

/// A scheduler the test drives instead of sleeping.
#[derive(Default)]
struct ManualScheduler {
    spawned: Mutex<Vec<Box<dyn FnOnce() + Send + Sync>>>,
    timers: Mutex<Vec<QueuedTimer>>,
}

impl ManualScheduler {
    fn run(&self) {
        loop {
            let run = self.spawned.lock().expect("scheduler mutex").pop();
            let Some(run) = run else { return };
            run();
        }
    }

    fn armed_ms(&self) -> Vec<u64> {
        self.timers
            .lock()
            .expect("scheduler mutex")
            .iter()
            .map(|(ms, _, _)| *ms)
            .collect()
    }

    fn fire_last(&self) {
        let timer = self.timers.lock().expect("scheduler mutex").pop();
        if let Some((_, run, _)) = timer {
            run();
        }
    }
}

impl RefreshScheduler for ManualScheduler {
    fn spawn(&self, run: Box<dyn FnOnce() + Send + Sync>) {
        self.spawned.lock().expect("scheduler mutex").push(run);
    }

    fn after(&self, delay_ms: u64, run: Box<dyn FnOnce() + Send + Sync>) -> TimerStop {
        let cancelled = Arc::new(AtomicBool::new(false));
        self.timers
            .lock()
            .expect("scheduler mutex")
            .push((delay_ms, run, cancelled.clone()));
        TimerStop::new(move || cancelled.store(true, Ordering::SeqCst))
    }
}

struct ImmediateWait;

impl RefreshWait for ImmediateWait {
    fn wait(&self, _delay_ms: u64, cancelled: &AtomicBool) -> bool {
        !cancelled.load(Ordering::SeqCst)
    }
}

struct Clock {
    scheduler: Arc<ManualScheduler>,
}

impl Clock {
    fn new() -> Self {
        Self {
            scheduler: Arc::new(ManualScheduler::default()),
        }
    }

    fn scheduler(&self) -> Arc<dyn RefreshScheduler> {
        self.scheduler.clone()
    }

    fn wait(&self) -> Arc<dyn RefreshWait> {
        Arc::new(ImmediateWait)
    }

    fn run(&self) {
        self.scheduler.run();
    }
}

fn spec(name: &str) -> Spec {
    let mut spec = Spec::new(name);
    spec.workspace_root = "/home/reasonix/project".to_string();
    spec
}

fn catalog(names: &[&str]) -> ToolCatalog {
    let listed: Vec<McpTool> = names
        .iter()
        .map(|name| McpTool {
            name: (*name).to_string(),
            input_schema: Some(json!({"type": "object"})),
            ..Default::default()
        })
        .collect();
    let listed_refs: Vec<&McpTool> = listed.iter().collect();
    let (infos, tools) =
        build_tool_catalog(&spec("demo"), &listed_refs, &|schema| Ok(schema.clone()));
    ToolCatalog {
        fingerprint: tools
            .iter()
            .map(|tool| format!("{}:{}", tool.name, tool.schema))
            .collect::<Vec<_>>()
            .join("|"),
        infos,
        tools,
        held: Vec::new(),
        followed: Vec::new(),
    }
}

fn reader(read: Result<CatalogRead, CatalogFailure>) -> Arc<dyn CatalogReader> {
    let read = Arc::new(Mutex::new(Some(read)));
    Arc::new(move || {
        read.lock()
            .expect("reader mutex")
            .take()
            .unwrap_or_else(|| Err(CatalogFailure::Names("read once".into())))
    })
}

/// A declaration-compatible client double: what the host sees of a connection.
struct FakeClient {
    name: String,
    closes: Arc<AtomicUsize>,
    closed: AtomicBool,
    watch: Option<Arc<ToolListWatch>>,
}

impl FakeClient {
    fn new(name: &str) -> Arc<Self> {
        Arc::new(Self {
            name: name.to_string(),
            closes: Arc::new(AtomicUsize::new(0)),
            closed: AtomicBool::new(false),
            watch: None,
        })
    }

    fn closes(&self) -> usize {
        self.closes.load(Ordering::SeqCst)
    }

    fn with_watch(name: &str, watch: Arc<ToolListWatch>) -> Arc<Self> {
        Arc::new(Self {
            name: name.to_string(),
            closes: Arc::new(AtomicUsize::new(0)),
            closed: AtomicBool::new(false),
            watch: Some(watch),
        })
    }
}

impl HostedClient for FakeClient {
    fn name(&self) -> &str {
        &self.name
    }

    fn tool_list_watch(&self) -> Option<Arc<ToolListWatch>> {
        self.watch.clone()
    }

    fn close(&self) {
        // Idempotent, as the host may reach a connection through its proxy and
        // through its client slice.
        if !self.closed.swap(true, Ordering::SeqCst) {
            self.closes.fetch_add(1, Ordering::SeqCst);
        }
    }
}

fn typed(client: &Arc<FakeClient>) -> Arc<dyn HostedClient> {
    client.clone()
}

fn watch(
    clock: &Clock,
    name: &str,
    declared: bool,
    router: Option<Arc<SharedRouter>>,
    cell: Arc<CatalogCell>,
    read: Result<CatalogRead, CatalogFailure>,
) -> Arc<ToolListWatch> {
    ToolListWatch::new(
        spec(name),
        router,
        declared,
        reader(read),
        cell,
        clock.scheduler(),
        clock.wait(),
    )
}

#[test]
fn a_live_connection_publishes_its_refreshed_catalog_to_every_subscriber() {
    let host = ServerHost::new();
    let clock = Clock::new();
    let heard = Arc::new(Mutex::new(Vec::new()));
    let subscriber = {
        let heard = heard.clone();
        Arc::new(move |spec: &Spec, tools: &[CatalogTool]| {
            heard
                .lock()
                .expect("heard mutex")
                .push((spec.name.clone(), tools.len()));
        }) as reasonix_ext::mcp::catalog_gate::CatalogChanged
    };
    let subscription = host
        .subscribe_tool_list_changes(subscriber)
        .expect("an open host takes subscribers");

    let client = FakeClient::with_watch(
        "demo",
        watch(
            &clock,
            "demo",
            true,
            Some(Arc::new(SharedRouter::new())),
            CatalogCell::new(),
            Ok(CatalogRead::new(catalog(&["echo", "search"]), None)),
        ),
    );
    host.replace_server_backend("demo", Some(typed(&client)), 1, None)
        .expect("publish the connection");

    client.tool_list_watch().expect("watch").request_refresh();
    clock.run();

    assert_eq!(
        heard.lock().expect("heard mutex").as_slice(),
        [("demo".to_string(), 2)],
        "the host gate hands the spec and the refreshed tools to the subscriber"
    );
    let cell = client.tool_list_watch().expect("watch").cell().clone();
    assert_eq!(
        cell.tools().len(),
        2,
        "the connection installed the catalog"
    );
    subscription.unsubscribe();
}

#[test]
fn a_replaced_connection_cannot_publish_over_its_successor() {
    let host = ServerHost::new();
    let clock = Clock::new();
    let heard = Arc::new(AtomicUsize::new(0));
    let subscriber = {
        let heard = heard.clone();
        Arc::new(move |_: &Spec, _: &[CatalogTool]| {
            heard.fetch_add(1, Ordering::SeqCst);
        }) as reasonix_ext::mcp::catalog_gate::CatalogChanged
    };
    let _subscription = host
        .subscribe_tool_list_changes(subscriber)
        .expect("subscribed");

    let first = FakeClient::with_watch(
        "demo",
        watch(
            &clock,
            "demo",
            true,
            Some(Arc::new(SharedRouter::new())),
            CatalogCell::new(),
            Ok(CatalogRead::new(catalog(&["echo"]), None)),
        ),
    );
    host.replace_server_backend("demo", Some(typed(&first)), 1, None)
        .expect("first");
    first.tool_list_watch().expect("watch").request_refresh();
    clock.run();
    assert_eq!(heard.load(Ordering::SeqCst), 1);

    let second = FakeClient::with_watch(
        "demo",
        watch(
            &clock,
            "demo",
            true,
            Some(Arc::new(SharedRouter::new())),
            CatalogCell::new(),
            Ok(CatalogRead::new(catalog(&["echo"]), None)),
        ),
    );
    host.replace_server_backend("demo", Some(typed(&second)), 2, None)
        .expect("second");

    // The replaced connection's straggler notice finds a live client that is
    // not it, so it publishes nothing.
    first.tool_list_watch().expect("watch").request_refresh();
    clock.run();
    assert_eq!(
        heard.load(Ordering::SeqCst),
        1,
        "only a connection the host still holds may publish"
    );

    // And the successor does publish.
    second.tool_list_watch().expect("watch").request_refresh();
    clock.run();
    assert_eq!(heard.load(Ordering::SeqCst), 2);
}

#[test]
fn a_detached_connection_publishes_nothing() {
    let host = ServerHost::new();
    let clock = Clock::new();
    let heard = Arc::new(AtomicUsize::new(0));
    let subscriber = {
        let heard = heard.clone();
        Arc::new(move |_: &Spec, _: &[CatalogTool]| {
            heard.fetch_add(1, Ordering::SeqCst);
        }) as reasonix_ext::mcp::catalog_gate::CatalogChanged
    };
    let _subscription = host
        .subscribe_tool_list_changes(subscriber)
        .expect("subscribed");
    let client = FakeClient::with_watch(
        "demo",
        watch(
            &clock,
            "demo",
            true,
            Some(Arc::new(SharedRouter::new())),
            CatalogCell::new(),
            Ok(CatalogRead::new(catalog(&["echo"]), None)),
        ),
    );
    host.replace_server_backend("demo", Some(typed(&client)), 1, None)
        .expect("publish");
    host.replace_server_backend("demo", None, 2, None)
        .expect("detach");

    client.tool_list_watch().expect("watch").request_refresh();
    clock.run();
    assert_eq!(heard.load(Ordering::SeqCst), 0);
    assert_eq!(client.closes(), 1, "a detach closes the connection");
}

#[test]
fn a_closed_host_drops_its_subscribers_and_takes_no_more() {
    let host = ServerHost::new();
    let heard = Arc::new(AtomicUsize::new(0));
    let subscriber = {
        let heard = heard.clone();
        Arc::new(move |_: &Spec, _: &[CatalogTool]| {
            heard.fetch_add(1, Ordering::SeqCst);
        }) as reasonix_ext::mcp::catalog_gate::CatalogChanged
    };
    let subscription = host
        .subscribe_tool_list_changes(subscriber)
        .expect("subscribed");

    host.close();

    assert!(host.is_closed());
    assert!(!subscription.is_active(), "a closed host unsubscribes");
    assert_eq!(host.gate().subscriber_count(), 0);
    assert!(
        host.subscribe_tool_list_changes(Arc::new(|_: &Spec, _: &[CatalogTool]| {}))
            .is_none(),
        "a closed host registers nobody"
    );
    assert_eq!(
        host.gate()
            .publish(&spec("demo"), &catalog(&["echo"]).tools),
        0
    );
    assert_eq!(heard.load(Ordering::SeqCst), 0);
}

#[test]
fn an_undeclared_connection_watches_no_notices_but_still_refreshes_on_its_ttl() {
    let host = ServerHost::new();
    let clock = Clock::new();
    let router = Arc::new(SharedRouter::new());
    let heard = Arc::new(AtomicUsize::new(0));
    let subscriber = {
        let heard = heard.clone();
        Arc::new(move |_: &Spec, _: &[CatalogTool]| {
            heard.fetch_add(1, Ordering::SeqCst);
        }) as reasonix_ext::mcp::catalog_gate::CatalogChanged
    };
    let _subscription = host
        .subscribe_tool_list_changes(subscriber)
        .expect("subscribed");
    let client = FakeClient::with_watch(
        "demo",
        watch(
            &clock,
            "demo",
            false,
            Some(router.clone()),
            CatalogCell::new(),
            Ok(CatalogRead::new(catalog(&["echo"]), None)),
        ),
    );
    host.replace_server_backend("demo", Some(typed(&client)), 1, None)
        .expect("publish");

    router.dispatch(TOOL_LIST_CHANGED_METHOD, &json!({}));
    assert_eq!(
        client.tool_list_watch().expect("watch").revision(),
        0,
        "a server that declared nothing is not watched"
    );

    // The ttl half stands on its own: a server that cannot announce changes
    // says how long its list holds instead.
    let watch = client.tool_list_watch().expect("watch");
    watch.note_ttl(Some(30_000));
    assert_eq!(clock.scheduler.armed_ms(), vec![30_000]);
    clock.scheduler.fire_last();
    clock.run();
    assert_eq!(heard.load(Ordering::SeqCst), 1);
}

#[test]
fn a_backend_is_published_under_the_host_lock_with_its_proxy_and_its_slice() {
    let host = ServerHost::new();
    let first = FakeClient::new("demo");
    host.replace_server_backend("demo", Some(typed(&first)), 7, None)
        .expect("first");
    assert_eq!(host.client_count(), 1);
    assert_eq!(
        host.proxy("demo").expect("proxy").generation(),
        7,
        "the generation is published beside the backend"
    );
    assert!(Arc::ptr_eq(
        &host.lookup_client("demo").expect("lookup"),
        &typed(&first)
    ));

    let second = FakeClient::new("demo");
    host.replace_server_backend("demo", Some(typed(&second)), 8, None)
        .expect("second");
    assert_eq!(
        host.client_count(),
        1,
        "one entry per name, not one per replace"
    );
    assert_eq!(host.server_names(), vec!["demo".to_string()]);
    assert!(Arc::ptr_eq(
        &host.lookup_client("demo").expect("lookup"),
        &typed(&second)
    ));
    assert_eq!(first.closes(), 1, "the displaced backend is closed");
    assert_eq!(second.closes(), 0);
}

#[test]
fn the_same_backend_re_published_is_neither_closed_nor_registered_twice() {
    let host = ServerHost::new();
    let client = FakeClient::new("demo");
    host.replace_server_backend("demo", Some(typed(&client)), 1, None)
        .expect("first");
    host.replace_server_backend("demo", Some(typed(&client)), 1, None)
        .expect("same instance");
    assert_eq!(host.client_count(), 1);
    assert_eq!(client.closes(), 0);
}

#[test]
fn a_refused_replace_closes_the_candidate_and_leaves_the_live_one() {
    let host = ServerHost::new();
    let live = FakeClient::new("demo");
    host.replace_server_backend("demo", Some(typed(&live)), 1, None)
        .expect("live");

    let scope = RegistrationScope::new(1);
    scope.abort();
    let candidate = FakeClient::new("demo");
    let err = host
        .replace_server_backend("demo", Some(typed(&candidate)), 2, Some(&scope))
        .expect_err("an aborted scope refuses");
    assert_eq!(err, ProxyError::RegistrationScopeAborted);
    assert_eq!(candidate.closes(), 1);
    assert_eq!(live.closes(), 0);
    assert!(Arc::ptr_eq(
        &host.lookup_client("demo").expect("lookup"),
        &typed(&live)
    ));

    host.close();
    let late = FakeClient::new("demo");
    let err = host
        .replace_server_backend("demo", Some(typed(&late)), 3, None)
        .expect_err("a closed host refuses");
    assert_eq!(err, ProxyError::HostClosed);
    assert_eq!(late.closes(), 1);
}

#[test]
fn a_drain_closes_backends_without_unpublishing_them() {
    let host = ServerHost::new();
    let a = FakeClient::new("a");
    let b = FakeClient::new("b");
    host.replace_server_backend("a", Some(typed(&a)), 1, None)
        .expect("a");
    host.replace_server_backend("b", Some(typed(&b)), 1, None)
        .expect("b");

    host.cancel_in_flight();

    assert_eq!(a.closes(), 1);
    assert_eq!(b.closes(), 1);
    assert_eq!(
        host.client_count(),
        2,
        "a generation drain aborts calls without changing what is published"
    );
}

#[test]
fn an_observer_never_sees_a_proxy_without_its_client_entry() {
    let host = ServerHost::new();
    let base = FakeClient::new("demo");
    host.replace_server_backend("demo", Some(typed(&base)), 1, None)
        .expect("baseline");

    let torn = Arc::new(AtomicUsize::new(0));
    let stop = Arc::new(AtomicBool::new(false));
    let observer = {
        let host = host.clone();
        let torn = torn.clone();
        let stop = stop.clone();
        std::thread::spawn(move || {
            while !stop.load(Ordering::SeqCst) {
                // Every read here settles under one lock. Comparing two of them
                // against each other tears on this thread's side and charges
                // the host for a publish it never split.
                let published = host.proxy("demo").and_then(|proxy| proxy.client());
                let looks_up = host.lookup_client("demo");
                let entries = host.client_count();
                if published.is_none() || looks_up.is_none() || entries != 1 {
                    torn.fetch_add(1, Ordering::SeqCst);
                }
            }
        })
    };

    for generation in 2..12u64 {
        let next = FakeClient::new("demo");
        host.replace_server_backend("demo", Some(typed(&next)), generation, None)
            .expect("replace");
    }
    stop.store(true, Ordering::SeqCst);
    observer.join().expect("observer");

    assert_eq!(
        torn.load(Ordering::SeqCst),
        0,
        "a replace never leaves the proxy, its backend and its client entry out of step"
    );
    assert_eq!(host.client_count(), 1);
}

#[test]
fn a_catalog_that_moved_replaces_the_installed_one() {
    let host = ServerHost::new();
    let clock = Clock::new();
    let cell = CatalogCell::new();
    let reads: Arc<Mutex<VecDeque<ToolCatalog>>> = Arc::new(Mutex::new(VecDeque::from(vec![
        catalog(&["echo"]),
        catalog(&["echo", "search"]),
    ])));
    let reader: Arc<dyn CatalogReader> = {
        let reads = reads.clone();
        Arc::new(move || read_next(&reads))
    };
    let watch = ToolListWatch::new(
        spec("demo"),
        None,
        false,
        reader,
        cell.clone(),
        clock.scheduler(),
        clock.wait(),
    );
    let client = FakeClient::with_watch("demo", watch.clone());
    host.replace_server_backend("demo", Some(typed(&client)), 1, None)
        .expect("publish");

    watch.request_refresh();
    clock.run();
    assert_eq!(cell.tools().len(), 1);

    watch.request_refresh();
    clock.run();
    assert_eq!(cell.tools().len(), 2, "the second read moved the catalog");
}

fn read_next(reads: &Arc<Mutex<VecDeque<ToolCatalog>>>) -> Result<CatalogRead, CatalogFailure> {
    let mut reads = reads.lock().expect("reads mutex");
    match reads.pop_front() {
        Some(catalog) => Ok(CatalogRead::new(catalog, None)),
        None => Err(CatalogFailure::Names("script exhausted".into())),
    }
}
