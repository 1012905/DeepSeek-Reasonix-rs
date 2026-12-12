//! Live MCP client assembly (MCP-036): the production consumer of the
//! composition contract. A started server pins the catalog it listed and hands
//! the one guard object to both its session and its tool adapter.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use serde_json::{Value, json};

use reasonix_ext::mcp::catalog::{CatalogFailure, PageFailure, read_all_pages, read_tool_catalog};
use reasonix_ext::mcp::catalog_gate::{CatalogCell, CatalogRead, CatalogReader, ToolListWatch};
use reasonix_ext::mcp::composition::{CompositionError, CompositionToolGuard};
use reasonix_ext::mcp::lifecycle::{LifecycleError, Spec};
use reasonix_ext::mcp::notifications::SharedRouter;
use reasonix_ext::mcp::proxy::{HostedClient, ProxyError};
use reasonix_ext::mcp::seam::Transport;
use reasonix_ext::mcp::session::{Session, SessionError};
use reasonix_ext::mcp::toolpin::PinJudgment;
use reasonix_ext::mcp::types::McpTool;

use crate::mcp_host::McpHostAssembly;

const TOOLS_LIST_METHOD: &str = "tools/list";
const TOOLS_CALL_METHOD: &str = "tools/call";

/// What starting one live server needs: the spec, the transport its launcher
/// dialed and still owns, the notice router it reports through, and the runtime
/// generation publishing it.
pub struct LiveStart {
    pub spec: Spec,
    pub transport: Arc<dyn Transport + Send + Sync>,
    pub router: Option<Arc<SharedRouter>>,
    pub generation: u64,
}

/// Why a live server did not start; every variant is its own identity.
#[derive(Debug, thiserror::Error)]
pub enum LiveStartError {
    #[error(transparent)]
    Spec(#[from] LifecycleError),
    #[error(transparent)]
    Session(#[from] SessionError),
    #[error("MCP {name} lists an unusable catalog: {reason}")]
    Catalog { name: String, reason: String },
    #[error(transparent)]
    Proxy(#[from] ProxyError),
    #[error(transparent)]
    Composition(#[from] CompositionError),
}

/// Why a live server did not run a call: the composition refusal, the session
/// dispatch failure, or a connection that stopped serving.
#[derive(Debug, thiserror::Error)]
pub enum LiveCallError {
    #[error(transparent)]
    Composition(#[from] CompositionError),
    #[error(transparent)]
    Session(#[from] SessionError),
    #[error("MCP {0} is not serving")]
    NotServing(String),
}

/// The session one live connection dispatches through. It is empty between
/// publish and pin, so a refresh or a call that races the start is refused
/// instead of running on an unguarded session.
#[derive(Default)]
struct SessionSlot {
    session: Mutex<Option<Arc<Session>>>,
}

impl SessionSlot {
    fn install(&self, session: Arc<Session>) {
        *self.session.lock().expect("session slot mutex") = Some(session);
    }

    fn get(&self) -> Option<Arc<Session>> {
        self.session.lock().expect("session slot mutex").clone()
    }
}

/// One live connection as the host publishes it: the name, the catalog
/// freshness state, and the closed flag shared with its tool adapter.
pub struct LiveMcpClient {
    spec: Spec,
    watch: Arc<ToolListWatch>,
    cell: Arc<CatalogCell>,
    closed: Arc<AtomicBool>,
}

impl LiveMcpClient {
    /// The catalog this connection currently publishes.
    pub fn catalog(&self) -> Arc<CatalogCell> {
        self.cell.clone()
    }

    pub fn is_closed(&self) -> bool {
        self.closed.load(Ordering::SeqCst)
    }
}

impl HostedClient for LiveMcpClient {
    fn name(&self) -> &str {
        &self.spec.name
    }

    fn tool_list_watch(&self) -> Option<Arc<ToolListWatch>> {
        Some(self.watch.clone())
    }

    fn close(&self) {
        if !self.closed.swap(true, Ordering::SeqCst) {
            self.watch.stop();
        }
    }
}

/// The tool adapter of one live connection: every call meets the composition
/// contract first and then dispatches through the session that carries the
/// same guard.
pub struct LiveToolAdapter {
    spec: Spec,
    session: Arc<SessionSlot>,
    guard: Arc<CompositionToolGuard>,
    closed: Arc<AtomicBool>,
}

impl LiveToolAdapter {
    pub fn name(&self) -> &str {
        &self.spec.name
    }

    /// The guard this adapter and its session answer to.
    pub fn composition_guard(&self) -> Arc<CompositionToolGuard> {
        self.guard.clone()
    }

    /// Runs one `tools/call` by its server-local name.
    pub fn call_tool(&self, raw_name: &str, arguments: Value) -> Result<Value, LiveCallError> {
        if self.closed.load(Ordering::SeqCst) {
            return Err(LiveCallError::NotServing(self.spec.name.clone()));
        }
        self.guard.execute(&self.spec.name)?;
        let session = self
            .session
            .get()
            .ok_or_else(|| LiveCallError::NotServing(self.spec.name.clone()))?;
        let params = json!({"name": raw_name, "arguments": arguments});
        session
            .call(TOOLS_CALL_METHOD, Some(params), None)
            .map_err(LiveCallError::Session)
    }
}

/// One started server: the connection the host holds, the adapter its callers
/// dispatch through, and the fingerprint the contract pinned.
pub struct LiveServer {
    client: Arc<LiveMcpClient>,
    tools: Arc<LiveToolAdapter>,
    fingerprint: String,
}

impl LiveServer {
    pub fn client(&self) -> Arc<LiveMcpClient> {
        self.client.clone()
    }

    pub fn tools(&self) -> Arc<LiveToolAdapter> {
        self.tools.clone()
    }

    pub fn fingerprint(&self) -> &str {
        &self.fingerprint
    }
}

impl McpHostAssembly {
    /// Starts one live server over an already-dialed transport (MCP-036).
    ///
    /// The first start pins the catalog it listed. A replacement connection
    /// answers to the guard the host already holds: its listing must present
    /// the pinned fingerprint, and the stored guard is handed to the new
    /// session and adapter rather than a fresh one being minted.
    pub fn connect_live(&self, start: LiveStart) -> Result<LiveServer, LiveStartError> {
        let LiveStart {
            spec,
            transport,
            router,
            generation,
        } = start;
        let name = spec.name.clone();
        let kind = spec.transport_kind()?;

        let session = Session::new(spec.clone(), transport.era().clone(), transport);
        session.connect(kind)?;
        let read = list_catalog(&session, &spec).map_err(|failure| LiveStartError::Catalog {
            name: name.clone(),
            reason: failure_detail(&failure),
        })?;

        let cell = CatalogCell::new();
        cell.install(read.catalog.clone());
        let slot = Arc::new(SessionSlot::default());
        let reader: Arc<dyn CatalogReader> = {
            let slot = slot.clone();
            let spec = spec.clone();
            Arc::new(move || read_catalog(&slot, &spec))
        };
        let watch = self.watch(
            spec.clone(),
            router,
            session.declares_tool_list_changed(),
            reader,
            cell.clone(),
        );
        let closed = Arc::new(AtomicBool::new(false));
        let client = Arc::new(LiveMcpClient {
            spec: spec.clone(),
            watch,
            cell,
            closed: closed.clone(),
        });

        let guard = match self.host().composition_guard(&name) {
            Some(guard) => {
                if guard.fingerprint() != read.catalog.fingerprint {
                    return Err(CompositionError::ContractDiffers(name).into());
                }
                self.replace_server_backend(&name, Some(client.clone()), generation, None)?;
                guard
            }
            None => {
                self.replace_server_backend(&name, Some(client.clone()), generation, None)?;
                if let Err(err) = self
                    .host()
                    .pin_composition_tools(&name, &read.catalog.fingerprint)
                {
                    let _ = self.replace_server_backend(&name, None, generation, None);
                    return Err(err.into());
                }
                self.host()
                    .composition_guard(&name)
                    .ok_or_else(|| CompositionError::NotConnected(name.clone()))?
            }
        };

        let fingerprint = guard.fingerprint().to_owned();
        slot.install(Arc::new(session.with_composition_guard(guard.clone())));
        let tools = Arc::new(LiveToolAdapter {
            spec,
            session: slot,
            guard,
            closed,
        });
        Ok(LiveServer {
            client,
            tools,
            fingerprint,
        })
    }
}

/// Reads the whole catalog over one session: every page, the same judgement
/// and the same fingerprint the refresh path uses.
fn list_catalog(session: &Session, spec: &Spec) -> Result<CatalogRead, CatalogFailure> {
    let pages = read_all_pages(TOOLS_LIST_METHOD, "tools", |cursor| {
        let params = cursor.map(|cursor| json!({ "cursor": cursor }));
        session.call(TOOLS_LIST_METHOD, params, None)
    })
    .map_err(|failure| CatalogFailure::Names(page_failure_detail(&failure)))?;
    let listed = decode_listed_tools(&pages.items).map_err(CatalogFailure::Names)?;
    let catalog = read_tool_catalog(
        spec,
        &listed,
        &|_: &[McpTool]| PinJudgment::default(),
        &|schema: &Value| Ok(schema.clone()),
    )?;
    Ok(CatalogRead::new(catalog, pages.ttl_ms))
}

/// The refresh path: re-reads through whatever session the slot currently
/// serves. An empty slot is a failed read, never an empty catalog.
fn read_catalog(slot: &SessionSlot, spec: &Spec) -> Result<CatalogRead, CatalogFailure> {
    let session = slot.get().ok_or_else(|| {
        CatalogFailure::Names(format!("MCP {} session is not serving", spec.name))
    })?;
    list_catalog(&session, spec)
}

/// Decodes one `tools/list` answer into the wire shapes the catalog judges.
fn decode_listed_tools(items: &[Value]) -> Result<Vec<McpTool>, String> {
    items.iter().map(decode_listed_tool).collect()
}

fn decode_listed_tool(item: &Value) -> Result<McpTool, String> {
    let name = item
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .ok_or_else(|| "tools/list returned a tool without a name".to_string())?;
    Ok(McpTool {
        name: name.to_owned(),
        title: item.get("title").and_then(Value::as_str).map(str::to_owned),
        description: item
            .get("description")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
        input_schema: item
            .get("inputSchema")
            .filter(|value| !value.is_null())
            .cloned(),
        output_schema: item
            .get("outputSchema")
            .filter(|value| !value.is_null())
            .cloned(),
        annotations: item
            .get("annotations")
            .filter(|value| !value.is_null())
            .cloned(),
    })
}

fn failure_detail(failure: &CatalogFailure) -> String {
    match failure {
        CatalogFailure::Names(reason) => reason.clone(),
    }
}

fn page_failure_detail(failure: &PageFailure<SessionError>) -> String {
    match failure {
        PageFailure::Call(err) => err.to_string(),
        PageFailure::Decode { method, stage } => {
            format!("{method} answered a {stage} this client cannot read")
        }
        PageFailure::CursorLoop => "tools/list repeated a cursor".to_string(),
        PageFailure::PageLimit { limit } => {
            format!("tools/list still had a cursor after {limit} pages")
        }
    }
}
