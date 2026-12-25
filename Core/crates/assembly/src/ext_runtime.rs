//! The composition root's extension-runtime bridge (LEDGER TOOL-041): the one
//! object that can answer what an `ext__` card asks about a plugin runtime.
//!
//! `reasonix-tools` mints the cards and `reasonix-ext` owns the sidecars, and
//! neither can name the other (ADR-0001), so the four host answers are assembled
//! here from the installed state and the live processes. Parity target: Go
//! `internal/assembly/boot/extension_tools.go` (`extensionTool.Execute` through
//! `sidecar.WithReady`) with `internal/ext/extension/sidecar/{tools,lazy}.go`.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::Value;

use reasonix_ext::lifecycle::{SessionContext, ToolSpec};
use reasonix_ext::sidecar::client::{Client, ClientOptions};
use reasonix_ext::sidecar::installed::{
    InstalledRuntimePackage, RuntimeTool as ManifestTool, load_runtime_packages,
};
use reasonix_session::seams::{
    ExtensionRuntimeCall, ExtensionRuntimeDecl, ExtensionRuntimeDispatch, ExtensionRuntimeFailure,
    ExtensionRuntimePort, ExtensionToolDecl,
};

/// Go `extensionToolTimeout`: one call's bound, however long its own work runs.
const TOOL_CALL_TIMEOUT: Duration = Duration::from_secs(5 * 60);

/// The live sidecars one launch started, and what they were launched from.
struct BridgeState {
    home: PathBuf,
    options: ClientOptions,
    live: Mutex<BTreeMap<String, Arc<Client>>>,
    spawning: Mutex<()>,
}

/// The launch's extension runtimes: installed state as the only source, and a
/// sidecar started on the first call that needs one. A host with no installed
/// runtime therefore starts no process at all.
pub struct ExtensionRuntimeBridge {
    state: Arc<BridgeState>,
}

impl ExtensionRuntimeBridge {
    /// The bridge for one launch, over the home the installer writes its state
    /// to. `None` when that home cannot be named — the same answer the config
    /// overlay gives an unresolved root, and it leaves every card unbound.
    pub fn for_launch(workspace_root: &str) -> Option<Self> {
        let home = reasonix_serve::boot::reasonix_home_dir();
        if home.as_os_str().is_empty() {
            return None;
        }
        let session = SessionContext {
            session_id: crate::host::instance_id(),
            workspace_root: workspace_root.to_owned(),
            generation: 1,
            epoch: String::new(),
        };
        Some(Self::new(home, session))
    }

    /// A bridge over one home, with the session identity its sidecars see.
    pub fn new(home: PathBuf, session: SessionContext) -> Self {
        Self {
            state: Arc::new(BridgeState {
                options: ClientOptions {
                    session,
                    ..ClientOptions::default()
                },
                home,
                live: Mutex::new(BTreeMap::new()),
                spawning: Mutex::new(()),
            }),
        }
    }

    /// The port a construction spec hands each runtime it opens.
    pub fn port(&self) -> ExtensionRuntimePort {
        ExtensionRuntimePort::new(Arc::new(BridgeHandle {
            state: Arc::clone(&self.state),
        }))
    }

    /// The installed runtimes re-read now. `Err` is the state file refusing to be
    /// read at all, which is not the answer "nothing is installed" — the latter
    /// is `Ok(0)`.
    pub fn reread(&self) -> Result<usize, reasonix_ext::sidecar::installed::InstallStateError> {
        Ok(load_runtime_packages(&self.state.home)?.packages.len())
    }

    /// Stops every live sidecar, which is what a reload needs: the next call
    /// starts the package the installed state names now, or reports that none is
    /// installed. The map lock is released before the processes are dropped.
    pub fn retire_all(&self) -> usize {
        let retired = {
            let mut live = self
                .state
                .live
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            std::mem::take(&mut *live)
        };
        retired.len()
    }

    /// The installed runtimes and the declarations their cards mint from (Go
    /// `addExtensionTools`). A started runtime contributes the tools it
    /// activated; one still deferred contributes its manifest's list, which is
    /// the only description the model has ever been shown. An unreadable
    /// installed state is no runtimes, never a failed open.
    pub fn declarations(&self) -> Vec<ExtensionRuntimeDecl> {
        let packages = match load_runtime_packages(&self.state.home) {
            Ok(packages) => packages,
            Err(_) => return Vec::new(),
        };
        packages
            .packages
            .iter()
            .map(|package| ExtensionRuntimeDecl {
                plugin_id: package.plugin_id().to_owned(),
                declarations: self.state.offered_declarations(package),
                dynamic_tools: package.runtime().dynamic_tools,
            })
            .collect()
    }
}

impl BridgeState {
    /// The installed, enabled runtime one plugin id names, or `None` when the
    /// installed state carries none: a disabled or uninstalled package stops
    /// being a launch candidate at once.
    fn installed(
        &self,
        plugin_id: &str,
    ) -> Result<Option<InstalledRuntimePackage>, ExtensionRuntimeFailure> {
        let packages = load_runtime_packages(&self.home).map_err(|err| {
            ExtensionRuntimeFailure::Unavailable {
                plugin: plugin_id.to_owned(),
                detail: err.to_string(),
            }
        })?;
        Ok(packages
            .packages
            .into_iter()
            .find(|package| package.plugin_id() == plugin_id))
    }

    /// The sidecar for a plugin, if one is still serving.
    fn live(&self, plugin_id: &str) -> Option<Arc<Client>> {
        let client = self
            .live
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(plugin_id)
            .cloned()?;
        (!client.exited()).then_some(client)
    }

    /// The sidecar that answers a call, starting it when nothing is up (Go
    /// `Manager.WithReady` over `EnsureReady`). The map lock is dropped before a
    /// handshake: a slow runtime cannot hold up the plugins already serving, and
    /// the launch lock is what keeps two cold calls from spawning one process
    /// twice.
    fn ready(&self, plugin_id: &str) -> Result<Arc<Client>, ExtensionRuntimeFailure> {
        let not_running = || ExtensionRuntimeFailure::NotRunning {
            plugin: plugin_id.to_owned(),
        };
        if let Some(client) = self.live(plugin_id) {
            if self.still_installed(&client, plugin_id)? {
                return Ok(client);
            }
            self.retire(plugin_id);
            return Err(ExtensionRuntimeFailure::PackageChanged {
                plugin: plugin_id.to_owned(),
            });
        }
        let _launch = self.spawning.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(client) = self.live(plugin_id) {
            return Ok(client);
        }
        let package = self.installed(plugin_id)?.ok_or_else(not_running)?;
        let client = Arc::new(Client::start(&package, &self.options).map_err(|err| {
            ExtensionRuntimeFailure::Unavailable {
                plugin: plugin_id.to_owned(),
                detail: err.to_string(),
            }
        })?);
        self.live
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(plugin_id.to_owned(), Arc::clone(&client));
        Ok(client)
    }

    /// Go `validateLiveCall`: a call runs only against the package its sidecar
    /// was launched from, so an edited or disabled one stops the call instead of
    /// running a binary nobody described.
    fn still_installed(
        &self,
        client: &Client,
        plugin_id: &str,
    ) -> Result<bool, ExtensionRuntimeFailure> {
        Ok(match self.installed(plugin_id)? {
            Some(package) => &package == client.package(),
            None => false,
        })
    }

    /// Stops a sidecar whose installed package no longer matches, so the next
    /// call either starts the current package or reports that none is installed.
    fn retire(&self, plugin_id: &str) {
        let client = self
            .live
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(plugin_id);
        drop(client);
    }

    /// The declarations a runtime answers with now (Go `Client.DeclaredTools`):
    /// the manifest's, plus the handshake's specs for a runtime that may
    /// activate tools its manifest never described. Unfiltered, because this is
    /// what a registered card is rechecked against.
    fn live_declarations(client: &Client) -> Vec<ExtensionToolDecl> {
        let runtime = client.package().runtime();
        let mut declared: Vec<ExtensionToolDecl> =
            runtime.tools.iter().map(manifest_declaration).collect();
        if runtime.dynamic_tools
            && let Some(result) = client.handshake_result()
        {
            declared.extend(result.tool_specs.iter().map(spec_declaration));
        }
        declared
    }

    /// What a runtime offers the model at registration: a live one's manifest
    /// declarations it actually activated (Go's live loop skips the rest), a
    /// deferred one its whole manifest list, since its handshake has not said
    /// otherwise yet.
    fn offered_declarations(&self, package: &InstalledRuntimePackage) -> Vec<ExtensionToolDecl> {
        let manifest = package
            .runtime()
            .tools
            .iter()
            .map(manifest_declaration)
            .collect::<Vec<_>>();
        let Some(client) = self.live(package.plugin_id()) else {
            return manifest;
        };
        let live = Self::live_declarations(&client);
        live.into_iter()
            .filter(|decl| {
                client
                    .tool_names()
                    .iter()
                    .any(|served| served == &decl.name)
            })
            .collect()
    }
}

/// Runs the calls; the bridge owns the state it reads.
struct BridgeHandle {
    state: Arc<BridgeState>,
}

impl ExtensionRuntimeDispatch for BridgeHandle {
    fn declared_tools(&self, plugin_id: &str) -> Vec<ExtensionToolDecl> {
        if let Some(client) = self.state.live(plugin_id) {
            return BridgeState::live_declarations(&client);
        }
        self.state
            .installed(plugin_id)
            .ok()
            .flatten()
            .map(|package| {
                package
                    .runtime()
                    .tools
                    .iter()
                    .map(manifest_declaration)
                    .collect()
            })
            .unwrap_or_default()
    }

    /// A running runtime answers from the tools it activated (Go `ServesTool`);
    /// one that has not started answers from its manifest, because starting it
    /// is the dispatch's own decision and it reports its own failure.
    fn serves_tool(&self, plugin_id: &str, tool_name: &str) -> bool {
        match self.state.live(plugin_id) {
            Some(client) => serves(&client, tool_name),
            None => self
                .declared_tools(plugin_id)
                .iter()
                .any(|decl| decl.name == tool_name),
        }
    }

    fn ensure_ready(
        &self,
        plugin_id: &str,
    ) -> Result<Vec<ExtensionToolDecl>, ExtensionRuntimeFailure> {
        let client = self.state.ready(plugin_id)?;
        Ok(BridgeState::live_declarations(&client))
    }

    fn call_tool(
        &self,
        plugin_id: &str,
        tool_name: &str,
        arguments: &Value,
    ) -> Result<ExtensionRuntimeCall, ExtensionRuntimeFailure> {
        let client = self.state.ready(plugin_id)?;
        if !serves(&client, tool_name) {
            return Err(ExtensionRuntimeFailure::NotServed {
                plugin: plugin_id.to_owned(),
                tool: tool_name.to_owned(),
            });
        }
        let answer = client
            .call_tool(tool_name, arguments, TOOL_CALL_TIMEOUT)
            .map_err(|err| ExtensionRuntimeFailure::Unavailable {
                plugin: plugin_id.to_owned(),
                detail: err.to_string(),
            })?;
        Ok(ExtensionRuntimeCall {
            is_error: answer.is_error,
            content: answer.content,
        })
    }
}

/// Whether this sidecar activated the named tool at its handshake.
fn serves(client: &Client, tool_name: &str) -> bool {
    client.tool_names().iter().any(|served| served == tool_name)
}

/// One manifest declaration, whose schema is part of the contract the digest of
/// a registered card is rechecked against.
fn manifest_declaration(tool: &ManifestTool) -> ExtensionToolDecl {
    ExtensionToolDecl {
        name: tool.name.clone(),
        description: tool.description.clone(),
        input_schema: tool.input_schema.clone(),
        read_only: tool.read_only,
    }
}

/// One tool a dynamic runtime described at its handshake; the client validated
/// these bytes, so an undecodable schema is not a case this arm can reach.
fn spec_declaration(spec: &ToolSpec) -> ExtensionToolDecl {
    ExtensionToolDecl {
        name: spec.name.clone(),
        description: spec.description.clone(),
        input_schema: serde_json::from_str(spec.input_schema.get()).unwrap_or(Value::Null),
        read_only: spec.read_only,
    }
}
