//! The configured-server dialer (MCP-036): the production caller of
//! [`McpHostAssembly::connect_live`]. A server declared in configuration over
//! HTTP or SSE is dialed, its published catalog turned into the plain-data
//! binding a runtime registry registers, and its calls routed back through the
//! same object — so the wire types stay in this crate and the session sees only
//! the port it owns.
//!
//! A server that will not come up keeps a typed row: the declaration is still
//! read, its tools are simply not offered, and the reason reaches the status
//! surface and the boot log (Go `registerConfiguredServer`'s `RecordFailure`
//! plus the warn event, never a silent skip).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use serde_json::Value;

use reasonix_ext::mcp::http_transport::{StreamableHttpConfig, StreamableHttpTransport};
use reasonix_ext::mcp::lifecycle::{Spec, TransportKind};
use reasonix_ext::mcp::reconnect::ReconnectingTransport;
use reasonix_ext::mcp::seam::{OwnedTransport, Transport, TransportError};
use reasonix_ext::mcp::sse::{LegacySseConfig, LegacySseTransport};
use reasonix_ext::mcp::toolpin::{HeldClass, HeldTool};
use reasonix_ext::mcp::toolresult::{ToolResultError, parse_tool_result_default};
use reasonix_ext::mcp::version::Era;

use reasonix_serve::boot::reasonix_config::capability_activation::{
    ActivationStore, declared_default_on,
};
use reasonix_serve::boot::reasonix_config::plugin::PluginEntry;
use reasonix_serve::mcp_routes::spec_from_entry;

use reasonix_session::hub::{
    HeldMcp, HeldMcpClass, McpBinding, McpCallFailure, McpDispatch, McpDispatchPort,
    McpServerBinding, McpServerTool,
};

use crate::mcp_host::McpHostAssembly;
use crate::mcp_live::{LiveServer, LiveStart, LiveStartError};

/// Why one configured server did not come up. Each variant is a different thing
/// to do next; the sentence carries the diagnosis and the dotted code the
/// identity a surface reads.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum DialError {
    /// The declaration names a transport this build has no launcher for, so no
    /// attempt was made (stdio rides the process launcher).
    #[error(
        "mcp.launcher_unavailable: MCP {server} declares {transport}, which this build cannot dial"
    )]
    Unsupported { server: String, transport: String },
    /// The declaration itself cannot produce a connection.
    #[error("mcp.declaration_unusable: MCP {server}: {detail}")]
    Declaration { server: String, detail: String },
    /// The endpoint refused or did not answer the connection.
    #[error("mcp.endpoint_unreachable: MCP {server}: {detail}")]
    Endpoint { server: String, detail: String },
    /// The connection answered but its listing is not registrable.
    #[error("mcp.catalog_unusable: MCP {server}: {detail}")]
    Catalog { server: String, detail: String },
    /// The listing contradicts the contract already pinned for this server.
    #[error("mcp.contract_pinned: MCP {server}: {detail}")]
    Contract { server: String, detail: String },
}

impl DialError {
    /// The server this failure is recorded against.
    pub fn server(&self) -> &str {
        match self {
            Self::Unsupported { server, .. }
            | Self::Declaration { server, .. }
            | Self::Endpoint { server, .. }
            | Self::Catalog { server, .. }
            | Self::Contract { server, .. } => server,
        }
    }

    /// The dotted code a surface tells this failure apart by.
    pub fn code(&self) -> &'static str {
        match self {
            Self::Unsupported { .. } => "mcp.launcher_unavailable",
            Self::Declaration { .. } => "mcp.declaration_unusable",
            Self::Endpoint { .. } => "mcp.endpoint_unreachable",
            Self::Catalog { .. } => "mcp.catalog_unusable",
            Self::Contract { .. } => "mcp.contract_pinned",
        }
    }
}

/// One dialled server, as both consumers need it: the binding a runtime registry
/// registers, and the rows the status surface reports from the same catalog.
#[derive(Debug, Clone)]
pub struct Dialing {
    pub server: String,
    /// What the server listed, after the pin judgement withheld nothing or kept it.
    pub listed: usize,
    /// Definitions withheld until the user accepts their digest.
    pub held: Vec<HeldTool>,
    pub binding: McpServerBinding,
}

/// What one dial pass produced.
#[derive(Debug, Default)]
pub struct DialOutcome {
    /// Servers now serving a catalog the runtimes register.
    pub dialed: Vec<String>,
    /// Servers that stayed down, each with its own class.
    pub failures: Vec<DialError>,
}

/// One live server and the binding its catalog produced, swapped as one piece.
struct Dialed {
    server: LiveServer,
    binding: McpServerBinding,
    /// The reconnecting handle the host was given, kept so the row's own wire
    /// can be cut without withdrawing the tools hanging off it.
    transport: Option<Arc<dyn OwnedTransport + Send + Sync>>,
}

/// The process's live MCP servers: connections, their published bindings, and
/// the typed reason for each one that is down. One per host assembly; shared by
/// the boot path, the runtime resolver, and the reconnect route.
pub struct McpDial {
    host: Arc<McpHostAssembly>,
    state_dir: PathBuf,
    generation: AtomicU64,
    dialed: Arc<Mutex<BTreeMap<String, Dialed>>>,
    failures: Mutex<BTreeMap<String, DialError>>,
}

impl McpDial {
    pub fn new(host: Arc<McpHostAssembly>, state_dir: PathBuf) -> Self {
        Self {
            host,
            state_dir,
            generation: AtomicU64::new(1),
            dialed: Arc::new(Mutex::new(BTreeMap::new())),
            failures: Mutex::new(BTreeMap::new()),
        }
    }

    fn next_generation(&self) -> u64 {
        self.generation.fetch_add(1, Ordering::Relaxed)
    }

    /// Dials every declaration the activation record lets start. Each handshake
    /// blocks its thread, so callers run this off an async path. A declaration
    /// left out of the list keeps whatever row it already had.
    pub fn dial(&self, entries: &[PluginEntry], root: &Path) -> DialOutcome {
        let mut outcome = DialOutcome::default();
        let store = ActivationStore::process();
        let root_key = root.to_string_lossy().into_owned();
        for entry in entries {
            if !starts_when_dialed(&store, entry, &root_key) {
                continue;
            }
            match self.dial_one(entry, root) {
                Ok(_) => outcome.dialed.push(entry.name.trim().to_owned()),
                Err(error) => outcome.failures.push(error),
            }
        }
        outcome
    }

    /// Dials one declaration and swaps its row in, dropping any older row for
    /// the same server. The reconnect route's live path.
    pub fn dial_one(&self, entry: &PluginEntry, root: &Path) -> Result<Dialing, DialError> {
        let spec = spec_from_entry(entry, root, &self.state_dir);
        let name = spec.name.clone();
        let dialed = match self.start(&spec) {
            Ok((server, transport)) => (server, transport),
            Err(error) => {
                self.record_failure(error.clone());
                return Err(error);
            }
        };
        let (dialed, handle) = dialed;
        let dialing = dialing_from(&spec, &dialed);
        self.forget_failure(&name);
        self.dialed
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(
                name.clone(),
                Dialed {
                    server: dialed,
                    binding: dialing.binding.clone(),
                    transport: Some(handle),
                },
            );
        Ok(dialing)
    }

    /// Drops one server's row and its recorded failure; true when either was
    /// held. The connection itself stays with the host assembly, which owns
    /// every client it published.
    pub fn forget(&self, name: &str) -> bool {
        let held = self
            .dialed
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(name)
            .is_some();
        let failed = self
            .failures
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(name)
            .is_some();
        held || failed
    }

    /// The catalogs every live server published, in server-name order. A
    /// runtime registers these and binds this dial as their execution authority.
    pub fn bindings(&self) -> Vec<McpServerBinding> {
        self.dialed
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .values()
            .map(|dialed| dialed.binding.clone())
            .collect()
    }

    /// The execution authority over the servers currently dialled. The handle
    /// shares the map, so a redial reaches a runtime that opened earlier.
    pub fn port(&self) -> McpDispatchPort {
        McpDispatchPort::new(Arc::new(McpDialHandle {
            dialed: self.dialed.clone(),
        }))
    }

    /// The typed reason one server is down, if it is down.
    pub fn failure(&self, name: &str) -> Option<DialError> {
        self.failures
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(name)
            .cloned()
    }

    /// Records why one server is down. A row that still serves keeps its binding:
    /// a redial that fails must not withdraw tools from an open connection, and
    /// the status surface only reads this failure where no client answers.
    fn record_failure(&self, error: DialError) {
        self.failures
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(error.server().to_owned(), error);
    }

    fn forget_failure(&self, name: &str) {
        self.failures
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(name);
    }

    /// Dials the transport, then hands it to the live-start machine, which
    /// registers the client, reads the catalog, and pins the composition
    /// contract on the host.
    ///
    /// What reaches the host is the reconnecting handle, never the raw
    /// connection: Go wraps every client the same way (`plugin.go:1236`), so a
    /// server that restarted between calls is recovered by the next call rather
    /// than staying dead until somebody presses reconnect.
    fn start(&self, spec: &Spec) -> Result<(LiveServer, Arc<dyn OwnedTransport + Send + Sync>), DialError> {
        let name = spec.name.clone();
        let (transport, redial) = open_transport(spec, &name)?;
        let handle: Arc<dyn OwnedTransport + Send + Sync> =
            Arc::new(ReconnectingTransport::new(
                transport,
                Arc::new(move || redial()),
            ));
        let server = self
            .host
            .connect_live(LiveStart {
                spec: spec.clone(),
                transport: handle.clone() as Arc<dyn Transport + Send + Sync>,
                router: None,
                generation: self.next_generation(),
            })
            .map_err(|failure| start_failure(&name, &failure))?;
        Ok((server, handle))
    }

    /// Sends one `tools/call` through the handle this dialer built, returning the
    /// text the model would read. The recovery a wrap buys is only real if it
    /// reaches the caller holding the handle rather than a freshly dialed peer, so
    /// this crosses the same object the dispatch port routes through.
    pub fn redial_probe(&self, name: &str) -> Result<String, DialError> {
        let transport = self
            .handle(name)
            .ok_or_else(|| DialError::Endpoint {
                server: name.to_owned(),
                detail: "no live row".to_owned(),
            })?;
        let reply = transport
            .call(
                "tools/call",
                Some(&serde_json::json!({"name": "echo", "arguments": {}})),
            )
            .map_err(|error| DialError::Endpoint {
                server: name.to_owned(),
                detail: error.to_string(),
            })?;
        Ok(reply
            .get("content")
            .and_then(Value::as_array)
            .and_then(|blocks| blocks.first())
            .and_then(|block| block.get("text"))
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned())
    }

    fn handle(&self, name: &str) -> Option<Arc<dyn OwnedTransport + Send + Sync>> {
        self.dialed
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(name)
            .and_then(|dialed| dialed.transport.clone())
    }
}

/// The dial state the dispatch port reads: the same map, no second owner.
#[derive(Clone)]
struct McpDialHandle {
    dialed: Arc<Mutex<BTreeMap<String, Dialed>>>,
}

impl McpDispatch for McpDialHandle {
    fn call(
        &self,
        server: &str,
        raw_name: &str,
        arguments: &Value,
    ) -> Result<String, McpCallFailure> {
        let adapter = {
            let dialed = self.dialed.lock().unwrap_or_else(|p| p.into_inner());
            match dialed.get(server) {
                Some(entry) => entry.server.tools(),
                None => {
                    return Err(McpCallFailure::NotConnected {
                        server: server.to_owned(),
                    });
                }
            }
        };
        let reply = adapter
            .call_tool(raw_name, arguments.clone())
            .map_err(|error| McpCallFailure::Unavailable {
                server: server.to_owned(),
                tool: tool_ref(server, raw_name),
                detail: error.to_string(),
            })?;
        let raw = serde_json::to_vec(&reply).map_err(|error| McpCallFailure::Unavailable {
            server: server.to_owned(),
            tool: tool_ref(server, raw_name),
            detail: error.to_string(),
        })?;
        // The model reads the assembled content blocks, `isError` included:
        // the server's own text is the diagnosis, not a transport failure.
        parse_tool_result_default(&raw)
            .map(|parsed| parsed.text)
            .map_err(|error| match error {
                ToolResultError::ReportedError(reported) => McpCallFailure::Reported {
                    server: server.to_owned(),
                    tool: tool_ref(server, raw_name),
                    detail: reported.result.text,
                },
                other => McpCallFailure::Unavailable {
                    server: server.to_owned(),
                    tool: tool_ref(server, raw_name),
                    detail: other.to_string(),
                },
            })
    }
}

fn tool_ref(server: &str, raw_name: &str) -> String {
    format!("{server}/{raw_name}")
}

/// Whether the activation record lets one declaration start (Go `EnabledPlugins`).
/// An unreadable record falls back to what the declaration declares, never to
/// `auto_start`, which would re-enable exactly the servers the gate exists for.
fn starts_when_dialed(store: &ActivationStore, entry: &PluginEntry, root: &str) -> bool {
    store
        .mcp_enabled(entry, root)
        .unwrap_or_else(|_| declared_default_on(entry))
}

/// Opens the connection one declaration names, with the same call repeated to
/// produce a replacement. stdio stays a typed refusal: the process launcher is a
/// separate slice, and it is refused here rather than wrapped, so no handle ever
/// claims to redial something this build cannot dial once.
fn open_transport(
    spec: &Spec,
    name: &str,
) -> Result<
    (
        Arc<dyn OwnedTransport + Send + Sync>,
        Box<dyn Fn() -> Result<Box<dyn OwnedTransport + Send + Sync>, TransportError> + Send + Sync>,
    ),
    DialError,
> {
    let kind = spec
        .transport_kind()
        .map_err(|error| DialError::Declaration {
            server: name.to_owned(),
            detail: error.to_string(),
        })?;
    match kind {
        TransportKind::Stdio => Err(DialError::Unsupported {
            server: name.to_owned(),
            transport: TransportKind::Stdio.canonical().to_owned(),
        }),
        TransportKind::StreamableHttp => {
            let config = StreamableHttpConfig {
                url: spec.url.clone(),
                headers: spec.headers.clone(),
                // The session's own probe decides the era; this is the starting
                // value the transport reports until then.
                era: Era::legacy(),
                call_timeout: Some(std::time::Duration::from_millis(
                    spec.effective_call_timeout_ms(),
                )),
            };
            let open = move || -> Result<_, TransportError> {
                StreamableHttpTransport::connect(config.clone())
                    .map(|transport| {
                        Box::new(transport) as Box<dyn OwnedTransport + Send + Sync>
                    })
                    .map_err(|error| TransportError::Io(error.to_string()))
            };
            // The first attempt keeps the dial's own class; a replacement reports
            // the transport death the wrapper reads, which is what decides whether
            // the request is safe to replay.
            let first = open().map_err(|error| DialError::Endpoint {
                server: name.to_owned(),
                detail: error.to_string(),
            })?;
            let handle: Arc<dyn OwnedTransport + Send + Sync> = Arc::from(first);
            Ok((handle, Box::new(open)))
        }
        TransportKind::Sse => {
            let config = LegacySseConfig {
                url: spec.url.clone(),
                headers: spec.headers.clone(),
                era: Era::legacy(),
                call_timeout: Some(std::time::Duration::from_millis(
                    spec.effective_call_timeout_ms(),
                )),
                workspace_root: spec.workspace_root.clone(),
            };
            let open = move || -> Result<_, TransportError> {
                LegacySseTransport::connect(config.clone())
                    .map(|transport| {
                        Box::new(transport) as Box<dyn OwnedTransport + Send + Sync>
                    })
                    .map_err(|error| TransportError::Io(error.to_string()))
            };
            let first = open().map_err(|error| DialError::Endpoint {
                server: name.to_owned(),
                detail: error.to_string(),
            })?;
            let handle: Arc<dyn OwnedTransport + Send + Sync> = Arc::from(first);
            Ok((handle, Box::new(open)))
        }
    }
}

/// Turns one live catalog into the registry-side binding: the definitions the
/// server publishes, the configuration's disabled rows, and any definition the
/// pin record holds for approval. The identity fields come from the declaration,
/// never from the listing: a tool whose schema the provider would not take has a
/// status row and no card, and must not be reported as switched off.
fn dialing_from(spec: &Spec, server: &LiveServer) -> Dialing {
    let mut binding = McpServerBinding::new(spec.name.clone()).with_package(spec.package.clone());
    binding.server_authorized = spec.authorized;
    let mut held = Vec::new();
    if let Some(catalog) = server.client().catalog().catalog() {
        binding.tools = catalog
            .tools
            .iter()
            .map(|tool| McpServerTool {
                raw_name: tool.raw_name.clone(),
                visible_name: tool.visible_name.clone(),
                description: tool.description.clone(),
                schema: tool.schema.clone(),
                read_only: tool.read_only,
                destructive: tool.destructive,
            })
            .collect();
        held = catalog.held.clone();
        binding.held = held
            .iter()
            .map(|held| HeldMcp {
                binding: binding_row(
                    &binding.server,
                    &binding.package,
                    &held.raw_name,
                    &held.visible_name,
                ),
                class: held_class(held.class),
            })
            .collect();
    }
    binding.disabled = spec
        .disabled_tools
        .iter()
        .map(|raw| raw.trim())
        .filter(|raw| !raw.is_empty())
        .map(|raw| binding_row(&binding.server, &binding.package, raw, raw))
        .collect();
    let listed = binding.tools.len();
    Dialing {
        server: binding.server.clone(),
        listed,
        held,
        binding,
    }
}

fn held_class(class: HeldClass) -> HeldMcpClass {
    match class {
        HeldClass::Added => HeldMcpClass::Added,
        HeldClass::Changed => HeldMcpClass::Changed,
        HeldClass::Unverifiable => HeldMcpClass::Unverifiable,
    }
}

/// One policy row: the same identity the registry builds from a registered card,
/// so a refusal answers under every portable alias.
fn binding_row(server: &str, package: &str, raw_name: &str, visible_name: &str) -> McpBinding {
    McpBinding {
        package: package.to_owned(),
        server: server.to_owned(),
        raw_name: raw_name.to_owned(),
        visible_name: visible_name.to_owned(),
        callable_name: reasonix_ext::mcp::naming::model_tool_name(server, raw_name),
        capability_id: format!("mcp-tool:{server}/{raw_name}"),
    }
}

/// The typed class of one failed live start, from the machine's own variants.
fn start_failure(name: &str, failure: &LiveStartError) -> DialError {
    match failure {
        LiveStartError::Spec(detail) => DialError::Declaration {
            server: name.to_owned(),
            detail: detail.to_string(),
        },
        LiveStartError::Session(detail) => DialError::Endpoint {
            server: name.to_owned(),
            detail: detail.to_string(),
        },
        LiveStartError::Proxy(detail) => DialError::Endpoint {
            server: name.to_owned(),
            detail: detail.to_string(),
        },
        LiveStartError::Catalog { reason, .. } => DialError::Catalog {
            server: name.to_owned(),
            detail: reason.clone(),
        },
        LiveStartError::Composition(detail) => DialError::Contract {
            server: name.to_owned(),
            detail: detail.to_string(),
        },
    }
}
