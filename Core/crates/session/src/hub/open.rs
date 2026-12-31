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
use reasonix_tools::abi::Tool;
use reasonix_tools::wiring::{ExternalToolDescriptor, WireEnv};

use crate::controller::{BroadcasterHandle, Controller};
use crate::delegation::HubDelegation;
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

/// Whether the host resolved a provider source for a runtime.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ProviderPosture {
    /// The spec names a source; the open builds a client from it.
    #[default]
    Configured,
    /// The host resolved none (Go `config.UnconfiguredRef`): the runtime
    /// opens on the placeholder and every turn is refused with
    /// `provider.none_configured`.
    Unconfigured,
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
    /// Whether the spec names a provider source at all.
    pub provider_posture: ProviderPosture,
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
    /// The same rules as the file wrote them, so the open can report the ones
    /// no tool will ever match (Go `reportDormantPermissionRules`).
    pub permission_rules: crate::permission_vocabulary::SavedRules,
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
    /// The model's declared context window (Go `build.go:530`), carried so
    /// the launch installs a window the read models answer for. 0 = undeclared.
    pub context_window: i64,
    /// The config-normalized `[agent] compact_ratio` (Go `build.go:531`).
    pub compact_ratio: f64,
    /// The stored `[tools.shell]` pin (Go boot's `ShellDiscovery` facts).
    /// `None` keeps the bash tool on lazy host detection.
    pub shell_pin: Option<reasonix_tools::wiring::ShellPin>,
    /// The `[sandbox]` projection the shell tool launches under (Go
    /// `resolveToolEnvironment`'s spec). The zero value confines nothing, so a
    /// host that declares no sandbox keeps the pre-projection behavior.
    pub bash_spec: reasonix_safety::sandbox::Spec,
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
    /// The live servers those catalogs came from. Bound, each card in
    /// [`mcp_bindings`](Self::mcp_bindings) dispatches its call; unbound, the
    /// catalog still reaches the model and only the call refuses
    /// (Go's lazy tool before its host bound the runtime).
    pub mcp_dispatch: crate::seams::McpDispatchPort,
    /// The provider entry's reasoning posture (Go `NewProviderWithProxy`'s
    /// entry): the built depth, protocol, and declared vocabulary the open
    /// wires onto the client so a per-request override has a ladder.
    pub effort: String,
    pub reasoning_protocol: String,
    pub supported_efforts: Vec<String>,
    /// The installed extension runtimes whose tools this registry mints `ext__`
    /// cards from (Go `addExtensionTools`' deferred loop). Empty — the answer for
    /// a host with nothing installed — leaves the registry unchanged.
    pub extension_runtimes: Vec<crate::seams::ExtensionRuntimeDecl>,
    /// The bridge those declarations came from. Bound, each `ext__` card runs its
    /// call on the live sidecar and reads its live declarations for the contract
    /// digest; unbound, the cards carry their own seam-unwired refusal.
    pub extension_runtime: crate::seams::ExtensionRuntimePort,
    /// The machine's peer spool and the switches the user's file states (Go
    /// `boot.PeersOptions`). `None` leaves the peer cards out of the registry.
    pub peers: Option<Arc<crate::peers::PeerHost>>,
    /// The web ports the launch resolved (Go `boot.Build`'s fetch host and
    /// search/fetch chains): bound, the web tools answer through them; all
    /// `None` keeps every seam refusal exactly as an unbound runtime answers
    /// today.
    pub web: reasonix_agent::web::WebPorts,
    /// The host's job table (Go `Controller.jobs`, injected through
    /// `boot.Options.Jobs`): built once per launch and adopted by every runtime,
    /// so a job started before a rebind still answers after it.
    pub jobs: crate::seams::JobTablePort,
    /// The launch's live sub-agent runs (Go `SubagentStore.live`): one table for
    /// every runtime of a hub, so a child on its own thread is still reported
    /// running after the runtime that started it is replaced.
    pub subagent_runs: Arc<crate::delegation::SubagentRunTable>,
}

impl Default for RuntimeSpec {
    fn default() -> Self {
        Self {
            endpoint: String::new(),
            api_key: String::new(),
            model: String::new(),
            provider_posture: ProviderPosture::Configured,
            provider_ref: String::new(),
            answers: reasonix_contract::provider::Answers::default(),
            pricing: None,
            wallet: None,
            system_prompt: String::new(),
            workspace_root: String::new(),
            policy: reasonix_safety::permission::Policy::default(),
            permission_rules: crate::permission_vocabulary::SavedRules::default(),
            memory_policy: reasonix_tools::wiring::MemoryToolPolicy::default(),
            memory_options: MemoryRuntimeOptions::default(),
            changed_files_protected: true,
            bash_timeout: Duration::ZERO,
            context_window: 0,
            compact_ratio: 0.0,
            shell_pin: None,
            bash_spec: reasonix_safety::sandbox::Spec::default(),
            allow_write_roots: Vec::new(),
            external_tools: Vec::new(),
            mcp_bindings: Vec::new(),
            mcp_dispatch: crate::seams::McpDispatchPort::default(),
            effort: String::new(),
            reasoning_protocol: String::new(),
            supported_efforts: Vec::new(),
            extension_runtimes: Vec::new(),
            extension_runtime: crate::seams::ExtensionRuntimePort::default(),
            peers: None,
            jobs: crate::seams::JobTablePort::default(),
            subagent_runs: Arc::new(crate::delegation::SubagentRunTable::default()),
            web: reasonix_agent::web::WebPorts::default(),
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

/// What one [`Hub::leave_unconfigured`] did, observed rather than assumed:
/// the caller is told which runtimes moved and which kept their placeholder.
#[derive(Debug)]
pub enum LeaveUnconfigured {
    /// No runtime sits on the placeholder, so nothing was moved (Go's
    /// `currentModelRef != config.UnconfiguredRef` early return).
    NothingToMove,
    /// The host resolved no source for the reference the save wrote. Nothing
    /// was replaced; every placeholder is still a placeholder.
    Unresolved { model_ref: String },
    /// One outcome per placeholder runtime, in publish order. A runtime that
    /// could not be rebuilt keeps its placeholder and reports the refusal.
    Moved(Vec<(RuntimeId, Result<RuntimeSummary, HubRefusal>)>),
}

impl Hub {
    /// Go `Hub.Open`: builds a runtime for the request, or refuses with
    /// the typed identity of why it could not. A session a published
    /// runtime is already driving answers with that runtime (Go focuses
    /// the holder), so one transcript keeps one writer.
    pub fn open_runtime(&self, req: OpenRuntimeRequest) -> Result<RuntimeSummary, HubRefusal> {
        let machine = match self.machine.as_ref() {
            Some(machine) => machine,
            None => return Err(HubRefusal::UnsupportedInThisBuild),
        };
        let composition = req.agent_composition.trim();
        if !composition.is_empty() {
            return Err(HubRefusal::CompositionUnavailable {
                id: composition.to_owned(),
            });
        }
        // One transcript, one writer: checked on the canonical path before
        // anything is built, so a focused open constructs nothing.
        let session_path = req.session_path.trim();
        if !session_path.is_empty()
            && let Some(id) = self.find_session(session_path)
        {
            return self.focus(&id);
        }
        let root = self.open_root(&req)?;
        let kit = machine.kit.kit();
        let spec = self.open_spec(machine, &root, &req.model);
        let (controller, broadcaster) =
            self.construct(machine, kit.clone(), &spec, &req.model, root, session_path)?;
        let id = self.next_id();
        let summary = runtime_summary(&id, controller.as_ref());
        self.runtimes
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .push(RuntimeSlot {
                id,
                controller: controller.clone(),
                broadcaster: Some(broadcaster),
                turn: Some(controller),
                kit: Some(kit),
            });
        Ok(summary)
    }

    /// The spec one open builds from: the configuration as it stands, through
    /// the installed resolver, so a source saved after boot reaches the
    /// session (Go builds every runtime from current config). No resolver, or
    /// a load that resolves nothing, keeps the installed machine's spec.
    fn open_spec(&self, machine: &HubOptions, root: &str, model: &str) -> RuntimeSpec {
        let resolver = self
            .provider_spec
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        resolver
            .and_then(|resolver| resolver.runtime_spec_for(root, model))
            .unwrap_or_else(|| machine.spec.clone())
    }

    /// The published runtime `id` names, answered the way an open that
    /// found it driving the session answers (Go's pane focus).
    fn focus(&self, id: &RuntimeId) -> Result<RuntimeSummary, HubRefusal> {
        let runtimes = self.runtimes.read().unwrap_or_else(|e| e.into_inner());
        let slot = runtimes
            .iter()
            .find(|slot| &slot.id == id)
            .ok_or_else(|| HubRefusal::RuntimeNotFound { id: id.0.clone() })?;
        Ok(runtime_summary(&slot.id, slot.controller.as_ref()))
    }

    /// The extension-hosted provider one reference resolves to (EXT-016).
    /// `Ok(None)` when no source is installed or the reference is the host
    /// catalog's own, so the open keeps the endpoint the configuration named.
    fn hosted_provider(
        &self,
        reference: &str,
    ) -> Result<Option<Arc<dyn reasonix_provider::Provider>>, HubRefusal> {
        let source = self
            .ext_providers
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let Some(source) = source else {
            return Ok(None);
        };
        // The spec's posture is the configured endpoint's; a plugin ref passes no
        // effort, so it runs under what its own sidecar declares.
        source
            .hosted_provider(reference, "")
            .map_err(|err| HubRefusal::ProviderConfig {
                message: err.to_string(),
            })
    }

    /// Builds one runtime's controller from `spec` (Go `openBound`'s
    /// construction half). Open and the placeholder migration share it, so a
    /// migrated runtime is built exactly like an opened one. `kit` is the
    /// runtime's own fan-out: a rebuild passes the one the runtime already
    /// published, so a client subscribed before it keeps its stream.
    fn construct(
        &self,
        machine: &HubOptions,
        kit: RuntimeKit,
        spec: &RuntimeSpec,
        requested_model: &str,
        root: String,
        session_path: &str,
    ) -> Result<(Arc<TurnController>, Arc<dyn BroadcasterHandle>), HubRefusal> {
        let unconfigured = spec.provider_posture == ProviderPosture::Unconfigured;
        let model = match first_non_empty(&[requested_model, spec.model.as_str()]) {
            Some(model) => model.to_owned(),
            None if unconfigured => crate::unconfigured::UNCONFIGURED_PROVIDER.to_owned(),
            None => return Err(HubRefusal::MissingField { field: "model" }),
        };
        let provider: Arc<dyn reasonix_provider::Provider> = if unconfigured {
            Arc::new(crate::unconfigured::UnconfiguredProvider)
        } else if let Some(hosted) = self.hosted_provider(&model)? {
            // A sidecar serves this reference: neither the configured endpoint
            // nor its answers gate describes an extension wire.
            hosted
        } else {
            // A wire that answers the decision job cannot open a conversation
            // (Go `NewProviderWithProxy`'s AnswersMismatchError): the refusal
            // keeps its identity instead of surfacing as a decorator failure.
            if spec.answers != reasonix_contract::provider::Answers::Chat {
                return Err(HubRefusal::AnswersMismatch {
                    model_ref: model,
                    has: spec.answers,
                    want: reasonix_contract::provider::Answers::Chat,
                });
            }
            let endpoint = spec.endpoint.trim();
            if endpoint.is_empty() {
                return Err(HubRefusal::MissingField { field: "endpoint" });
            }
            let mut client_cfg = ClientConfig::new("", endpoint, &model);
            client_cfg.api_key = spec.api_key.clone();
            client_cfg.effort = spec.effort.clone();
            client_cfg.reasoning_protocol = spec.reasoning_protocol.clone();
            client_cfg.supported_efforts = spec.supported_efforts.clone();
            Arc::new(
                build_client(&client_cfg).map_err(|err| HubRefusal::ProviderConfig {
                    message: err.to_string(),
                })?,
            )
        };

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
        let memory_policy = spec.memory_policy;
        let memory = runtime_memory(&self.paths.state_root, &root, spec);
        // The delegation seam registers its two cards while the registry walks
        // step 8, but a child needs the authority the controller holds, so it
        // binds after assembly (Go `NewRunner` inside `NewController`).
        let runs = spec.subagent_runs.clone();
        let delegation = HubDelegation::new(&root, &model, &spec.system_prompt, &spec.effort, runs);
        let peers = peer_cards(spec, session_path, &root);
        let assembled = open_registry(
            memory.clone(),
            &root,
            memory_policy,
            &self.paths.state_root,
            &spec.allow_write_roots,
            spec.changed_files_protected,
            spec.bash_timeout,
            spec.shell_pin.clone(),
            spec.bash_spec.clone(),
            &spec.mcp_bindings,
            &spec.mcp_dispatch,
            &spec.external_tools,
            &spec.extension_runtimes,
            &spec.extension_runtime,
            delegation.clone(),
            &peers.as_ref().map(|hub| hub.tools()).unwrap_or_default(),
            &spec.web,
        );
        let ctrl = TurnController::new(TurnControllerParts {
            config: AgentConfig {
                model_ref: model.clone(),
                system_prompt: spec.system_prompt.clone(),
                pricing: spec.pricing,
                context_window: spec.context_window,
                compact_ratio: spec.compact_ratio,
                ..AgentConfig::default()
            },
            provider: provider.clone(),
            registry: assembled.registry_arc(),
            sink: kit.sink,
            workspace_root: root.clone(),
            session_dir,
            label: model,
            approval: kit.approval,
            policy: spec.policy.clone(),
            memory: Some(memory),
        });
        // The runtime this open built drives its own durable queue (SESS-061):
        // the driver names the controller it was built with, so a claimed
        // follow-up runs as this runtime's next turn.
        ctrl.bind_inbox_driver();
        if unconfigured {
            ctrl.mark_unconfigured_provider();
        }
        // The policy is bound where the runtime is opened: every file call
        // the agent dispatches is admitted against the same roots the
        // registry was assembled under (Go `Options.CheckTargetAccess`).
        ctrl.set_target_access(Arc::new(crate::target_access::AssembledTargetAccess::new(
            assembled.clone(),
        )));
        // A child borrows this runtime's authority: the live registry, so a
        // server registered after the open is one it can hold too, and the same
        // gate, asker and admission its parent's turns run under.
        delegation.bind_runtime(crate::delegation::ChildRuntime::new(
            assembled.registry_arc(),
            provider,
            ctrl.agent().gate(),
            ctrl.agent().asker(),
            ctrl.agent().target_access(),
            ctrl.session_dir_cell(),
        ));
        if let Some(wallet) = spec.wallet.clone() {
            ctrl.set_wallet(wallet);
        }
        if !spec.provider_ref.is_empty() {
            ctrl.set_provider_ref(&spec.provider_ref);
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
        ctrl.bind_job_table(spec.jobs.clone());
        ctrl.bind_subagent_runs(crate::seams::SubagentRunPort::new(delegation));
        // Go keeps the peer directory on the controller (`c.peers`), which is what
        // lets a panel and the message cards read one spool instead of two.
        if let Some(hub) = peers {
            ctrl.bind_peers(hub);
        }
        // Go `build.go:471`: the configured rules are judged against the
        // registry this open assembled, so a rule that matches nothing is
        // named once per runtime rather than silently never matching.
        ctrl.report_dormant_permission_rules(&spec.permission_rules);
        Ok((ctrl, kit.broadcaster))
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

    /// Go `Hub.Close`: retires a runtime — the conversation is persisted, the
    /// in-flight turn is cancelled, and the session is released for another
    /// window to open. This build holds no on-disk session lease; the
    /// one-writer binding is the hub's own, and dropping the slot releases it.
    pub fn close_runtime(&self, id: &str) -> Result<(), HubRefusal> {
        let slot = {
            let mut runtimes = self.runtimes.write().unwrap_or_else(|e| e.into_inner());
            let index = runtimes
                .iter()
                .position(|slot| slot.id.0 == id)
                .ok_or_else(|| HubRefusal::RuntimeNotFound { id: id.to_owned() })?;
            runtimes.remove(index)
        };
        if let Some(turn) = &slot.turn {
            turn.stop_peers();
            turn.cancel();
            if let Err(err) = turn.snapshot() {
                tracing::warn!("hub: snapshot before closing runtime {id}: {err}");
            }
        }
        Ok(())
    }

    /// Go `leaveNoProvider`: rebuilds every runtime still opened on the
    /// unconfigured placeholder onto the source `model_ref` names, keeping
    /// its id, workspace and transcript. A runtime that already has a real
    /// provider is left alone — anywhere else a saved provider is picked up
    /// from disk at the next switch.
    pub fn leave_unconfigured(&self, model_ref: &str) -> LeaveUnconfigured {
        let Some(machine) = self.machine.as_ref() else {
            return LeaveUnconfigured::NothingToMove;
        };
        let target = model_ref.trim();
        // Go reads the current ref before it builds anything: a hub with no
        // placeholder runtime never pays the config load.
        let pending = self
            .runtimes
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .any(|slot| {
                slot.turn
                    .as_ref()
                    .is_some_and(|turn| !turn.provider_configured())
            });
        if !pending || target.is_empty() {
            return LeaveUnconfigured::NothingToMove;
        }
        let resolver = self
            .provider_spec
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let spec = resolver
            .and_then(|resolver| resolver.runtime_spec(target))
            .filter(|spec| spec.provider_posture != ProviderPosture::Unconfigured);
        let Some(spec) = spec else {
            return LeaveUnconfigured::Unresolved {
                model_ref: target.to_owned(),
            };
        };
        let mut migrated = Vec::new();
        let mut runtimes = self.runtimes.write().unwrap_or_else(|e| e.into_inner());
        for slot in runtimes.iter_mut() {
            let Some(turn) = slot.turn.clone() else {
                continue;
            };
            if turn.provider_configured() {
                continue;
            }
            let root = turn.workspace_root();
            let session_path = turn.session_path();
            // The runtime keeps the fan-out it published: a client subscribed
            // before the save must not go silent because the turn group behind
            // it was rebuilt.
            let kit = slot.kit.clone().unwrap_or_else(|| machine.kit.kit());
            let outcome = self
                .construct(machine, kit, &spec, "", root, session_path.trim())
                .map(|(controller, broadcaster)| {
                    slot.controller = controller.clone();
                    slot.broadcaster = Some(broadcaster);
                    slot.turn = Some(controller.clone());
                    runtime_summary(&slot.id, controller.as_ref())
                });
            migrated.push((slot.id.clone(), outcome));
        }
        LeaveUnconfigured::Moved(migrated)
    }

    /// Go `switchWorkspaceLocked`/`switchWorkspaceCommit`'s publish half
    /// (workspace.go:165-231) for one published runtime: rebuild its turn
    /// group onto `dir` and repoint the slot, keeping the runtime id and the
    /// fan-out it published so a client subscribed before the move keeps its
    /// stream. The outgoing conversation is not carried — the transcript, the
    /// memory index and the skill set belong to the project that produced them
    /// — so it is persisted to its own directory first.
    pub fn switch_runtime_root(&self, id: &str, dir: &str) -> Result<RuntimeSummary, HubRefusal> {
        let machine = self
            .machine
            .as_ref()
            .ok_or(HubRefusal::UnsupportedInThisBuild)?;
        let root = dir.trim().to_owned();
        let (turn, kit) = {
            let runtimes = self.runtimes.read().unwrap_or_else(|e| e.into_inner());
            let slot = runtimes
                .iter()
                .find(|slot| slot.id.0 == id)
                .ok_or_else(|| HubRefusal::RuntimeNotFound { id: id.to_owned() })?;
            // A host-adopted runtime carries its own write side; this build can
            // only rebuild the group it assembled, and it never claims to have
            // moved one it did not build.
            let turn = slot
                .turn
                .clone()
                .ok_or(HubRefusal::UnsupportedInThisBuild)?;
            if turn.workspace_root() == root {
                return Ok(runtime_summary(&slot.id, turn.as_ref()));
            }
            (turn, slot.kit.clone().unwrap_or_else(|| machine.kit.kit()))
        };
        if let Err(err) = turn.snapshot() {
            tracing::warn!("hub: snapshot before workspace switch: {err}");
        }
        // Go `workspaceOptions`: the replacement opens on the model the outgoing
        // session runs, resolved against the folder it is moving to.
        let model = turn.model_ref();
        let spec = self.open_spec(machine, &root, &model);
        let preset = turn.agent_preset();
        let (controller, broadcaster) =
            self.construct(machine, kit.clone(), &spec, &model, root.clone(), "")?;
        if !preset.trim().is_empty() {
            controller.set_agent_preset(&preset);
        }
        let mut runtimes = self.runtimes.write().unwrap_or_else(|e| e.into_inner());
        let slot = runtimes
            .iter_mut()
            .find(|slot| slot.id.0 == id)
            .ok_or_else(|| HubRefusal::RuntimeNotFound { id: id.to_owned() })?;
        slot.controller = controller.clone();
        slot.broadcaster = Some(broadcaster);
        slot.turn = Some(controller.clone());
        slot.kit = Some(kit);
        Ok(runtime_summary(&slot.id, controller.as_ref()))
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
/// Go `startPeers`: the runtime takes its address on the machine's spool and the
/// two message cards bind to that directory. A spool that will not open costs the
/// cards, never the open — Go logs the same warning and leaves the session
/// unreachable. A standby session publishes nothing and keeps its refusals.
/// The hub is returned, not consumed: the panel and the cards read one directory.
fn peer_cards(
    spec: &RuntimeSpec,
    session_path: &str,
    root: &str,
) -> Option<Arc<crate::peers::PeerHub>> {
    let host = spec.peers.as_ref()?;
    // Go `peerTools`' `set`: a switch the user left off withdraws the cards rather
    // than leaving ones that only refuse, so no other session pays for them.
    if host.standby() {
        return None;
    }
    host.open_hub(
        session_path,
        &reasonix_state::sessionstore::branch::branch_id(session_path),
        &crate::peers::views::base_name(root),
    )
    .ok()
}

/// One runtime's memory store: the projection budgets come from the spec and
/// the ask-before-remember posture is set at construction, so a `remember`
/// card reads the same policy the store was loaded under.
fn runtime_memory(
    state_root: &std::path::Path,
    root: &str,
    spec: &RuntimeSpec,
) -> Arc<crate::memory::FilesystemMemoryStore> {
    let options = spec.memory_options;
    let policy = spec.memory_policy;
    let memory = Arc::new(crate::memory::FilesystemMemoryStore::loaded_with_policy(
        Options {
            cwd: root.to_owned().into(),
            user_dir: state_root.to_path_buf(),
            pinned_budget_chars: options.pinned_budget_chars,
            recall_limit: options.recall_limit,
            recall_max_chars: options.recall_max_chars,
            proactive: match policy.proactive {
                reasonix_tools::wiring::MemoryProactiveMode::Off => "off",
                reasonix_tools::wiring::MemoryProactiveMode::Auto => "auto",
                reasonix_tools::wiring::MemoryProactiveMode::Ask => "ask",
            }
            .to_owned(),
        },
        crate::memory_prompt::MemoryProjectionPolicy {
            instructions_unverified: options.instructions_unverified,
            retrieval: policy.retrieval == reasonix_tools::wiring::MemoryMode::On,
        },
    ));
    memory.set_ask_before_remember(
        policy.proactive == reasonix_tools::wiring::MemoryProactiveMode::Ask,
    );
    memory
}

#[allow(clippy::too_many_arguments)]
fn open_registry(
    memory: Arc<crate::memory::FilesystemMemoryStore>,
    root: &str,
    memory_policy: reasonix_tools::wiring::MemoryToolPolicy,
    state_root: &std::path::Path,
    allow_write_roots: &[String],
    protect_views: bool,
    bash_timeout: Duration,
    shell_pin: Option<reasonix_tools::wiring::ShellPin>,
    bash_spec: reasonix_safety::sandbox::Spec,
    mcp_bindings: &[reasonix_tools::wiring::McpServerBinding],
    mcp_dispatch: &crate::seams::McpDispatchPort,
    external_tools: &[ExternalToolDescriptor],
    extension_runtimes: &[crate::seams::ExtensionRuntimeDecl],
    extension_runtime: &crate::seams::ExtensionRuntimePort,
    delegation: Arc<crate::delegation::HubDelegation>,
    peer_tools: &[Arc<dyn Tool>],
    web: &reasonix_agent::web::WebPorts,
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
        shell_pin,
        bash_spec,
        delegation_runner: Some(delegation.clone()),
        subagent_store: Some(delegation),
        web_host: web.host.clone(),
        web_search: web.search.clone(),
        web_fetch: web.fetch.clone(),
        ..WireEnv::default()
    };
    // The authority binds before the walk, so every MCP adapter this registry
    // holds or later registers dispatches instead of refusing unbound (Go
    // `bindMCPRuntime`). Unbound, the cards keep their own refusal identity.
    let env = match super::mcp_execution_authority(mcp_dispatch.clone()) {
        Some(bind) => env.with_mcp_execution_authority(bind),
        None => env,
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
    // Each installed extension runtime mints `ext__` cards over the same bridge
    // its declarations came from, so the card's contract-digest recheck reads the
    // live sidecar rather than a registration-time copy (Go bound the card to the
    // manager that starts the runtime).
    let extension_host = super::extension_runtime_host(extension_runtime.clone());
    super::mount_extension_runtimes(registry, extension_runtimes, extension_host.as_ref());
    // The peer cards join the block only when the user's switch says so, which is
    // why they are added here rather than by the assembly walk: the walk cannot
    // know this session's address (Go `peerTools`' `set`).
    for card in peer_tools {
        registry.add(card.clone());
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
