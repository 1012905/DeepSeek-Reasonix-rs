//! The desktop launch's MCP surface, driven end to end: the production stage
//! builds the host, a `notifications/tools/list_changed` notice reaches the
//! panes that host was launched with, and the backend the host serves follows a
//! rebinding.
//!
//! Everything here goes through public API only: a test double cannot reach
//! state a production caller could not.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use serde_json::json;

use reasonix_assembly::emit::PaneKit;
use reasonix_assembly::mcp_host::{MCP_SURFACE_READY, McpHostAssembly, launch};
use reasonix_ext::mcp::catalog::{ToolCatalog, build_tool_catalog};
use reasonix_ext::mcp::lifecycle::Spec;
use reasonix_ext::mcp::notifications::SharedRouter;
use reasonix_ext::mcp::proxy::HostedClient;
use reasonix_ext::mcp::types::McpTool;
use reasonix_ext::mcp::{CatalogCell, CatalogRead, CatalogReader, ToolListWatch};
use reasonix_serve::broadcaster::{Subscription, SubscriptionMode};
use reasonix_session::hub::RuntimeKitFactory;

struct FakeClient {
    name: String,
    closes: Arc<AtomicUsize>,
    closed: AtomicBool,
    watch: Option<Arc<ToolListWatch>>,
}

impl FakeClient {
    fn watched(name: &str, watch: Arc<ToolListWatch>) -> Arc<Self> {
        Arc::new(Self {
            name: name.to_owned(),
            closes: Arc::new(AtomicUsize::new(0)),
            closed: AtomicBool::new(false),
            watch: Some(watch),
        })
    }

    fn closes(&self) -> usize {
        self.closes.load(Ordering::SeqCst)
    }

    fn typed(client: &Arc<Self>) -> Arc<dyn HostedClient> {
        client.clone()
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
    spec.workspace_root = "/home/reasonix/project".to_owned();
    spec
}

fn catalog(names: &[&str]) -> ToolCatalog {
    let spec = spec();
    let listed: Vec<McpTool> = names
        .iter()
        .map(|name| McpTool {
            name: (*name).to_owned(),
            input_schema: Some(json!({"type": "object"})),
            ..McpTool::default()
        })
        .collect();
    let listed_refs: Vec<&McpTool> = listed.iter().collect();
    let (infos, tools) = build_tool_catalog(&spec, &listed_refs, &|schema| Ok(schema.clone()));
    let fingerprint = tools
        .iter()
        .map(|tool| format!("{}:{}", tool.name, tool.schema))
        .collect::<Vec<_>>()
        .join("|");
    ToolCatalog {
        infos,
        tools,
        held: Vec::new(),
        followed: Vec::new(),
        fingerprint,
    }
}

fn listing(names: &[&str]) -> Arc<dyn CatalogReader> {
    let catalog = catalog(names);
    Arc::new(move || Ok(CatalogRead::new(catalog.clone(), Some(30_000))))
}

async fn next_frame(frames: &mut Subscription) -> serde_json::Value {
    let frame = tokio::time::timeout(Duration::from_secs(5), frames.recv())
        .await
        .expect("a frame reaches the pane")
        .expect("the pane stream is live");
    serde_json::from_slice(&frame.data).expect("a wire frame")
}

#[tokio::test]
async fn a_catalog_notice_on_the_launched_host_reaches_the_panes_it_follows() {
    let kit = Arc::new(PaneKit::with_approval(false, None));
    let pane = kit.kit();
    let mut frames = pane.broadcaster.subscribe(SubscriptionMode::From(0));
    let mcp: Arc<McpHostAssembly> = launch(&kit);

    let cell = CatalogCell::new();
    let router = Arc::new(SharedRouter::new());
    let watch = mcp.watch(
        spec(),
        Some(router.clone()),
        true,
        listing(&["echo", "search"]),
        cell.clone(),
    );
    let client = FakeClient::watched("demo", watch.clone());
    mcp.replace_server_backend("demo", Some(FakeClient::typed(&client)), 1, None)
        .expect("the launch publishes a connection");

    router.dispatch("notifications/tools/list_changed", &json!({}));

    let wire = next_frame(&mut frames).await;
    assert_eq!(wire["kind"], MCP_SURFACE_READY);
    assert!(
        cell.is_listed(),
        "the notice ran the cycle and installed the catalog"
    );
    assert_eq!(cell.tools().len(), 2);

    watch.stop();
    mcp.close();
}

#[tokio::test]
async fn the_launched_host_serves_the_backend_it_rebound_to() {
    let kit = Arc::new(PaneKit::with_approval(false, None));
    let pane = kit.kit();
    let mut frames = pane.broadcaster.subscribe(SubscriptionMode::From(0));
    let mcp: Arc<McpHostAssembly> = launch(&kit);

    let first_router = Arc::new(SharedRouter::new());
    let first_watch = mcp.watch(
        spec(),
        Some(first_router.clone()),
        true,
        listing(&["echo"]),
        CatalogCell::new(),
    );
    let first = FakeClient::watched("demo", first_watch.clone());
    mcp.replace_server_backend("demo", Some(FakeClient::typed(&first)), 1, None)
        .expect("first publish");

    let second_router = Arc::new(SharedRouter::new());
    let second_watch = mcp.watch(
        spec(),
        Some(second_router.clone()),
        true,
        listing(&["echo", "search", "fetch"]),
        CatalogCell::new(),
    );
    let second = FakeClient::watched("demo", second_watch.clone());
    mcp.replace_server_backend("demo", Some(FakeClient::typed(&second)), 2, None)
        .expect("second publish");

    assert_eq!(first.closes(), 1, "the displaced connection is closed");
    assert_eq!(mcp.host().client_count(), 1);
    assert_eq!(
        mcp.host().proxy("demo").expect("proxy").generation(),
        2,
        "the generation moves with the backend"
    );
    assert!(
        Arc::ptr_eq(
            &mcp.host().lookup_client("demo").expect("live client"),
            &FakeClient::typed(&second)
        ),
        "the host serves the rebound connection, not the displaced one"
    );

    // A straggler notice on the displaced connection publishes nothing; the
    // rebound connection's catalog is what the panes hear about.
    first_router.dispatch("notifications/tools/list_changed", &json!({}));
    second_watch.request_refresh();
    let wire = next_frame(&mut frames).await;
    assert_eq!(wire["kind"], MCP_SURFACE_READY);

    first_watch.stop();
    second_watch.stop();
    mcp.close();
}

#[test]
fn the_surface_frame_kind_is_the_one_the_mcp_status_ledger_announces() {
    assert_eq!(
        MCP_SURFACE_READY,
        reasonix_ext::mcp::status::KIND_MCP_SURFACE_READY,
        "one literal names the kind, in the crate that announces it"
    );
}
