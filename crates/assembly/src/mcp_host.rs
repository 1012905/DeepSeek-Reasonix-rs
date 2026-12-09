//! Host MCP assembly: the live server host, its catalog gate, and the clock
//! they run on (MCP-028, MCP-035).
//!
//! Parity target: the host-level halves of `internal/ext/plugin/host.go`
//! (`Host.SubscribeToolListChanges`, `Host.bindToolListChanges`,
//! `Host.ReplaceServerBackend`) that the reference boot sequence binds once the
//! process and network transports exist.
//!
//! The desktop launch runs that stage ([`launch`]) and keeps the result in
//! `host::HostBoot`, so the subscription to catalog changes is taken at launch
//! rather than by whichever pane happens to ask first.
//!
//! Everything here is a *binding*: the state machines live in `reasonix-ext`
//! and are driven by fakes there. This module is the one place a running host
//! chooses a real clock, so a caller cannot build a [`ToolListWatch`] that
//! silently never re-reads because nobody armed its `ttlMs` timer.

use std::sync::{Arc, Mutex};

use reasonix_ext::mcp::catalog_gate::{
    CatalogCell, CatalogChanged, CatalogReader, RefreshScheduler, RefreshWait, ThreadScheduler,
    ThreadWait, ToolListSubscription, ToolListWatch,
};
use reasonix_ext::mcp::lifecycle::Spec;
use reasonix_ext::mcp::notifications::SharedRouter;
use reasonix_ext::mcp::proxy::{HostedClient, ProxyError, ServerHost};
use reasonix_ext::mcp::registration_scope::RegistrationScope;
use reasonix_serve::sink::Event;

use crate::emit::PaneKit;

/// The kind a catalog change is announced under. The ext status ledger owns
/// the literal, so the frame a pane reads and the event that ledger emits can
/// never drift apart.
pub const MCP_SURFACE_READY: &str = reasonix_ext::mcp::status::KIND_MCP_SURFACE_READY;

/// The `LaunchMcp` stage of the desktop launch: the host's MCP surface bound to
/// the wall clock, and the panes its catalog changes are republished to.
///
/// The boot lane builds the same host ([`McpHostAssembly::new`]); the desktop
/// host additionally owns the panes, because the kit is what mints them.
pub fn launch(kit: &Arc<PaneKit>) -> Arc<McpHostAssembly> {
    let assembly = Arc::new(McpHostAssembly::new());
    assembly.follow_panes(kit.panes());
    assembly
}

/// The host's MCP surface over one process-wide server host.
pub struct McpHostAssembly {
    host: Arc<ServerHost>,
    scheduler: Arc<dyn RefreshScheduler>,
    wait: Arc<dyn RefreshWait>,
    link: Mutex<Option<ToolListSubscription>>,
}

impl Default for McpHostAssembly {
    fn default() -> Self {
        Self::new()
    }
}

impl McpHostAssembly {
    /// Binds the wall clock: one thread per refresh cycle, one per armed
    /// `ttlMs` timer.
    pub fn new() -> Self {
        Self::with_clock(Arc::new(ThreadScheduler), Arc::new(ThreadWait))
    }

    /// Binds a different clock. A test uses this to drive the cycle without
    /// sleeping; a host never does.
    pub fn with_clock(scheduler: Arc<dyn RefreshScheduler>, wait: Arc<dyn RefreshWait>) -> Self {
        Self {
            host: ServerHost::new(),
            scheduler,
            wait,
            link: Mutex::new(None),
        }
    }

    pub fn host(&self) -> Arc<ServerHost> {
        self.host.clone()
    }

    /// Makes this host republish every catalog change to the panes a launch
    /// minted, so a pane refetches the MCP surface it is showing (Go
    /// `publishToolListChange`).
    ///
    /// One link per host, taken at launch: a second call is a no-op rather than
    /// a second subscriber, and the host keeps the subscription until it
    /// closes. A closed host hands back `None` and no announcement happens.
    pub fn follow_panes(&self, panes: Arc<crate::emit::PaneBus>) {
        let mut link = self.link.lock().expect("surface link mutex");
        if link.is_some() {
            return;
        }
        *link = self.host.subscribe_tool_list_changes(Arc::new(
            move |_: &Spec, _: &[reasonix_ext::mcp::catalog::CatalogTool]| {
                panes.announce(Event {
                    kind: MCP_SURFACE_READY.to_owned(),
                    ..Event::default()
                });
            },
        ));
    }

    /// Registers a host-wide subscriber to catalog changes. `None` means the
    /// host is closed; the reference hands back a no-op unsubscribe there.
    pub fn subscribe_tool_list_changes(
        &self,
        callback: CatalogChanged,
    ) -> Option<ToolListSubscription> {
        self.host.subscribe_tool_list_changes(callback)
    }

    /// Builds the per-connection freshness state on the host's clock. The
    /// binding is what `replace_server_backend` publishes and starts.
    pub fn watch(
        &self,
        spec: Spec,
        router: Option<Arc<SharedRouter>>,
        declared: bool,
        reader: Arc<dyn CatalogReader>,
        cell: Arc<CatalogCell>,
    ) -> Arc<ToolListWatch> {
        ToolListWatch::new(
            spec,
            router,
            declared,
            reader,
            cell,
            self.scheduler.clone(),
            self.wait.clone(),
        )
    }

    /// Publishes a connection behind its stable proxy (MCP-035).
    pub fn replace_server_backend(
        &self,
        name: &str,
        next: Option<Arc<dyn HostedClient>>,
        generation: u64,
        scope: Option<&RegistrationScope>,
    ) -> Result<(), ProxyError> {
        self.host
            .replace_server_backend(name, next, generation, scope)
    }

    /// Aborts in-flight calls before a generation drain.
    pub fn cancel_in_flight(&self) {
        self.host.cancel_in_flight();
    }

    /// Closes every connection, every proxy, and every subscriber.
    pub fn close(&self) {
        self.host.close();
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::time::{Duration, Instant};

    use serde_json::json;

    use reasonix_ext::mcp::catalog::{
        CatalogFailure, CatalogTool, ToolCatalog, build_tool_catalog,
    };
    use reasonix_ext::mcp::catalog_gate::CatalogRead;
    use reasonix_ext::mcp::types::McpTool;

    use super::*;

    struct FakeClient {
        name: String,
        closes: Arc<AtomicUsize>,
        closed: AtomicBool,
        watch: Option<Arc<ToolListWatch>>,
    }

    impl FakeClient {
        fn watched(name: &str, watch: Arc<ToolListWatch>) -> Arc<Self> {
            Arc::new(Self {
                name: name.to_string(),
                closes: Arc::new(AtomicUsize::new(0)),
                closed: AtomicBool::new(false),
                watch: Some(watch),
            })
        }

        fn closes(&self) -> usize {
            self.closes.load(Ordering::SeqCst)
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
            if !self.closed.swap(true, Ordering::SeqCst) {
                self.closes.fetch_add(1, Ordering::SeqCst);
            }
        }
    }

    fn spec() -> Spec {
        let mut spec = Spec::new("demo");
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
            build_tool_catalog(&spec(), &listed_refs, &|schema| Ok(schema.clone()));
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

    fn reader(names: &'static [&'static str]) -> Arc<dyn CatalogReader> {
        Arc::new(move || Ok(CatalogRead::new(catalog(names), Some(30_000))))
    }

    fn heard_counter() -> (CatalogChanged, Arc<AtomicUsize>) {
        let heard = Arc::new(AtomicUsize::new(0));
        let callback = {
            let heard = heard.clone();
            Arc::new(move |_: &Spec, tools: &[CatalogTool]| {
                heard.fetch_add(tools.len(), Ordering::SeqCst);
            }) as CatalogChanged
        };
        (callback, heard)
    }

    fn wait_until(deadline: Duration, mut done: impl FnMut() -> bool) -> bool {
        let until = Instant::now() + deadline;
        while Instant::now() < until {
            if done() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        done()
    }

    #[test]
    fn the_assembly_binds_the_wall_clock_so_a_notice_really_lists() {
        let assembly = McpHostAssembly::new();
        let (callback, heard) = heard_counter();
        let _subscription = assembly
            .subscribe_tool_list_changes(callback)
            .expect("an open host takes subscribers");

        let router = Arc::new(SharedRouter::new());
        let cell = CatalogCell::new();
        let watch = assembly.watch(
            spec(),
            Some(router.clone()),
            true,
            reader(&["echo", "search"]),
            cell.clone(),
        );
        let client = FakeClient::watched("demo", watch.clone());
        assembly
            .replace_server_backend("demo", Some(client), 1, None)
            .expect("publish the connection");

        // A notice on the router the binding registered starts a cycle on the
        // real scheduler; the debounce wait and the listing are on the clock.
        router.dispatch("notifications/tools/list_changed", &json!({}));

        assert!(
            wait_until(Duration::from_secs(2), || heard.load(Ordering::SeqCst) >= 2),
            "the wall clock ran the cycle and the host gate published it"
        );
        assert!(cell.is_listed(), "the connection installed its catalog");
        assert_eq!(cell.tools().len(), 2);
        assert_eq!(
            assembly
                .host()
                .proxy("demo")
                .expect("proxy")
                .client()
                .map(|c| c.name().to_string()),
            Some("demo".to_string()),
            "the client stays published while it refreshes"
        );
        watch.stop();
        assembly.close();
    }

    #[test]
    fn the_assembly_publishes_a_stable_proxy_across_replacements() {
        let assembly = McpHostAssembly::new();
        let first = FakeClient::watched(
            "demo",
            assembly.watch(spec(), None, false, reader(&["echo"]), CatalogCell::new()),
        );
        assembly
            .replace_server_backend("demo", Some(first.clone()), 1, None)
            .expect("first");
        assert_eq!(
            assembly.host().proxy("demo").expect("proxy").name(),
            "demo",
            "the name the model sees is owned by the proxy, not the connection"
        );

        let second = FakeClient::watched(
            "demo",
            assembly.watch(spec(), None, false, reader(&["echo"]), CatalogCell::new()),
        );
        assembly
            .replace_server_backend("demo", Some(second.clone()), 2, None)
            .expect("second");
        assert_eq!(assembly.host().client_count(), 1);
        assert_eq!(
            assembly.host().proxy("demo").expect("proxy").generation(),
            2
        );
        assert_eq!(first.closes(), 1, "the displaced connection is closed");

        assembly.cancel_in_flight();
        assert_eq!(second.closes(), 1, "a drain closes the live connection");
        assert_eq!(
            assembly.host().client_count(),
            1,
            "a drain does not unpublish"
        );
    }

    #[test]
    fn a_closed_assembly_takes_no_subscriber_and_closes_its_connections() {
        let assembly = McpHostAssembly::new();
        let (callback, heard) = heard_counter();
        let subscription = assembly
            .subscribe_tool_list_changes(callback)
            .expect("subscribed");
        let client = FakeClient::watched(
            "demo",
            assembly.watch(spec(), None, false, reader(&["echo"]), CatalogCell::new()),
        );
        assembly
            .replace_server_backend("demo", Some(client.clone()), 1, None)
            .expect("publish");

        assembly.close();

        assert!(assembly.host().is_closed());
        assert_eq!(client.closes(), 1);
        assert!(!subscription.is_active());
        assert!(
            assembly
                .subscribe_tool_list_changes(Arc::new(|_: &Spec, _: &[CatalogTool]| {}))
                .is_none()
        );
        assert_eq!(heard.load(Ordering::SeqCst), 0);
        assembly.close();
        assert_eq!(client.closes(), 1, "close is idempotent");
    }

    #[test]
    fn a_catalog_that_never_read_back_is_reported_to_nobody() {
        let assembly = McpHostAssembly::new();
        let (callback, heard) = heard_counter();
        let _subscription = assembly
            .subscribe_tool_list_changes(callback)
            .expect("subscribed");
        let failing: Arc<dyn CatalogReader> =
            Arc::new(|| -> Result<CatalogRead, CatalogFailure> {
                Err(CatalogFailure::Names("boom".into()))
            });
        let watch = assembly.watch(spec(), None, false, failing, CatalogCell::new());
        assembly
            .replace_server_backend(
                "demo",
                Some(FakeClient::watched("demo", watch.clone())),
                1,
                None,
            )
            .expect("publish");

        watch.request_refresh();
        assert!(
            wait_until(Duration::from_secs(2), || {
                let watch = watch.clone();
                !watch.is_running() && watch.revision() == 1
            }),
            "the cycle finished on the real clock"
        );
        assert_eq!(
            heard.load(Ordering::SeqCst),
            0,
            "a failed read publishes nothing"
        );
        assert_eq!(
            watch.armed_ttl_ms(),
            0,
            "with no hint ever seen there is no retry to arm"
        );
        assembly.close();
    }

    #[test]
    fn the_launch_takes_one_pane_link_and_a_second_call_changes_nothing() {
        let kit = Arc::new(crate::emit::PaneKit::with_approval(false, None));
        let assembly = launch(&kit);
        assert_eq!(
            assembly.host().gate().subscriber_count(),
            1,
            "the launch subscribes the pane bus at boot, not on first notice"
        );

        // A later caller cannot smuggle in a second subscriber: the link is
        // part of the launch, not of every pane that opens.
        assembly.follow_panes(kit.panes());
        assert_eq!(assembly.host().gate().subscriber_count(), 1);

        assembly.close();
        assert_eq!(assembly.host().gate().subscriber_count(), 0);
    }

    #[test]
    fn a_closed_host_links_no_pane() {
        let assembly = McpHostAssembly::new();
        assembly.close();
        assembly.follow_panes(crate::emit::PaneBus::new());
        assert_eq!(
            assembly.host().gate().subscriber_count(),
            0,
            "a closed host has no catalog left to announce"
        );
    }
}
