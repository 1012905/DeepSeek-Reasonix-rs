//! The hub write side: the runtime open/publish machine (Go serve
//! `hub.go` `openBound` + `publish`). One open builds a runtime from
//! resolved construction inputs — provider client, tools registry, system
//! prompt — adopts the turn controller over them, and publishes it under a
//! minted id so `runtimes()` names it and the runtime routes can address
//! it.
//!
//! The construction inputs arrive typed ([`RuntimeSpec`]) because the
//! config→client edge lives in serve/CLI (ADR-0001 layering); the hub is
//! one layer below it. The broadcaster and the emit chain over it arrive
//! through [`RuntimeKitFactory`] for the same reason: those entities live
//! in serve and assembly.

use std::sync::Arc;
use std::time::Duration;

use reasonix_agent::approval::ApprovalConfig;
use reasonix_agent::config::AgentConfig;
use reasonix_agent::sink::Sink;
use reasonix_provider::config::{ClientConfig, build_client};
use reasonix_state::memory::Options;
use reasonix_tools::wiring::{ExternalToolDescriptor, WireEnv};

use crate::controller::BroadcasterHandle;
use crate::model::{HubRefusal, OpenRuntimeRequest, RuntimeId, RuntimeSummary};
use crate::paths::session_dir_for;
use crate::seams::{ExtensionSurfaceProvider, LegacyListingsMount, LegacyMigrationRunner};
use crate::turns::{TurnController, TurnControllerParts};

use super::{Hub, RuntimeSlot, runtime_summary};

#[derive(Debug, Clone, Copy, Default)]
pub struct MemoryRuntimeOptions {
    pub pinned_budget_chars: i64,
    pub recall_limit: i64,
    pub recall_max_chars: i64,
    pub instructions_unverified: bool,
}

/// The provider-declared wallet a `/balance` read consults (Go
/// `control.Balance` over `billing.Store` with the active provider entry).
/// `None` means the provider declares no wallet and the route answers 204.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RuntimeWallet {
    /// The declared balance URL (Go `ProviderEntry.BalanceURL`).
    pub url: String,
    /// The declared response shape (Go `ProviderEntry.BalanceFormat`); empty
    /// falls back to the shape the vendor host implies.
    pub format: String,
    /// The credential the read presents.
    pub api_key: String,
    /// The preference balance lines are rendered in (Go
    /// `DisplayForCurrency(bc.DisplayCurrency())`).
    pub display_currency: String,
}

/// The resolved construction inputs one runtime is built from (Go
/// `boot.Options`' provider/prompt/workspace subset, handed over typed).
#[derive(Debug, Clone)]
pub struct RuntimeSpec {
    /// Provider base endpoint, e.g. `https://api.deepseek.com/v1`.
    pub endpoint: String,
    /// Resolved API key; empty sends none (a local endpoint may need no
    /// key).
    pub api_key: String,
    /// The configured model; a request naming one overrides it.
    pub model: String,
    /// The canonical `provider/model` reference the config resolved. `/context/
    /// window` writes the declaration against this model's override, not the
    /// endpoint (Go `currentModelRef`).
    pub provider_ref: String,
    /// Which job the configured wire answers (Go `config.AnswersFor`). A
    /// decision-only wire refuses a conversation open with
    /// `model.decision_only` instead of failing inside the client.
    pub answers: reasonix_contract::provider::Answers,
    /// The rate card the configured provider descriptor declares (Go
    /// `AgentConfig.Pricing` = `entry.Price`). `None` keeps quotes unpriced.
    pub pricing: Option<reasonix_contract::pricing::rates::RateCard>,
    /// The provider-declared wallet `/balance` reads. `None` answers 204.
    pub wallet: Option<RuntimeWallet>,
    /// The cache-stable system prompt the transcript opens with.
    pub system_prompt: String,
    /// The workspace a request without a root falls back to.
    pub workspace_root: String,
    /// Configured permission rules carried across the config→hub boundary
    /// without making Session depend on Config.
    pub policy: reasonix_safety::permission::Policy,
    pub memory_policy: reasonix_tools::wiring::MemoryToolPolicy,
    pub memory_options: MemoryRuntimeOptions,
    /// Resolved `tools.protect_changed_files`: the writers share one
    /// changed-file views record unless the config opts out (Go
    /// `cfg.Tools.ChangedFilesProtected()`); unset resolves to protected on,
    /// so the zero value keeps that default.
    pub changed_files_protected: bool,
    /// Resolved `tools.bash_timeout_seconds` as a `Duration` (Go
    /// `cfg.Tools.BashTimeoutSeconds`). `Duration::ZERO` means unset: the
    /// assembled bash tool falls back to the built-in host cap instead of
    /// running without a deadline.
    pub bash_timeout: Duration,
    /// `[sandbox] allow_write` roots the session-data guard honors as the
    /// sanctioned escape hatch (Go `cfg.AllowWriteRoots()`).
    pub allow_write_roots: Vec<String>,
    /// Extension/MCP tools the host resolved from the ext snapshot, merged
    /// onto the runtime registry after the built-in batch. Empty leaves the
    /// registry unchanged (no configured server, no external tools).
    pub external_tools: Vec<ExternalToolDescriptor>,
    /// The per-server MCP catalogs the host published (Go
    /// `registerConfiguredServer`): each is bound onto the runtime registry
    /// by [`bind_mcp_server`](reasonix_tools::wiring::bind_mcp_server), so
    /// its namespace, aliases, annotation hints and disabled/held policy
    /// answer off the live registry. Empty means no server has published a
    /// catalog yet.
    pub mcp_bindings: Vec<reasonix_tools::wiring::McpServerBinding>,
}

impl Default for RuntimeSpec {
    fn default() -> Self {
        Self {
            endpoint: String::new(),
            api_key: String::new(),
            model: String::new(),
            provider_ref: String::new(),
            answers: reasonix_contract::provider::Answers::default(),
            pricing: None,
            wallet: None,
            system_prompt: String::new(),
            workspace_root: String::new(),
            policy: reasonix_safety::permission::Policy::default(),
            memory_policy: reasonix_tools::wiring::MemoryToolPolicy::default(),
            memory_options: MemoryRuntimeOptions::default(),
            changed_files_protected: true,
            bash_timeout: Duration::ZERO,
            allow_write_roots: Vec::new(),
            external_tools: Vec::new(),
            mcp_bindings: Vec::new(),
        }
    }
}

/// What one open needs from the host beside the spec: the runtime's event
/// fan-out and the sink its turns emit through (Go: `bc := NewBroadcaster()`
/// plus `paneSink := h.decorateSink(bc)` — one per pane, never shared).
#[derive(Clone)]
pub struct RuntimeKit {
    pub broadcaster: Arc<dyn BroadcasterHandle>,
    pub sink: Arc<dyn Sink>,
    /// The interactive approval surface the desktop host resolved for this
    /// runtime (Go: publish-time `EnableInteractiveApproval`). Non-desktop
    /// callers may deliberately leave it `None` for the headless bootstrap.
    pub approval: Option<ApprovalConfig>,
}

/// Mints one [`RuntimeKit`] per open. The factory is the host's
/// collaborator (Go `HubOptions` carrying what a pane needs): session is
/// below the broadcaster's and the emit chain's owners, so it cannot build
/// them itself.
pub trait RuntimeKitFactory: Send + Sync {
    fn kit(&self) -> RuntimeKit;
}

/// The open machine installed on a hub (Go `HubOptions`' construction
/// subset).
pub struct HubOptions {
    pub spec: RuntimeSpec,
    pub kit: Arc<dyn RuntimeKitFactory>,
    /// The ext uihub surface provider installed on every opened controller
    /// (Go `SetExtensionUI`). `None` leaves the read accessor empty.
    pub extension_surfaces: Option<Arc<dyn ExtensionSurfaceProvider>>,
    /// The one-time legacy v0.x migration runner the boot lane installs.
    pub legacy_migration: Option<Arc<dyn LegacyMigrationRunner>>,
    /// The background legacy-listings frontend mount the serve/boot lane installs.
    pub legacy_listings: Option<Arc<dyn LegacyListingsMount>>,
}

impl Hub {
    /// Go `Hub.Open`: builds a runtime for the request, or refuses with
    /// the typed identity of why it could not. A session a published
    /// runtime is already driving is refused with the holder's id — Go
    /// focuses it, and the pane-focus machine is not ported; returning the
    /// holder would claim an open that did not run.
    pub fn open_runtime(&self, req: OpenRuntimeRequest) -> Result<RuntimeSummary, HubRefusal> {
        let machine = match self.machine.as_ref() {
            Some(machine) => machine,
            None => return Err(HubRefusal::UnsupportedInThisBuild),
        };
        // One transcript, one writer: checked on the canonical path before
        // anything is built, so a refused open constructs nothing.
        let session_path = req.session_path.trim();
        if !session_path.is_empty()
            && let Some(id) = self.find_session(session_path)
        {
            return Err(HubRefusal::AlreadyOpen { id: id.0 });
        }
        let root = self.open_root(&req)?;
        let model = first_non_empty(&[req.model.as_str(), machine.spec.model.as_str()])
            .ok_or(HubRefusal::MissingField { field: "model" })?
            .to_owned();
        // A wire that answers the decision job cannot open a conversation
        // (Go `NewProviderWithProxy`'s AnswersMismatchError): the refusal
        // keeps its identity instead of surfacing as a decorator failure.
        if machine.spec.answers != reasonix_contract::provider::Answers::Chat {
            return Err(HubRefusal::AnswersMismatch {
                model_ref: model,
                has: machine.spec.answers,
                want: reasonix_contract::provider::Answers::Chat,
            });
        }
        let endpoint = machine.spec.endpoint.trim();
        if endpoint.is_empty() {
            return Err(HubRefusal::MissingField { field: "endpoint" });
        }

        let mut client_cfg = ClientConfig::new("", endpoint, &model);
        client_cfg.api_key = machine.spec.api_key.clone();
        let provider: Arc<dyn reasonix_provider::Provider> = Arc::new(
            build_client(&client_cfg).map_err(|err| HubRefusal::ProviderConfig {
                message: err.to_string(),
            })?,
        );

        let kit = machine.kit.kit();
        // Go `SessionDirFor(root)`: the workspace's own transcript
        // directory when the hub has a state root, else the global store.
        // No state root keeps the transcript in memory until a path is
        // pinned — `session_dir_for` would name a relative `sessions`.
        let session_dir = if self.paths.state_root.as_os_str().is_empty() {
            String::new()
        } else {
            session_dir_for(&self.paths.state_root, &root)
                .to_string_lossy()
                .into_owned()
        };
        let memory_options = machine.spec.memory_options;
        let memory_policy = machine.spec.memory_policy;
        let memory = Arc::new(crate::memory::FilesystemMemoryStore::loaded_with_policy(
            Options {
                cwd: root.clone().into(),
                user_dir: self.paths.state_root.clone(),
                pinned_budget_chars: memory_options.pinned_budget_chars,
                recall_limit: memory_options.recall_limit,
                recall_max_chars: memory_options.recall_max_chars,
                proactive: match memory_policy.proactive {
                    reasonix_tools::wiring::MemoryProactiveMode::Off => "off",
                    reasonix_tools::wiring::MemoryProactiveMode::Auto => "auto",
                    reasonix_tools::wiring::MemoryProactiveMode::Ask => "ask",
                }
                .to_owned(),
            },
            crate::memory_prompt::MemoryProjectionPolicy {
                instructions_unverified: memory_options.instructions_unverified,
                retrieval: memory_policy.retrieval == reasonix_tools::wiring::MemoryMode::On,
            },
        ));
        memory.set_ask_before_remember(
            memory_policy.proactive == reasonix_tools::wiring::MemoryProactiveMode::Ask,
        );
        let assembled = open_registry(
            memory.clone(),
            &root,
            memory_policy,
            &self.paths.state_root,
            &machine.spec.allow_write_roots,
            machine.spec.changed_files_protected,
            machine.spec.bash_timeout,
            &machine.spec.mcp_bindings,
            &machine.spec.external_tools,
        );
        let ctrl = TurnController::new(TurnControllerParts {
            config: AgentConfig {
                model_ref: model.clone(),
                system_prompt: machine.spec.system_prompt.clone(),
                pricing: machine.spec.pricing,
                ..AgentConfig::default()
            },
            provider,
            registry: assembled.registry_arc(),
            sink: kit.sink,
            workspace_root: root.clone(),
            session_dir,
            label: model,
            approval: kit.approval,
            policy: machine.spec.policy.clone(),
            memory: Some(memory),
        });
        // The policy is bound where the runtime is opened: every file call
        // the agent dispatches is admitted against the same roots the
        // registry was assembled under (Go `Options.CheckTargetAccess`).
        ctrl.set_target_access(Arc::new(crate::target_access::AssembledTargetAccess::new(
            assembled.clone(),
        )));
        if let Some(wallet) = machine.spec.wallet.clone() {
            ctrl.set_wallet(wallet);
        }
        if !machine.spec.provider_ref.is_empty() {
            ctrl.set_provider_ref(&machine.spec.provider_ref);
        }
        // Go resumes into the named transcript: an existing transcript is
        // loaded through the sessionstore loader and its messages seed this
        // controller; a not-yet-created path stays a fresh pin.
        if !session_path.is_empty() {
            ctrl.resume_transcript(session_path)
                .map_err(|err| HubRefusal::ResumeTranscript {
                    path: session_path.to_owned(),
                    message: err.to_string(),
                })?;
        }
        // Hub-level collaborators install on every opened controller: the ext
        // surface provider (Go `SetExtensionUI`), the legacy migration runner
        // and the legacy-listings mount. A `None` slot leaves the seam a no-op.
        if let Some(provider) = &machine.extension_surfaces {
            ctrl.set_extension_surfaces(provider.clone());
        }
        if let Some(runner) = &machine.legacy_migration {
            ctrl.set_legacy_migration_runner(runner.clone());
        }
        if let Some(mount) = &machine.legacy_listings {
            ctrl.set_legacy_listings_mount(mount.clone());
        }

        let id = self.next_id();
        let summary = runtime_summary(&id, ctrl.as_ref());
        self.runtimes
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .push(RuntimeSlot {
                id,
                controller: ctrl.clone(),
                broadcaster: Some(kit.broadcaster),
                turn: Some(ctrl),
            });
        Ok(summary)
    }

    /// The machine-built turn group of one published runtime (Go
    /// `rt.Server.Controller()` — the concrete controller a runtime route
    /// drives). A host-adopted runtime carries its write side itself and
    /// answers `None`.
    pub fn turn_controller(&self, runtime: RuntimeId) -> Option<Arc<TurnController>> {
        self.runtimes
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .find(|slot| slot.id == runtime)
            .and_then(|slot| slot.turn.clone())
    }

    /// Go `resolveRoot`'s ported chain: the request's root, the installed
    /// spec's workspace, then an open runtime's root. The remaining Go
    /// fallbacks (session-path parent, launch workspaces, auto workspace)
    /// are the workspace-resolution machine and stay unported.
    fn open_root(&self, req: &OpenRuntimeRequest) -> Result<String, HubRefusal> {
        let spec_root = self
            .machine
            .as_ref()
            .map(|machine| machine.spec.workspace_root.as_str())
            .unwrap_or_default();
        let root = first_non_empty(&[req.root.as_str(), spec_root])
            .map(str::to_owned)
            .or_else(|| {
                self.runtimes()
                    .first()
                    .map(|rt| rt.root.clone())
                    .filter(|root| !root.is_empty())
            })
            .ok_or(HubRefusal::NoWorkspace)?;
        // Go `resolveWorkspaceDir`: absolute, existing, a directory.
        let abs = std::path::absolute(root.trim())
            .map_err(|_| HubRefusal::WorkspaceMissing { path: root.clone() })?
            .to_string_lossy()
            .into_owned();
        if !std::path::Path::new(&abs).is_dir() {
            return Err(HubRefusal::WorkspaceMissing { path: abs });
        }
        Ok(abs)
    }
}

/// The first non-empty trimmed member, in order.
fn first_non_empty<'a>(values: &[&'a str]) -> Option<&'a str> {
    values
        .iter()
        .map(|value| value.trim())
        .find(|value| !value.is_empty())
}

/// The registry one runtime drives. Assembly walks the frozen sixteen-step
/// order (`reasonix_tools::assembly`), so the read/write families, the web,
/// browser, computer, media and plan domains, the session tools and the skill
/// tools all land at their Go positions instead of being appended by hand.
///
/// The `ask` tool is registered whether or not an asker is installed: the
/// schema is cache-stable, and a headless run answers "unresolved" from the
/// tool itself rather than advertising a different surface per posture.
/// Steps whose tools need a process, provider or config source (extension
/// loading, the capability proxy, the catalog gate) stay empty here and land
/// with the slices that own those hosts.
#[allow(clippy::too_many_arguments)]
fn open_registry(
    memory: Arc<crate::memory::FilesystemMemoryStore>,
    root: &str,
    memory_policy: reasonix_tools::wiring::MemoryToolPolicy,
    state_root: &std::path::Path,
    allow_write_roots: &[String],
    protect_views: bool,
    bash_timeout: Duration,
    mcp_bindings: &[reasonix_tools::wiring::McpServerBinding],
    external_tools: &[ExternalToolDescriptor],
) -> Arc<reasonix_tools::wiring::AssembledTools> {
    // Go `resolveToolEnvironment`: the guard is built once for the state root
    // and the explicit allow_write entries; an empty state root stays
    // unconfined.
    let guard = Arc::new(reasonix_tools::builtin::SessionDataGuard::new(
        &state_root.to_string_lossy(),
        allow_write_roots,
    ));
    let env = WireEnv {
        workspace_root: root.to_owned(),
        memory_store: Some(memory),
        memory_policy,
        protect_views,
        read_roots: Vec::new(),
        session_guard: Some(guard),
        bash_timeout,
        ..WireEnv::default()
    };
    // The assembly keeps its policy beside the registry: the same object that
    // dispatches also admits, so a runtime cannot execute a call its own
    // roots and declared write paths refuse.
    let assembled = reasonix_tools::wiring::assemble_tools_with_env(&env);
    let registry = assembled.registry();
    // The ext/MCP contributions land after the built-in batch; an empty list
    // leaves the built-ins as the whole surface.
    reasonix_tools::wiring::register_external_tools(registry, external_tools);
    // Each published server catalog owns one namespace; the binding applies
    // the disabled/held policy before any definition registers, then swaps
    // the namespace in one hold.
    for binding in mcp_bindings {
        reasonix_tools::wiring::bind_mcp_server(registry, binding);
    }
    Arc::new(assembled)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hub::HubPaths;

    #[test]
    fn ids_mint_in_publish_order() {
        let tmp = crate::test_support::tempdir();
        let hub = Hub::new(HubPaths {
            state_root: tmp.path().to_path_buf(),
        });
        assert_eq!(hub.next_id(), RuntimeId("r1".into()));
        assert_eq!(hub.next_id(), RuntimeId("r2".into()));
    }
}
