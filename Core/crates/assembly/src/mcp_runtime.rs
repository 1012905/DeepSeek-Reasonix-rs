//! The MCP live store the HTTP family talks to.
//!
//! The reference host's activation store registers a server's cached tools
//! before it dials, and spawns on the first call. This build has no dialer, so
//! this store does the honest half: it publishes the cached catalog into the
//! same `McpHostAssembly` the model's proxy table reads, with the connection
//! state left at `configured`. Nothing here claims `ready`.
//!
//! The seam is `reasonix_serve::mcp_routes::McpRuntime`; `serve` never learns
//! what a `McpHostAssembly` is, and this module never learns how an HTTP body
//! is shaped.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use reasonix_ext::mcp::cache::{CachedTool, load_cached_schema_for_spec};
use reasonix_ext::mcp::catalog::{CatalogFailure, ToolCatalog, read_tool_catalog};
use reasonix_ext::mcp::catalog_gate::{CatalogCell, CatalogRead, ToolListWatch};
use reasonix_ext::mcp::lifecycle::Spec;
use reasonix_ext::mcp::oauth::{self, AuthorizationRequest, OAuthError, SignInConsentGate};
use reasonix_ext::mcp::proxy::HostedClient;
use reasonix_ext::mcp::toolpin::{
    AcceptError, HeldTool, PinJudgment, accept_held_tools, judge_tool_pins, mcp_tool_digest,
    set_tool_pins_follow, tool_pins_path,
};
use reasonix_ext::mcp::types::McpTool;

use reasonix_serve::boot::reasonix_config::capability_activation::ActivationStore;
use reasonix_serve::boot::reasonix_config::plugin::PluginEntry;
use reasonix_serve::mcp_routes::{McpLive, McpRuntime, McpRuntimeError, spec_from_entry};

use crate::mcp_dial::starts_when_dialed;
use crate::mcp_host::McpHostAssembly;

/// One declaration this store published. The watch's cell is the catalog the
/// proxy table serves; `remembered` says it came from the last handshake.
struct RuntimeEntry {
    watch: Arc<ToolListWatch>,
    remembered: bool,
    user_owned: bool,
    spec: Spec,
    /// What the last `tools/list` offered, kept so an approval can re-judge it
    /// without a connection.
    listed: Vec<McpTool>,
    /// Definitions the model is not offered until the user approves the digest.
    held: Vec<HeldTool>,
}

/// Registers cached catalogs into the process's MCP host. One per host.
pub struct McpRuntimeStore {
    host: Arc<McpHostAssembly>,
    state_dir: PathBuf,
    generation: AtomicU64,
    entries: Mutex<BTreeMap<String, RuntimeEntry>>,
    /// The live dial, when the host has one. Absent, every redial stays the
    /// typed refusal it was; present, a reachable declaration redials for real.
    dial: Option<Arc<crate::mcp_dial::McpDial>>,
    /// The activation record this store resolves non-forced activations
    /// against; `new` and `with_dial` take the process home's.
    activation: ActivationStore,
}

impl McpRuntimeStore {
    pub fn new(host: Arc<McpHostAssembly>, state_dir: PathBuf) -> Self {
        Self {
            host,
            state_dir,
            generation: AtomicU64::new(1),
            entries: Mutex::new(BTreeMap::new()),
            dial: None,
            activation: ActivationStore::process(),
        }
    }

    /// Pointed at another home: test seams and embeddings that keep the record
    /// somewhere of their own.
    pub fn with_activation(
        host: Arc<McpHostAssembly>,
        state_dir: PathBuf,
        activation: ActivationStore,
    ) -> Self {
        Self {
            host,
            state_dir,
            generation: AtomicU64::new(1),
            entries: Mutex::new(BTreeMap::new()),
            dial: None,
            activation,
        }
    }

    /// The boot entry: the store answers the settings family for the same
    /// servers the runtime registers, so a reconnect cannot report a row the
    /// model was not given.
    pub fn with_dial(
        host: Arc<McpHostAssembly>,
        state_dir: PathBuf,
        dial: Arc<crate::mcp_dial::McpDial>,
    ) -> Self {
        Self {
            host,
            state_dir,
            generation: AtomicU64::new(1),
            entries: Mutex::new(BTreeMap::new()),
            dial: Some(dial),
            activation: ActivationStore::process(),
        }
    }

    /// The typed reason one dialled server is down, phrased for the status row.
    fn dial_failure(&self, name: &str) -> Option<String> {
        self.dial
            .as_ref()
            .and_then(|dial| dial.failure(name))
            .map(|error| error.to_string())
    }

    fn next_generation(&self) -> u64 {
        self.generation.fetch_add(1, Ordering::Relaxed)
    }

    /// The pins record path for one declaration. The server name, not the
    /// visible prefix, is the record's key.
    fn pins_path(&self, name: &str, user_owned: bool) -> Option<PathBuf> {
        tool_pins_path(&self.state_dir.to_string_lossy(), name, user_owned)
    }

    /// Builds the catalog from the cached handshake. A project-scoped server
    /// is not authorized by somebody else's file, so its cache is not
    /// published: the first live listing has to go through the pin judgement.
    ///
    /// The user's own servers are judged against their approval record: an
    /// added or changed definition is withheld until `trust` accepts the held
    /// digest, exactly as a live listing would be.
    fn cached_catalog(
        &self,
        spec: &Spec,
    ) -> Result<(ToolCatalog, bool, Vec<McpTool>), McpRuntimeError> {
        if !spec.authorized {
            return Ok((empty_catalog(), false, Vec::new()));
        }
        let Some(schema) = load_cached_schema_for_spec(&self.state_dir, spec) else {
            return Ok((empty_catalog(), false, Vec::new()));
        };
        let listed: Vec<McpTool> = schema.tools.iter().map(mcp_tool_from_cached).collect();
        let judgment = self.judge(spec, &listed);
        let catalog = read_tool_catalog(spec, &listed, &|_| judgment.clone(), &|schema| {
            Ok(schema.clone())
        })
        .map_err(|failure| McpRuntimeError::Failed(catalog_failure(&failure)))?;
        Ok((catalog, true, listed))
    }

    fn judge(&self, spec: &Spec, listed: &[McpTool]) -> PinJudgment {
        let live: BTreeMap<String, String> = listed
            .iter()
            .map(|tool| {
                let digest = mcp_tool_digest(
                    &tool.name,
                    tool.title.as_deref(),
                    &tool.description,
                    tool.input_schema
                        .as_ref()
                        .unwrap_or(&serde_json::Value::Null),
                    tool.output_schema
                        .as_ref()
                        .unwrap_or(&serde_json::Value::Null),
                    tool.annotations
                        .as_ref()
                        .unwrap_or(&serde_json::Value::Null),
                );
                (tool.name.clone(), digest)
            })
            .collect();
        judge_tool_pins(
            &self.state_dir.to_string_lossy(),
            &spec.name,
            spec.authorized,
            spec.authorized,
            &live,
            &spec.strip_raw_prefix,
        )
    }
}

fn empty_catalog() -> ToolCatalog {
    ToolCatalog {
        infos: Vec::new(),
        tools: Vec::new(),
        held: Vec::new(),
        followed: Vec::new(),
        fingerprint: "empty".to_owned(),
    }
}

fn catalog_failure(failure: &CatalogFailure) -> String {
    match failure {
        CatalogFailure::Names(message) => message.clone(),
    }
}

/// Go's two signin classes a caller must tell apart: a request that can
/// never sign in, and everything the server's side said no to.
fn signin_error(error: OAuthError) -> McpRuntimeError {
    match error {
        OAuthError::NotHttpTransport | OAuthError::ExplicitAuthConfigured => {
            McpRuntimeError::SignInIneligible
        }
        OAuthError::CallbackTimeout => McpRuntimeError::SignInTimedOut,
        OAuthError::ConsentRequired(host) => McpRuntimeError::SignInConsentRequired(host),
        OAuthError::SignInDeclined => McpRuntimeError::SignInDeclined,
        other => McpRuntimeError::Failed(other.to_string()),
    }
}

fn mcp_tool_from_cached(tool: &CachedTool) -> McpTool {
    let mut annotations = serde_json::Map::new();
    if tool.read_only {
        annotations.insert("readOnlyHint".to_owned(), serde_json::Value::Bool(true));
    }
    if tool.destructive {
        annotations.insert("destructiveHint".to_owned(), serde_json::Value::Bool(true));
    }
    McpTool {
        name: tool.name.clone(),
        title: None,
        description: tool.description.clone(),
        input_schema: (!tool.schema.is_null()).then(|| tool.schema.clone()),
        output_schema: (!tool.output_schema.is_null()).then(|| tool.output_schema.clone()),
        annotations: (!annotations.is_empty()).then_some(serde_json::Value::Object(annotations)),
    }
}

/// One published declaration. Closing it stops the watch; the proxy table
/// drops the row in the same call.
struct CachedClient {
    name: String,
    watch: Arc<ToolListWatch>,
}

impl HostedClient for CachedClient {
    fn name(&self) -> &str {
        &self.name
    }

    fn tool_list_watch(&self) -> Option<Arc<ToolListWatch>> {
        Some(self.watch.clone())
    }

    fn close(&self) {
        self.watch.stop();
    }
}

impl McpRuntime for McpRuntimeStore {
    fn live(&self, name: &str) -> Option<McpLive> {
        let remembered = {
            let entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
            entries.get(name).map(|entry| {
                (
                    entry.remembered,
                    entry.watch.cell().tools().len(),
                    entry.held.clone(),
                )
            })
        };
        if let Some((remembered, tools, held)) = remembered {
            if self.host.host().lookup_client(name).is_none() {
                return Some(McpLive {
                    state: "failed".to_owned(),
                    // The dial knows why this server is not serving; the cached
                    // row alone only knows that the host holds nothing.
                    error: self
                        .dial_failure(name)
                        .unwrap_or_else(|| "the host no longer holds this server".to_owned()),
                    ..McpLive::default()
                });
            }
            return Some(McpLive {
                state: "configured".to_owned(),
                tools: Some(tools),
                remembered,
                held,
                ..McpLive::default()
            });
        }
        // A connection published by another path (a live launch) has no cached
        // count here; the row says only what the host proves. The proxy row
        // outlives a disconnect, so only a live client counts as ready, and a
        // server that is down reports the dial's own reason rather than a
        // generic absence.
        if self.host.host().lookup_client(name).is_none() {
            return self.dial_failure(name).map(|error| McpLive {
                state: "failed".to_owned(),
                error,
                ..McpLive::default()
            });
        }
        Some(McpLive {
            state: "ready".to_owned(),
            ..McpLive::default()
        })
    }

    fn activate(
        &self,
        entry: &PluginEntry,
        force_enable: bool,
        root: &Path,
    ) -> Result<McpLive, McpRuntimeError> {
        // The activation record, not the declaration's auto_start, decides what
        // a non-forced activation starts (Go registers through the same record).
        if !force_enable && !starts_when_dialed(&self.activation, entry, &root.to_string_lossy()) {
            self.disconnect(&entry.name);
            return Ok(McpLive::state("disabled"));
        }
        let spec = spec_from_entry(entry, root, &self.state_dir);
        let (catalog, remembered, listed) = self.cached_catalog(&spec)?;
        let tool_count = catalog.tools.len();
        let held = catalog.held.clone();
        let cell = CatalogCell::new();
        cell.install(catalog.clone());
        let reader_catalog = catalog.clone();
        let reader = Arc::new(move || {
            Ok::<CatalogRead, CatalogFailure>(CatalogRead::new(reader_catalog.clone(), None))
        });
        let watch = self.host.watch(spec.clone(), None, true, reader, cell);
        let client = Arc::new(CachedClient {
            name: entry.name.clone(),
            watch: watch.clone(),
        });
        self.host
            .replace_server_backend(&entry.name, Some(client), self.next_generation(), None)
            .map_err(|err| McpRuntimeError::Failed(err.to_string()))?;
        self.entries
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(
                entry.name.clone(),
                RuntimeEntry {
                    watch,
                    remembered,
                    user_owned: entry.source.is_user_owned(),
                    spec,
                    listed,
                    held: held.clone(),
                },
            );
        Ok(McpLive {
            state: "configured".to_owned(),
            tools: Some(tool_count),
            remembered,
            held,
            ..McpLive::default()
        })
    }

    fn disconnect(&self, name: &str) -> bool {
        let held = self
            .entries
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(name)
            .is_some();
        // The dial keeps no row for a server the host no longer serves, so a
        // later open cannot be handed a catalog nothing dispatches.
        if let Some(dial) = self.dial.as_ref() {
            dial.forget(name);
        }
        let connected = self.host.host().lookup_client(name).is_some();
        if connected {
            let _ = self
                .host
                .replace_server_backend(name, None, self.next_generation(), None);
        }
        held || connected
    }

    fn reconnect(&self, entry: &PluginEntry, root: &Path) -> Result<McpLive, McpRuntimeError> {
        let Some(dial) = self.dial.as_ref() else {
            // No dial means no way to reach the endpoint at all: the refusal is
            // the machine's own, not this declaration's.
            return Err(McpRuntimeError::NoLauncher);
        };
        let dialing = dial.dial_one(entry, root).map_err(|error| match error {
            // stdio still rides the process launcher, which this build does
            // not have; every other class is a dial that ran and answered.
            crate::mcp_dial::DialError::Unsupported { .. } => McpRuntimeError::NoLauncher,
            other => McpRuntimeError::Failed(other.to_string()),
        })?;
        // The cached row published the watch the proxy no longer serves: the
        // live connection replaced it, so the stale count must not answer.
        self.entries
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&dialing.server);
        Ok(McpLive {
            state: "ready".to_owned(),
            tools: Some(dialing.listed),
            held: dialing.held,
            ..McpLive::default()
        })
    }

    fn signin(
        &self,
        entry: &PluginEntry,
        root: &Path,
        consent: &dyn SignInConsentGate,
    ) -> Result<McpLive, McpRuntimeError> {
        let spec = spec_from_entry(entry, root, &self.state_dir);
        let request = AuthorizationRequest {
            endpoint: spec.url.clone(),
            transport: spec.transport.clone(),
            headers: spec.headers.clone(),
            env: spec.env.clone(),
            state_dir: spec.state_dir.clone(),
            ..AuthorizationRequest::default()
        };
        // Go authorizeAndReconnect: the stored token first, then the server
        // reconnects with it. The gate runs before the browser opens.
        oauth::authorize_in_production(&request, consent).map_err(signin_error)?;
        self.reconnect(entry, root)
    }

    fn trust(&self, name: &str, digest: &str) -> Result<Vec<String>, McpRuntimeError> {
        let staged = {
            let entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
            entries.get(name).map(|entry| {
                (
                    entry.watch.clone(),
                    entry.held.clone(),
                    entry.user_owned,
                    entry.spec.clone(),
                    entry.listed.clone(),
                )
            })
        };
        let Some((watch, held, user_owned, spec, listed)) = staged else {
            return Err(McpRuntimeError::NoHeldTools);
        };
        if held.is_empty() {
            return Err(McpRuntimeError::NoHeldTools);
        }
        let path = self
            .pins_path(name, user_owned)
            .ok_or_else(|| McpRuntimeError::Failed("no MCP state directory".to_owned()))?;
        let names = accept_held_tools(&path, &held, digest).map_err(|err| match err {
            AcceptError::NoHeldTools => McpRuntimeError::NoHeldTools,
            AcceptError::DigestMismatch => McpRuntimeError::DigestMismatch,
            AcceptError::Record(message) => McpRuntimeError::Failed(message),
        })?;
        self.rejudge(name, &spec, &listed, &watch)?;
        Ok(names)
    }

    fn follow(&self, name: &str, follow: bool) -> Result<(), McpRuntimeError> {
        // The route writes the durable flag through the declaring source. The
        // store re-judges the catalogue it already published, so a followed
        // change moves out of the held set without waiting for a relaunch.
        let staged = {
            let entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
            entries.get(name).map(|entry| {
                (
                    entry.watch.clone(),
                    entry.user_owned,
                    entry.spec.clone(),
                    entry.listed.clone(),
                )
            })
        };
        let Some((watch, user_owned, spec, listed)) = staged else {
            return Ok(());
        };
        if let Some(path) = self.pins_path(name, user_owned) {
            set_tool_pins_follow(&path, follow).map_err(McpRuntimeError::Failed)?;
        }
        self.rejudge(name, &spec, &listed, &watch)
    }
}

impl McpRuntimeStore {
    /// Rebuilds the published catalogue after an approval or a follow change.
    /// The cell is swapped as one piece, the same way a live listing is.
    fn rejudge(
        &self,
        name: &str,
        spec: &Spec,
        listed: &[McpTool],
        watch: &Arc<ToolListWatch>,
    ) -> Result<(), McpRuntimeError> {
        let judgment = self.judge(spec, listed);
        let catalog = read_tool_catalog(spec, listed, &|_| judgment.clone(), &|schema| {
            Ok(schema.clone())
        })
        .map_err(|failure| McpRuntimeError::Failed(catalog_failure(&failure)))?;
        watch.cell().install(catalog.clone());
        if let Some(entry) = self
            .entries
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get_mut(name)
        {
            entry.held = catalog.held;
        }
        Ok(())
    }
}

#[cfg(test)]
#[path = "mcp_runtime_tests.rs"]
mod tests;
