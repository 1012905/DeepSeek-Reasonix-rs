//! Desktop-host boot (docs/contracts/host.md §1.7): the composition the
//! reasonix-studio-host binary drives. Configuration reaches this crate
//! through the serve frontend (ADR-0001 key choice 3); the binary keeps
//! argv, the handshake line, acts, phases, and the lease.

use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use reasonix_agent::approval::Policy;
use reasonix_serve as serve;
// The hub's grant type, named here so a host binary asks without reaching past
// the composition root (ADR-0001 key choice 3).
pub use reasonix_serve::host_grants::HostGrants;
use reasonix_session::hub::{Hub, HubPaths};
use serve::boot::reasonix_config::{RootEnv, session_allow_write_roots};
use sha2::{Digest, Sha256};

/// The launch pieces the binary needs to announce and serve. One per launch.
pub struct HostBoot {
    pub listener: tokio::net::TcpListener,
    /// `http://127.0.0.1:<port>` — what the handshake and the gate agree on.
    pub origin: String,
    /// The credential the binary announced and the gate checks.
    pub token: String,
    pub router: axum::Router,
    pub page: Option<PathBuf>,
    /// The live kernel language handle (host.md §6.2): the tag this launch
    /// resolved, and the cell `POST /appearance` switches in place so a running
    /// host observes the new tag without a restart.
    pub language: Arc<serve::appearance::KernelLanguage>,
    /// The setup-surface verdict for the listener this boot bound (host.md §4.3).
    pub provider_setup: ProviderSetup,
    /// The schedule ticker's gate for this launch (host.md §6.5), shared with
    /// the loop spawned at boot.
    pub schedule: Arc<crate::host_schedule::ScheduleGate>,
    /// The flag that ends the spawned tick loop; the binary sets it at exit.
    pub schedule_stop: Arc<AtomicBool>,
    /// What this launch may report (host.md §6.3).
    pub consent: crate::host_telemetry::StudioConsent,
    /// The desktop updater backing the `/studio/versions` and `/update/*`
    /// routes; `None` — the typed nil — for a launch that stated no install,
    /// which mounts none of them.
    pub updater: Option<Arc<serve::updater::Updater>>,
    /// Loopback ACP service for editor attach, when enabled in config.
    pub acp: Option<crate::host_acp::AcpServiceHandle>,
    /// The launch's MCP surface (MCP-028/035): the stable per-server proxies,
    /// the catalog gate, and the panes each catalog change is republished to.
    pub mcp: Arc<crate::mcp_host::McpHostAssembly>,
    /// The launch's SSH dial authority (HOST-097): the host book this boot read,
    /// the machine's own ssh_config, and the transport that dials them. Built
    /// here so a frontend inherits it (ADR-0001 key choice 8).
    pub remote: Arc<crate::remote_dial::RemoteDial>,
    /// The window's phone door (Go studio-host's `share`): one registry behind
    /// both the share listener's gate and the mounted `/share` family. `None`
    /// is the serve-CLI shape, which registers no share routes at all.
    pub share: Option<Arc<serve::device_share::DeviceShare>>,
    /// The `/extensions/reload` seam (Go `serve.reloadExtensions`): the answer
    /// the route calls, `None` only for a launch that owns no open machine. The
    /// route's note that restarts are needed is the `None` arm.
    pub extensions_reload: Option<Arc<dyn serve::plugin_store::ExtensionsReload>>,
    /// The legacy migration runner this launch binds (PATHS-017): the seam the
    /// hub installs on every controller it opens, and the read that answers
    /// whether a rescue ran rather than reporting a silent zero.
    pub legacy_rescue: Arc<crate::legacy_rescue::LegacyRescue>,
}

pub struct HostBootOptions {
    /// Explicit `-page` directory; `None` runs the FindPage fallback chain.
    pub page: Option<PathBuf>,
    /// The credential minted for this launch (host.md §2.1). The gate refuses
    /// everything when this is empty; `prepare` mints one instead.
    pub token: String,
    /// Token-authenticated serve: the CLI's `--auth token`. `false` keeps the
    /// desktop gate's auth-none mode, where the credential gates mutations.
    pub token_mode: bool,
    /// A named bind for the CLI serve. `None` is the desktop control plane's
    /// `127.0.0.1:0`; `Some` also keeps the desktop loopback gate off.
    pub listen_addr: Option<String>,
    /// The shell's executable (host.md §1.2 `-studio-app`); empty for an
    /// unpackaged launch. The binary registers it as the modhost embedder
    /// (`register_embedder`) before it calls this boot.
    pub app_exe: PathBuf,
    /// Startup phase transitions, in the frozen 12-phase order.
    pub on_phase: Arc<dyn Fn(&str) + Send + Sync>,
    /// Boot log lines (the binary formats them with the program prefix).
    pub on_log: Arc<dyn Fn(&str) + Send + Sync>,
    pub cwd: PathBuf,
    /// A lease the shell holds open (host.md §1.5): only a supervised kernel
    /// starts scheduled runs (host.md §6.5).
    pub supervised: bool,
    /// The kernel build version (host.md §6.3): a development build grants the
    /// market-install report to nobody.
    pub version: String,
    /// The install this launch may update (host.md §6.6). `None` is the typed
    /// nil: no launch that cannot name its build, application, and process gets
    /// one, so the hub cannot register install routes for it.
    pub install: Option<HostInstall>,
    /// The crash folder the shell stated at launch, which the logs route lists.
    /// `None` for a launch with no window around it, which the route then
    /// refuses by name.
    pub studio_crash_dir: Option<PathBuf>,
    /// What this launch opens for its own window (Go `grantHostCapabilities`).
    /// `HostGrants::NONE` is the serve-CLI shape: a networked host edits
    /// nothing, and a paired device holds none of it whichever way this reads.
    pub grants: HostGrants,
}

/// Go `grantHostCapabilities` (cmd/reasonix-studio-host/main.go:617-626): the
/// one non-test grant site. The window's only client is the person in front of
/// it, so provider keys and the account token are local decisions; a
/// development build grants the market-install report to nobody.
pub fn window_grants(version: &str) -> HostGrants {
    let grants = HostGrants::NONE
        .allow_workspace_switch()
        .allow_account_auth()
        .allow_provider_edit()
        .allow_local_desktop();
    if crate::host_telemetry::release_version(version) {
        grants.allow_market_install_report()
    } else {
        grants
    }
}

/// The install a launch may update (host.md §6.6): the build the shell stated
/// and the directory the stated application runs from. A value is evidence all
/// three were stated; it is never derived from this process's own executable.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostInstall {
    version: String,
    application_dir: PathBuf,
}

impl HostInstall {
    /// Go `shellIdentity.stated()` gating `studioInstall`/`studioUpdateHost`:
    /// version, application, and a live pid, or nil.
    pub fn stated(version: &str, application: &Path, pid: i64) -> Option<Self> {
        let version = version.trim();
        if version.is_empty() || application.as_os_str().is_empty() || pid <= 0 {
            return None;
        }
        let application_dir = application
            .parent()
            .filter(|dir| !dir.as_os_str().is_empty())?;
        Some(Self {
            version: version.to_owned(),
            application_dir: application_dir.to_path_buf(),
        })
    }

    /// The build this install belongs to, as the shell stated it.
    pub fn version(&self) -> &str {
        &self.version
    }

    pub fn application_dir(&self) -> &Path {
        &self.application_dir
    }

    /// Go `update.At(shell.exe, update.StudioLine())`: the install tree sits
    /// beside the stated application, never beside the process applying it.
    pub fn root(&self) -> PathBuf {
        self.application_dir.join("updates")
    }
}

#[derive(Debug, thiserror::Error)]
pub enum BootError {
    #[error("{0}")]
    Page(String),
    #[error("config: {0}")]
    Config(String),
    #[error("{0}")]
    Bind(String),
    #[error("{0}")]
    Auth(String),
    #[error("{0}")]
    Serve(String),
}

/// Go `modhost.SetEmbedder`: names the application binary this host runs inside
/// and the environment the host read at start (host.md §1.2). The binary calls
/// this before its boot; an empty path clears the registration, and an empty
/// environment means the child inherits the parent's.
pub fn register_embedder(app_exe: &Path, environ: Vec<String>) {
    reasonix_ext::embedder::set_embedder(&app_exe.to_string_lossy(), environ);
}

/// The embedder this process registered: empty for a launch that named none.
pub fn registered_embedder() -> String {
    reasonix_ext::embedder::embedder_path()
}

/// The environment registered beside the embedder; empty when inherited.
pub fn registered_environ() -> Vec<String> {
    reasonix_ext::embedder::host_environ()
}

fn runtime_policy(config: &serve::boot::Config) -> Policy {
    let permissions = &config.permissions;
    let allow = permissions
        .allow
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>();
    let ask = permissions
        .ask
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>();
    let deny = permissions
        .deny
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>();
    // No OS sandbox backend is wired into this host yet, so media decoding
    // remains unbounded until that execution seam lands.
    Policy::new(permissions.mode(), &allow, &ask, &deny)
        .with_unsandboxed_media_ask(false)
        .with_allow_dynamic_bash_fallback(permissions.allow_dynamic_bash)
        .with_ask_on_origin(permissions.ask_on_external_origin)
}

fn memory_runtime_options(
    config: &serve::boot::Config,
) -> reasonix_session::hub::MemoryRuntimeOptions {
    reasonix_session::hub::MemoryRuntimeOptions {
        pinned_budget_chars: config.memory.pinned_budget_chars,
        recall_limit: config.memory.recall_limit,
        recall_max_chars: config.memory.recall_max_chars,
        instructions_unverified: true,
    }
}

/// The construction spec one runtime opens from, resolved through the same
/// step the CLI boot runs (`boot::apply_selected_model`). A config that lists
/// no source opens on the unconfigured placeholder (Go
/// `config.UnconfiguredRef`): the pane opens and the first turn is refused
/// with `provider.none_configured`.
pub fn runtime_spec(
    config: &serve::boot::Config,
    workspace_root: &str,
) -> reasonix_session::hub::RuntimeSpec {
    runtime_spec_for(config, workspace_root, "")
}

/// [`runtime_spec`] against one named reference instead of the profile's own
/// default — the reference a save just wrote (Go `firstModelRef`), so a
/// placeholder runtime lands on the source the person added.
pub fn runtime_spec_for(
    config: &serve::boot::Config,
    workspace_root: &str,
    model_ref: &str,
) -> reasonix_session::hub::RuntimeSpec {
    runtime_spec_for_roots(config, workspace_root, model_ref, &RootEnv::process())
}

/// [`runtime_spec_for`] against a declared root environment, for a host that
/// resolves its roots itself — the process/declared split the other config
/// seams here carry.
pub fn runtime_spec_for_roots(
    config: &serve::boot::Config,
    workspace_root: &str,
    model_ref: &str,
    roots: &RootEnv,
) -> reasonix_session::hub::RuntimeSpec {
    let mut spec = reasonix_session::hub::RuntimeSpec {
        workspace_root: workspace_root.to_owned(),
        policy: runtime_policy(config),
        permission_rules: crate::permissions::saved_rules(config),
        memory_options: memory_runtime_options(config),
        memory_policy: reasonix_session::hub::MemoryToolPolicy {
            proactive: match config.memory_proactive() {
                "off" => reasonix_session::hub::MemoryProactiveMode::Off,
                "auto" => reasonix_session::hub::MemoryProactiveMode::Auto,
                _ => reasonix_session::hub::MemoryProactiveMode::Ask,
            },
            ..reasonix_session::hub::MemoryToolPolicy::default()
        },
        changed_files_protected: config.tools.changed_files_protected(),
        bash_timeout: config.tools.bash_timeout_duration(),
        allow_write_roots: session_allow_write_roots(config, roots, workspace_root),
        ..reasonix_session::hub::RuntimeSpec::default()
    };
    let reference = if spec.model.trim().is_empty() {
        config.default_model.clone()
    } else {
        spec.model.clone()
    };
    let reference = if model_ref.trim().is_empty() {
        reference
    } else {
        model_ref.trim().to_owned()
    };
    let resolved = crate::boot::apply_selected_model(&mut spec, config, &reference);
    let no_source = !resolved
        && (config.providers.is_empty()
            || config.providers.iter().all(|entry| {
                entry.kind == serve::boot::reasonix_config::resolve::UNCONFIGURED_KIND
            }));
    if no_source {
        spec.provider_posture = reasonix_session::hub::ProviderPosture::Unconfigured;
        spec.model = serve::boot::reasonix_config::resolve::UNCONFIGURED_MODEL.to_owned();
        spec.provider_ref = serve::boot::reasonix_config::resolve::unconfigured_ref();
    }
    publish_web_ports(&mut spec, config);
    publish_shell_pin(&mut spec, config);
    spec
}

/// Go `boot` resolves `ShellDiscovery` from the stored `[tools.shell]`
/// before it constructs the shell tool (`build.go:284-304`): an undeclared
/// pin leaves the tool's lazy host detection; a declared one carries this
/// machine's interpreters and the sandbox's confine question.
fn publish_shell_pin(spec: &mut reasonix_session::hub::RuntimeSpec, config: &serve::boot::Config) {
    let shell = &config.tools.shell;
    let prefer = shell.prefer.trim().to_ascii_lowercase();
    let path = shell.path.trim().to_owned();
    if (prefer.is_empty() || prefer == "auto") && path.is_empty() && shell.args.is_empty() {
        return;
    }
    let candidates = reasonix_platform::terminal::shells()
        .into_iter()
        .filter(|choice| matches!(choice.kind.as_str(), "bash" | "pwsh" | "powershell"))
        .map(|choice| reasonix_session::hub::ShellCandidate {
            kind: choice.kind,
            path: choice.path,
            args: choice.args.unwrap_or_default(),
        })
        .collect();
    spec.shell_pin = Some(reasonix_session::hub::ShellPin {
        prefer,
        path,
        args: shell.args.clone(),
        candidates,
        confine: shell_confine(config),
    });
}

/// Go `BashConfine` (`shell_confine_windows.go:20`): the filter exists only
/// on the enforce arm. This build wires no OS sandbox backend, so the
/// enforce closure admits every path — Go's all-true arm when no token can
/// be minted — and this is the slot a real one replaces.
fn shell_confine(config: &serve::boot::Config) -> Option<reasonix_session::hub::ShellConfine> {
    (config.sandbox.bash_mode() == "enforce")
        .then(|| Arc::new(|_path: &str| true) as reasonix_session::hub::ShellConfine)
}

/// Publishes the web ports onto a construction spec: the fetch host and the
/// two chain ports built from the launch's resolved facts (Go `boot.Build`
/// wiring `ResolveWebSearch`/`ResolveFetchChain` into the tool environment).
/// An offline launch or an unset backend publishes nothing, which keeps every
/// seam refusal answering verbatim.
fn publish_web_ports(spec: &mut reasonix_session::hub::RuntimeSpec, config: &serve::boot::Config) {
    spec.web = reasonix_agent::web::build(reasonix_agent::web::WebInputs {
        offline: config.environment.offline,
        search_backends: config.tools.web_search_backends.clone(),
        searxng_url: (!config.tools.searxng_url.trim().is_empty())
            .then(|| config.tools.searxng_url.clone()),
        deepseek: resolve_deepseek_api(config),
        paid_search_allowed: config.tools.web_search_paid_allowed.clone(),
        fetch_backends: config.tools.web_fetch_backends.clone(),
        paid_fetch_allowed: config.tools.web_fetch_paid_allowed.clone(),
        workspace_root: spec.workspace_root.clone(),
    });
}

/// Go `config.ResolveDeepSeekAPI`: only the official API origin with a
/// configured key may be billed — https, the hostname exactly
/// `api.deepseek.com`, no port and no userinfo ride that authority match.
fn resolve_deepseek_api(config: &serve::boot::Config) -> Option<reasonix_agent::web::DeepSeekApi> {
    config.providers.iter().find_map(|entry| {
        let key = entry.resolved_api_key.clone();
        if key.trim().is_empty() {
            return None;
        }
        let rest = entry.base_url.trim().strip_prefix("https://")?;
        let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
        if !rest[..authority_end].eq_ignore_ascii_case("api.deepseek.com") {
            return None;
        }
        Some(reasonix_agent::web::DeepSeekApi {
            base_url: "https://api.deepseek.com".to_owned(),
            api_key: key,
        })
    })
}

/// Publishes the dialled MCP servers onto a construction spec: the catalogs a
/// runtime registers and the authority its cards dispatch through. This reads the
/// dial's snapshot instead of dialling — a handshake blocks its thread, and an
/// open runs on the async path, so the dial belongs to boot and to the reconnect
/// route. A server that failed to dial publishes nothing, which is the same
/// answer the model gets before the first dial: no tool, and the reason on the
/// status surface.
fn publish_dialled_servers(
    spec: &mut reasonix_session::hub::RuntimeSpec,
    dial: Option<&crate::mcp_dial::McpDial>,
) {
    let Some(dial) = dial else { return };
    spec.mcp_bindings = dial.bindings();
    spec.mcp_dispatch = dial.port();
}

/// Publishes the installed extension runtimes onto a construction spec: the
/// declarations an `ext__` card mints from and the authority it dispatches
/// through. Nothing starts here — a runtime's sidecar comes up on the first call
/// that needs it — so an installed package costs no process until the model
/// reaches for it, and a host with none publishes nothing.
fn publish_extension_runtimes(
    spec: &mut reasonix_session::hub::RuntimeSpec,
    extensions: Option<&crate::ext_runtime::ExtensionRuntimeBridge>,
) {
    let Some(extensions) = extensions else { return };
    spec.extension_runtimes = extensions.declarations();
    spec.extension_runtime = extensions.port();
}

/// Re-resolves the spec a runtime is built from: the one an open reads as the
/// configuration stands, and the one a placeholder runtime migrates onto once
/// a provider source has been saved (Go `leaveNoProvider`). The load reads the
/// config the save just wrote; a load that fails resolves nothing.
pub struct HostProviderSpec {
    cwd: PathBuf,
    workspace_root: String,
    dial: Option<Arc<crate::mcp_dial::McpDial>>,
    extensions: Option<Arc<crate::ext_runtime::ExtensionRuntimeBridge>>,
    jobs: reasonix_session::seams::JobTablePort,
    subagent_runs: Arc<reasonix_session::delegation::SubagentRunTable>,
}

impl HostProviderSpec {
    pub fn new(
        cwd: PathBuf,
        workspace_root: String,
        dial: Option<Arc<crate::mcp_dial::McpDial>>,
        extensions: Option<Arc<crate::ext_runtime::ExtensionRuntimeBridge>>,
        jobs: reasonix_session::seams::JobTablePort,
        subagent_runs: Arc<reasonix_session::delegation::SubagentRunTable>,
    ) -> Self {
        Self {
            cwd,
            workspace_root,
            dial,
            extensions,
            jobs,
            subagent_runs,
        }
    }

    fn resolve(&self, root: &str, model_ref: &str) -> Option<reasonix_session::hub::RuntimeSpec> {
        let root = if root.trim().is_empty() {
            self.workspace_root.as_str()
        } else {
            root
        };
        let cwd = if root.trim().is_empty() {
            self.cwd.clone()
        } else {
            PathBuf::from(root)
        };
        let config =
            serve::boot::load_config_with_flags(&cwd, &serve::boot::FlagOverrides::default())
                .ok()?;
        let mut spec = runtime_spec_for(&config, root, model_ref);
        publish_dialled_servers(&mut spec, self.dial.as_deref());
        publish_extension_runtimes(&mut spec, self.extensions.as_deref());
        // The peer spool is re-read with the rest of the user file, so a switch
        // saved between turns reaches the next runtime the same way Go's
        // `syncPeerSwitches` reaches the live one.
        crate::peers::publish_peers(&mut spec, &config, &RootEnv::process(), None);
        // The replacement adopts the launch's table, never a fresh one: a job
        // this runtime started has to answer after the switch.
        crate::jobs::publish_jobs(&mut spec, &self.jobs);
        crate::subagents::publish_subagent_runs(&mut spec, &self.subagent_runs);
        Some(spec)
    }
}

impl reasonix_session::seams::ProviderSpecResolver for HostProviderSpec {
    fn runtime_spec(&self, model_ref: &str) -> Option<reasonix_session::hub::RuntimeSpec> {
        self.resolve("", model_ref)
    }

    fn runtime_spec_for(
        &self,
        root: &str,
        model_ref: &str,
    ) -> Option<reasonix_session::hub::RuntimeSpec> {
        self.resolve(root, model_ref)
    }
}

/// Phases whose machines land with later slices still emit their line: the
/// startup log is the observable boot sequence, and a missing line would
/// desync a reader watching for the frozen order.
/// Takes the launch-span state once and publishes it onto the first runtime spec:
/// the job table (Go `boot.Options.Jobs`, adopted by every later build) and the live
/// sub-agent runs. Both handles go to the provider resolver so a re-resolve hands on
/// the same tables rather than a second pair.
fn publish_launch_state(
    spec: &mut reasonix_session::hub::RuntimeSpec,
) -> (
    reasonix_session::seams::JobTablePort,
    Arc<reasonix_session::delegation::SubagentRunTable>,
) {
    let jobs = reasonix_session::seams::JobTablePort::host_table();
    crate::jobs::publish_jobs(spec, &jobs);
    let subagent_runs = crate::subagents::take_launch_table(spec);
    (jobs, subagent_runs)
}

pub async fn prepare(opts: HostBootOptions) -> Result<HostBoot, BootError> {
    let on_phase = &opts.on_phase;
    let on_log = &opts.on_log;

    let page = match serve::find_page(opts.page.as_deref()) {
        Err(e) => return Err(BootError::Page(e.to_string())),
        Ok(page) => page,
    };
    if page.is_none() {
        on_log("no built page found; serving the kernel only");
    }
    on_phase("page");

    // The modhost embedder (HOST-002) is registered by the binary before this
    // boot runs: Go's `modhost.SetEmbedder` sits in `main`, not in a builder.

    let LaunchConfig {
        config,
        language,
        consent,
    } = load_launch_config(&opts, on_log.as_ref(), on_phase.as_ref())?;

    let hub_paths = HubPaths::from_process_roots().unwrap_or_else(|| HubPaths {
        state_root: PathBuf::new(),
    });
    // The launch project wins, then the remembered order (host.md §6.1).
    let remembered: Vec<PathBuf> =
        reasonix_session::workspacelist::launch_workspaces(&hub_paths.workspaces_path())
            .into_iter()
            .map(PathBuf::from)
            .collect();
    // The auto workspace is created here (created last, only when nothing
    // else won); the root feeds the pane runtime.
    let root = pick_launch_workspace(
        &opts.cwd,
        &opts.app_exe,
        &remembered,
        &serve::boot::auto_workspace_dir(&config),
    );
    on_phase("workspace");

    // Captured before `hub_paths` moves into the hub; the sweep reads the
    // same session directory the open machine resolves against.
    let session_dir =
        reasonix_session::paths::session_dir_for(&hub_paths.state_root, &root.to_string_lossy());

    // The desktop always publishes an answerable approval surface. An unnamed
    // posture resolves to Ask; a named one keeps its configured mode.
    let approval = serve::boot::runtime_approval(&config);
    on_phase("runtime");

    // The open machine carries the posture because it is the only code that
    // holds it at publish time (Go: `EnableInteractiveApproval` runs from
    // publish, not from the frontend that asked). The provider fields come
    // from the same resolution the CLI boot runs.
    let mut spec = runtime_spec(&config, &root.to_string_lossy());
    // The ext host UI hub owns the live surface history; the controller reads
    // it through the surface seam (Go `SetExtensionUI`). The adapter keeps the
    // session crate below the ext lane.
    let ext_hub = Arc::new(reasonix_ext::uihub::Hub::new(
        reasonix_ext::uihub::Options::default(),
    ));
    let ext_surfaces = Arc::new(crate::ext_surface::ExtHubSurfaceProvider::new(ext_hub));
    let kit = Arc::new(crate::emit::PaneKit::with_approval(false, Some(approval)));
    // The MCP stage lands before a runtime can open, so a catalog change that
    // arrives later already has panes to be republished to.
    let McpSurface {
        host: mcp,
        dial,
        runtime: mcp_runtime,
    } = open_mcp_surface(&kit, &config, &root, on_log.as_ref()).await;
    publish_dialled_servers(&mut spec, Some(&dial));
    // The installed runtimes are read from the same home the config overlay
    // loaded, and the bridge starts each sidecar on its first tool call.
    let extensions =
        crate::ext_runtime::ExtensionRuntimeBridge::for_launch(&root.to_string_lossy())
            .map(Arc::new);
    publish_extension_runtimes(&mut spec, extensions.as_deref());
    let peers = crate::peers::publish_peers_at_launch(&mut spec, &config, on_log.as_ref());
    // One span for the state that outlives the runtime which started it: a job or a
    // child is still running after a switch or a rebind.
    let (jobs, subagent_runs) = publish_launch_state(&mut spec);
    let legacy_rescue = Arc::new(crate::legacy_rescue::LegacyRescue::for_launch());
    let hub = Arc::new(Hub::with_options(
        hub_paths,
        reasonix_session::hub::HubOptions {
            spec,
            kit: kit.clone(),
            extension_surfaces: Some(ext_surfaces),
            legacy_migration: Some(legacy_rescue.clone()),
            legacy_listings: None,
        },
    ));
    hub.set_provider_spec_resolver(Arc::new(HostProviderSpec::new(
        opts.cwd.clone(),
        root.to_string_lossy().into_owned(),
        Some(dial),
        extensions.clone(),
        jobs,
        subagent_runs,
    )));
    on_phase("hub");

    let acp = start_acp_service(&config, &hub, &opts.version, on_log.as_ref());

    // Runtime adoption lands with the open machine.
    on_phase("adopt");

    // The background recovery sweep lands with the state machine.
    // The ticker gate is built here because its two live sources — the tray
    // setting and the open panes — are only both answerable once the hub is (host.md §6.5).
    let (schedule, schedule_stop) = crate::schedule_tick::spawn_host_schedule_loop(
        hub.clone(),
        opts.supervised,
        opts.on_log.clone(),
    );
    on_phase("background");

    // The first build answers before it has examined every transcript: the
    // pending-cleanup sweep runs off the boot path (host.md §6.8).
    bind_history_projection(&hub, &session_dir, on_log.as_ref());
    serve::session_sweep::spawn_background_cleanup(session_dir);

    let bind = bind_launch_listener(&opts)?;

    let updater = host_updater_stage(opts.install.as_ref(), &config, on_log.as_ref());
    let (share, market) = build_host_faces(&opts, &config, &page);
    let (router, extensions_reload) = build_launch_router(
        &opts,
        &bind,
        hub,
        &page,
        &language,
        mcp_runtime,
        &updater,
        share.clone(),
        extensions,
        peers,
        market,
    );
    on_phase("bind");

    // Go restores the door's state after the attach: a reopened listener then
    // serves the finished tower, not a half-built one.
    if let Some(share) = share.as_ref() {
        restore_host_share(share, &config, on_log.as_ref()).await;
    }

    // The credential-writing setup surface opens on this listener only, and the
    // address it was bound to is what settles the verdict (host.md §4.3).
    let provider_setup = provider_setup_for_listener(&listener_addr(&bind.listener));
    on_phase("provider-setup");

    // The SSH authority is built from the config this boot loaded, so a saved
    // host needs the next launch to become dialable (Go's `remotehost.New`
    // takes the same snapshot lifetime).
    let remote = Arc::new(crate::remote_dial::RemoteDial::from_launch(&config));

    Ok(HostBoot {
        listener: bind.listener,
        origin: bind.origin,
        token: bind.token,
        router,
        page,
        language,
        provider_setup,
        schedule,
        schedule_stop,
        consent,
        updater,
        acp,
        mcp,
        remote,
        share,
        extensions_reload,
        legacy_rescue,
    })
}

/// Binds the projection this launch's history search reads (Go
/// `processHistoryCatalog`, registered by `NewIndexedSearcher`): the hub never
/// opens one of its own, and the scan runs off the boot path, so a rail search
/// that arrives first reports itself partial instead of waiting on the walk.
fn bind_history_projection(hub: &Hub, session_dir: &Path, on_log: &(dyn Fn(&str) + Send + Sync)) {
    if serve::history_catalog::install(hub, &RootEnv::process(), session_dir).is_none() {
        on_log("warning: history projection unavailable; history search cannot answer");
    }
}

/// What the loaded config decides for the launch, in the order the boot reads it.
struct LaunchConfig {
    config: serve::boot::Config,
    language: Arc<serve::appearance::KernelLanguage>,
    consent: crate::host_telemetry::StudioConsent,
}

/// The config this launch reads: the one-time upgrades, the load they feed, and
/// the two surfaces the loaded answer decides. A failed upgrade or an
/// unreadable package is a warning and the tolerant load continues; only a
/// failed load stops the boot.
fn load_launch_config(
    opts: &HostBootOptions,
    on_log: &(dyn Fn(&str) + Send + Sync),
    on_phase: &(dyn Fn(&str) + Send + Sync),
) -> Result<LaunchConfig, BootError> {
    // The one-time config upgrades run before the load: the 3..6 version
    // ladder, the shipped desktop posture release, and the provider-key ledger.
    // A failure is logged and the tolerant load continues, exactly like the
    // CLI's startup migration lane.
    match serve::boot::upgrade_user_config() {
        Ok(_changed) => {}
        Err(error) => on_log(&format!("warning: config upgrade failed: {error}")),
    }
    // The workspace MCP backfill (`migrateMCPConfigForCLIWorkspace`,
    // cli.go:200-206): the launch cwd's project servers are lifted into the
    // user config once, before this profile's load reads it. A completed
    // marker makes every later launch a no-op; a failure stays on the log.
    match crate::workspace_mcp::backfill_workspace_mcp_for_cwd(&opts.cwd) {
        Ok(_) => {}
        Err(error) => on_log(&format!("warning: MCP config migration failed: {error}")),
    }
    on_phase("config-upgrade");
    // The flag-aware load entry: the studio host carries no argv flags of its
    // own, so this layer is empty, but the production boot uses the same path
    // a flag-carrying frontend fills.
    let mut config =
        serve::boot::load_config_with_flags(&opts.cwd, &serve::boot::FlagOverrides::default())
            .map_err(|e| BootError::Config(e.to_string()))?;
    // The installed extension packages (load.go step 20): the installer's
    // state beneath the home is mapped onto the config here, before any
    // catalogue, pane or runtime reads it. A package that will not read is a
    // warning on the log, never a boot stopper.
    let overlay = serve::boot::overlay_installed_packages_for_root(
        &mut config,
        &serve::boot::reasonix_config::RootEnv::process(),
        &opts.cwd.to_string_lossy(),
    );
    for warning in &overlay.warnings {
        on_log(&format!("warning: {warning}"));
    }
    on_phase("config");

    // Every entry point points the catalogue before anything renders; a host
    // that skips it answers in the machine's language instead of the setting's.
    // The handle stays live: `POST /appearance` swaps its tag in place.
    let language = Arc::new(serve::appearance::KernelLanguage::new(
        &config.language,
        Arc::new(|preference: &str| kernel_language_preference(preference)),
    ));

    // Per-runtime sink wrappers land with the agent slice: emit::turn_emit_pipeline
    // composes the chain once per runtime and hands the turn machine its side.
    // The reporter the sink chain would wrap answers to this consent (host.md §6.3).
    let consent = crate::host_telemetry::studio_consent(
        &serve::boot::user_config_path(),
        &config,
        &opts.version,
    );
    on_phase("sinks");

    Ok(LaunchConfig {
        config,
        language,
        consent,
    })
}

/// The launch's MCP surface (Go `boot.Build`'s `LaunchMcp`): the one host per
/// process every pane republishes to, the dial that fills it, and the store
/// that answers the MCP settings family.
struct McpSurface {
    host: Arc<crate::mcp_host::McpHostAssembly>,
    dial: Arc<crate::mcp_dial::McpDial>,
    runtime: Arc<dyn serve::mcp_routes::McpRuntime>,
}

/// Builds and dials that surface (Go `registerConfiguredServer`): a server the
/// user declared over HTTP/SSE is connected here, off the async path, before any
/// runtime can open. A server that will not come up keeps its own typed row for
/// the status surface and one warning line on the boot log; it never stops the
/// boot.
async fn open_mcp_surface(
    kit: &Arc<crate::emit::PaneKit>,
    config: &serve::boot::Config,
    root: &Path,
    on_log: &(dyn Fn(&str) + Send + Sync),
) -> McpSurface {
    let host = crate::mcp_host::launch(kit);
    let state_dir = serve::boot::reasonix_config::reasonix_state_dir();
    let dial = Arc::new(crate::mcp_dial::McpDial::new(
        host.clone(),
        state_dir.clone(),
    ));
    let dial_outcome = match tokio::task::spawn_blocking({
        let dial = dial.clone();
        let entries = config.plugins.clone();
        let root = root.to_path_buf();
        move || dial.dial(&entries, &root)
    })
    .await
    {
        Ok(outcome) => outcome,
        Err(join) => {
            on_log(&format!("warning: the MCP dial did not finish: {join}"));
            crate::mcp_dial::DialOutcome::default()
        }
    };
    for failure in &dial_outcome.failures {
        on_log(&format!(
            "warning: an MCP server failed to start: {failure}"
        ));
    }
    // The store publishes a declaration's cached catalog and redials a
    // reachable one through the dial.
    let runtime: Arc<dyn serve::mcp_routes::McpRuntime> = Arc::new(
        crate::mcp_runtime::McpRuntimeStore::with_dial(host.clone(), state_dir, dial.clone()),
    );
    McpSurface {
        host,
        dial,
        runtime,
    }
}

/// The loopback ACP service lets an editor's stdio-only ACP client attach to
/// this running Studio instead of spawning a separate CLI. Off unless the
/// desktop setting enables it; bind failures stay on the log and never block
/// the host boot.
fn start_acp_service(
    config: &serve::boot::Config,
    hub: &Arc<Hub>,
    version: &str,
    on_log: &(dyn Fn(&str) + Send + Sync),
) -> Option<crate::host_acp::AcpServiceHandle> {
    if config.desktop_acp_enabled() {
        // The advertised agent name follows the running executable's stem; the
        // rename lane owns the installed binary name, so this code does not pin
        // a brand literal.
        let agent_name = std::env::current_exe()
            .ok()
            .and_then(|p| p.file_stem().map(|s| s.to_string_lossy().into_owned()))
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| "reasonix".to_owned());
        match crate::host_acp::AcpServiceHandle::spawn(
            serve::boot::reasonix_config::reasonix_state_dir(),
            hub.clone(),
            agent_name,
            version.to_owned(),
        ) {
            Ok(handle) => Some(handle),
            Err(e) => {
                on_log(&format!("ACP service failed to start: {e}"));
                None
            }
        }
    } else {
        None
    }
}

/// The launch's inbound half: the credential the gate checks, the socket it
/// answers on, and the two origins — the handshake's and the router's, which
/// differ exactly on a bind the caller named.
struct LaunchBind {
    token: String,
    listener: tokio::net::TcpListener,
    origin: String,
    router_origin: String,
}

/// Mints or keeps the stated credential, then binds. An unusable token is
/// refused before a socket is taken, so a launch never answers on an address it
/// cannot authenticate.
fn bind_launch_listener(opts: &HostBootOptions) -> Result<LaunchBind, BootError> {
    let token = match opts.token.trim() {
        "" => serve::auth::generate_token()
            .map_err(|e| BootError::Auth(format!("cannot generate the launch token: {e}")))?,
        configured => configured.to_owned(),
    };
    if !serve::auth::token_is_usable(&token) {
        return Err(BootError::Auth(
            "the configured token cannot travel in a cookie or Authorization header".to_owned(),
        ));
    }
    let listener = match opts.listen_addr.as_deref() {
        Some(addr) => serve::listen_at(addr),
        None => serve::listen_loopback(),
    }
    .map_err(|e| BootError::Bind(e.to_string()))?;
    let origin = serve::loopback_origin(&listener).map_err(|e| BootError::Bind(e.to_string()))?;
    // The loopback gate is the desktop shell's handshake boundary. A CLI boot
    // has no shell cookie, so the auth middleware owns its boundary instead.
    let router_origin = if opts.listen_addr.is_some() {
        String::new()
    } else {
        origin.clone()
    };
    let listener =
        serve::to_tokio_listener(listener).map_err(|e| BootError::Bind(e.to_string()))?;
    Ok(LaunchBind {
        token,
        listener,
        origin,
        router_origin,
    })
}

/// Mounts the router the bound listener serves: the credential and origin the
/// gate checks, the page directory, and the surfaces the launch owns — its
/// grants, crash folder, MCP store, and peer spool — all travel into it here.
#[allow(clippy::too_many_arguments)] // one argument per surface the boot owns
fn build_launch_router(
    opts: &HostBootOptions,
    bind: &LaunchBind,
    hub: Arc<Hub>,
    page: &Option<PathBuf>,
    language: &Arc<serve::appearance::KernelLanguage>,
    mcp_runtime: Arc<dyn serve::mcp_routes::McpRuntime>,
    updater: &Option<Arc<serve::updater::Updater>>,
    share: Option<Arc<serve::device_share::DeviceShare>>,
    extensions: Option<Arc<crate::ext_runtime::ExtensionRuntimeBridge>>,
    peers: Option<Arc<reasonix_session::peers::PeerHost>>,
    market: Option<Arc<crate::market::MarketFace>>,
) -> (
    axum::Router,
    Option<Arc<dyn serve::plugin_store::ExtensionsReload>>,
) {
    // One reloader answers both the route and the boot's caller: it retires the
    // sidecars of the bridge this launch mounted, never a parallel view of them.
    let extensions_reload: Option<Arc<dyn serve::plugin_store::ExtensionsReload>> = Some(Arc::new(
        crate::ext_reload::ExtensionReloader::new(hub.clone(), extensions),
    ));
    let router = serve::router::build_router_with_token_mode(
        hub,
        serve::router::RouterConfig {
            token: bind.token.clone(),
            origin: bind.router_origin.clone(),
            page_dir: page.clone(),
            on_tree_changed: None,
            workspaces: None,
            updater: updater.clone(),
            language: Some(language.clone()),
            config_path: None,
            config_binding: None,
            extensions_reload: extensions_reload.clone(),
            mcp: Some(mcp_runtime),
            peers,
            studio_crash_dir: opts.studio_crash_dir.clone(),
            usage: None,
            grants: opts.grants,
            // None leaves the pane's terminals on the platform's own OS backend;
            // a launcher is injected only by serve's tests.
            terminals_launcher: None,
            // None leaves the title machine to build_router, which builds it over
            // the host config; a fake model is injected only by serve's tests.
            title: None,
            // This build ships no report client, so the mounted arms refuse
            // feedback.disabled. The slot is launch-scoped while the active
            // provider is per-runtime, so no boot snapshot is stated for it.
            feedback: serve::feedback::FeedbackOptions {
                service: None,
                provider_kind: String::new(),
            },
            share,
            market: market.map(|face| face as Arc<dyn serve::market::MarketBrowse>),
        },
        opts.token_mode,
    );
    (router, extensions_reload)
}

/// The window's phone door (Go `main.go:423+`): a fresh registry shared by the
/// share listener's gate and the mounted family, the port from the user config,
/// and a remember hook re-reading that config per call (Go `rememberPairedDevices`).
/// `None` is the serve-CLI shape; an empty machine name is the share's own
/// fallback — `std` gives no hostname and no crate is admitted for one.
fn build_host_share(
    opts: &HostBootOptions,
    config: &serve::boot::Config,
    page: &Option<PathBuf>,
) -> Option<Arc<serve::device_share::DeviceShare>> {
    if opts.listen_addr.is_some() {
        return None;
    }
    let hooks = serve::device_share::ShareHooks {
        remember: {
            let path = serve::boot::user_config_path();
            Arc::new(move || {
                serve::boot::reasonix_config::Config::load_for_edit(&path)
                    .serve
                    .remember_paired_devices
            })
        },
        ..Default::default()
    };
    let share = Arc::new(serve::device_share::DeviceShare::new(
        Arc::new(serve::device::DeviceRegistry::new()),
        page.clone(),
        String::new(),
        hooks,
    ));
    share.restore_port(config.serve.share_port());
    Some(share)
}

/// The launch faces mounted over a port the shell drives: the phone door and the
/// community-registry read (Go `marketHTTP()` behind both browse routes). A
/// serve-CLI bind states neither, so both are `Option` here and at the router.
fn build_host_faces(
    opts: &HostBootOptions,
    config: &serve::boot::Config,
    page: &Option<PathBuf>,
) -> (
    Option<Arc<serve::device_share::DeviceShare>>,
    Option<Arc<crate::market::MarketFace>>,
) {
    (
        build_host_share(opts, config, page),
        crate::market::market_face(
            config,
            &serve::boot::reasonix_config::cache_dir(),
            opts.on_log.as_ref(),
        ),
    )
}

/// Go's boot-time restore and reopen, run after the handler attaches so the
/// listener it starts serves the finished tower. A door that will not reopen
/// is a warning, never a failed boot: the person at the window can open it.
/// `Send + Sync` because `prepare` holds this future across `tokio::spawn`.
async fn restore_host_share(
    share: &serve::device_share::DeviceShare,
    config: &serve::boot::Config,
    on_log: &(dyn Fn(&str) + Send + Sync),
) {
    let state = share.restore_state(
        &serve::device_share::share_state_path(),
        config.serve.remember_paired_devices,
    );
    if !state.open {
        return;
    }
    match share.reopen(&state.address).await {
        Ok(status) => on_log(&format!("sharing reopened on {}", status.origin)),
        Err(err) => on_log(&format!("sharing did not reopen: {err:?}")),
    }
}

/// The updater the hub receives: none at all unless the shell stated an
/// install, and one anchored on the stated application's directory when it did.
fn host_updater(
    install: Option<&HostInstall>,
    config: &serve::boot::Config,
    on_log: &dyn Fn(&str),
) -> Option<Arc<serve::updater::Updater>> {
    let install = install?;
    match build_host_updater(install, config) {
        Ok(updater) => Some(updater),
        Err(err) => {
            on_log(&format!("updater unavailable: {err}"));
            None
        }
    }
}

/// The boot's updater stage: the machine the running build reports to, plus the
/// once-per-launch release of a hold an earlier launch left behind.
fn host_updater_stage(
    install: Option<&HostInstall>,
    config: &serve::boot::Config,
    on_log: &dyn Fn(&str),
) -> Option<Arc<serve::updater::Updater>> {
    let updater = host_updater(install, config, on_log);
    if let Some(install) = install {
        release_stale_pin(
            &serve::boot::user_config_path(),
            &serve::boot::reasonix_config::RootEnv::process(),
            install.version(),
            on_log,
        );
    }
    updater
}

/// Builds the production host updater at the stated install. The layout root
/// and the reported build both come from what the shell named; nothing here
/// reads this process's own executable.
pub fn build_host_updater(
    install: &HostInstall,
    config: &serve::boot::Config,
) -> Result<Arc<serve::updater::Updater>, String> {
    let store = serve::updater::store::FsStore::new(install.root(), install.version().to_owned())
        .map_err(|err| err.to_string())?;
    let mut updater = serve::updater::UpdaterConfig::production(install.version().to_owned());
    // The launch's own `desktop.check_updates` decides whether the kernel asks
    // at all; what the window does about an answer is the update mode, read per
    // request by `/studio/update-mode`. Go runs no kernel ticker, so this is the
    // only place the switch is honoured.
    updater.auto_update_enabled = config.desktop_check_updates();
    serve::updater::Updater::new(updater, store).map_err(|err| err.to_string())
}

/// Drops a hold that names a build this machine is not running, once per launch
/// (Go `appupdate` boot): a hold left by a move that never landed would suppress
/// releases for good. A build that is not a release keeps the hold it was given.
fn release_stale_pin(
    path: &Path,
    binding: &serve::boot::reasonix_config::RootEnv,
    running: &str,
    on_log: &dyn Fn(&str),
) {
    match serve::updater::pin::release_stale(path, binding, running) {
        Ok(true) => on_log("dropped a version hold that named another build"),
        Ok(false) => {}
        Err(err) => on_log(&format!("could not drop the stale version hold: {err}")),
    }
}

/// Serves the prepared boot until `shutdown` completes, then drains.
pub async fn serve_until(
    boot: HostBoot,
    shutdown: impl Future<Output = ()> + Send + 'static,
) -> std::io::Result<()> {
    let update_stop = Arc::new(AtomicBool::new(false));
    let _update_task = boot
        .updater
        .as_ref()
        .map(|updater| updater.clone().spawn_scheduler(update_stop.clone()));
    let result = serve::run_graceful_handler(shutdown, boot.listener, boot.router).await;
    update_stop.store(true, Ordering::Relaxed);
    if let Some(share) = boot.share.as_ref() {
        // Go's studio-host drains the door on context end: the listener stops,
        // and phones survive only while the install says to remember them.
        share.shutdown().await;
    }
    if let Some(acp) = boot.acp {
        acp.shutdown();
    }
    // The MCP host closes after the routes stop: no pane can ask it for a
    // surface once the listener is gone, and every server proxy releases its
    // transport here rather than at process exit.
    boot.mcp.close();
    result
}

/// What the hub carries for the credential-writing setup surface (host.md §4.3).
/// The listener is recorded by its address, because the verdict is the
/// listener's, not the launch's: a hub reached on a non-loopback socket never
/// opens the surface that writes provider keys.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProviderSetup {
    /// Open on this bound listener address.
    Open(String),
    /// No loopback listener was bound: the surface stays closed.
    Closed,
}

/// Go `Hub.EnableProviderSetupForListener`: loopback only, answered once for
/// the hub because every pane shares its listener.
pub fn provider_setup_for_listener(addr: &str) -> ProviderSetup {
    if is_loopback_listener(addr) {
        ProviderSetup::Open(addr.to_owned())
    } else {
        ProviderSetup::Closed
    }
}

/// Go `serve.isLoopbackHost`: a `host:port` (or a bare host) naming the
/// loopback interface. Read structurally — the host is parsed as an address,
/// never matched as text beyond the one name the reference recognises.
pub fn is_loopback_listener(hostport: &str) -> bool {
    let trimmed = hostport.trim();
    if trimmed.is_empty() {
        return false;
    }
    let host = split_host(trimmed);
    if host.eq_ignore_ascii_case("localhost") {
        return true;
    }
    host.parse::<std::net::IpAddr>()
        .is_ok_and(|addr| addr.is_loopback())
}

/// The host half of a `host:port`, mirroring Go's `net.SplitHostPort` fall-back:
/// one colon is a host and a port, a bracketed form holds the host inside, and
/// any other shape is the host on its own (SplitHostPort refuses it and the
/// caller keeps the whole string).
fn split_host(hostport: &str) -> &str {
    if let Some(rest) = hostport.strip_prefix('[') {
        return rest.split(']').next().unwrap_or(rest);
    }
    if hostport.matches(':').count() == 1 {
        return hostport.split(':').next().unwrap_or(hostport);
    }
    hostport
}

/// The address a bound listener answers on, in the `host:port` shape the
/// reference hands the hub.
fn listener_addr(listener: &tokio::net::TcpListener) -> String {
    match listener.local_addr() {
        Ok(addr) => addr.to_string(),
        Err(_) => String::new(),
    }
}

/// The Studio instance id (host.md §5.1): one data home is one Studio, and
/// the identity is the canonicalized home, not the spelling.
pub fn instance_id() -> String {
    instance_id_for(&serve::boot::reasonix_home_dir().to_string_lossy())
}

pub use reasonix_platform::fatallog::FatalLog;

/// Go `crashreport.InstallFatalLog`: the launch's crash file, kept or removed
/// by the exit code the host returns.
pub fn install_fatal_log(crash_dir: &Path, version: &str) -> FatalLog {
    reasonix_platform::fatallog::install(crash_dir, version)
}

/// The language the kernel speaks (host.md §6.2): the top-level setting, then
/// the environment the shell armed, then the machine. The desktop setting dresses
/// the shell and never reaches this answer.
pub fn kernel_language(config: &serve::boot::Config) -> String {
    kernel_language_from(config, &|key| std::env::var(key).unwrap_or_default())
}

pub fn kernel_language_from(config: &serve::boot::Config, env: &dyn Fn(&str) -> String) -> String {
    serve::boot::i18n::detect_language_with(
        &config.language,
        env,
        reasonix_platform::locale::machine_language,
    )
}

/// The same matrix for one raw top-level setting, as the live appearance
/// switch resolves it (`POST /appearance` with `language`).
pub fn kernel_language_preference(preference: &str) -> String {
    serve::boot::i18n::detect_language_with(
        preference,
        |key| std::env::var(key).unwrap_or_default(),
        reasonix_platform::locale::machine_language,
    )
}

/// Whether the tray icon is up, read from the user's own file at call time
/// (host.md §6.4). A project config cannot raise or drop the icon, and a file
/// that will not parse keeps the documented default rather than hiding it.
pub fn tray_icon_live(user_config: &Path) -> bool {
    serve::boot::Config::load(&[user_config.to_path_buf()])
        .map(|config| config.desktop_tray() != "off")
        .unwrap_or(true)
}

pub fn instance_id_for(home: &str) -> String {
    const PREFIX: &str = "io.reasonix.studio";
    let trimmed = home.trim();
    if trimmed.is_empty() {
        return PREFIX.to_string();
    }
    let mut root = trimmed.to_string();
    if let Some(parent) = canonical_existing(
        &Path::new(&root)
            .join(".reasonix-home.identity")
            .to_string_lossy(),
    )
    .and_then(|marker| Path::new(&marker).parent().map(|p| p.to_path_buf()))
    {
        root = parent.to_string_lossy().into_owned();
    }
    // The hash input is the OS-separator Clean of the root: on Windows Go's
    // filepath.Clean spells backslashes, so the identity matches the
    // reference host byte for byte (M-3).
    let cleaned = reasonix_session::paths::clean(&root);
    let sum = Sha256::digest(cleaned.as_bytes());
    format!("{}.{}", PREFIX, hex(&sum[..8]))
}

/// Physical path of an existing file, symlinks resolved, the Windows `\\?\`
/// prefix stripped — the shape the identity hashes. `None` when the path does
/// not exist; the walk-through-nearest-existing-ancestor of the reference is
/// state-crate machinery this crate must not reach (frozen dependency
/// policy), so a not-yet-created home hashes as spelled (OPEN_QUESTIONS §8).
pub(crate) fn physical_path(path: &Path) -> Option<PathBuf> {
    let resolved = std::fs::canonicalize(path).ok()?;
    if !cfg!(windows) {
        return Some(resolved);
    }
    let key = resolved.to_string_lossy().into_owned();
    if let Some(stripped) = key.strip_prefix("\\\\?\\UNC\\") {
        return Some(PathBuf::from(format!("\\\\{stripped}")));
    }
    if let Some(stripped) = key.strip_prefix("\\\\?\\") {
        return Some(PathBuf::from(stripped));
    }
    Some(resolved)
}

fn canonical_existing(path: &str) -> Option<String> {
    physical_path(Path::new(path)).map(|p| p.to_string_lossy().into_owned())
}

fn hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    bytes
        .iter()
        .flat_map(|b| {
            [
                HEX[(b >> 4) as usize] as char,
                HEX[(b & 0x0f) as usize] as char,
            ]
        })
        .collect()
}

/// The launch workspace (host.md §6.1): a chosen directory, then a remembered
/// project, then the auto workspace — created last — never the install tree
/// or the home directory by inheritance.
pub fn pick_launch_workspace(
    cwd: &Path,
    app_exe: &Path,
    remembered: &[PathBuf],
    auto: &Path,
) -> PathBuf {
    if user_chose_dir(cwd, app_exe) {
        return cwd.to_path_buf();
    }
    for dir in remembered {
        if dir.is_dir() {
            return dir.clone();
        }
    }
    if !auto.as_os_str().is_empty() && std::fs::create_dir_all(auto).is_ok() {
        return auto.to_path_buf();
    }
    cwd.to_path_buf()
}

/// The cwd counts only when someone chose it: a launcher inherits the install
/// directory or the filesystem root, and neither is a project.
fn user_chose_dir(cwd: &Path, app_exe: &Path) -> bool {
    if cwd.as_os_str().is_empty() || cwd.parent().is_none() {
        return false;
    }
    let install = match app_exe.parent() {
        Some(dir) if !dir.as_os_str().is_empty() && app_exe.file_name().is_some() => dir,
        // No stated application: an unpackaged launch keeps its cwd.
        _ => return true,
    };
    // Go's inside rule reduces to "the relative path does not climb out with
    // ..": "." (and the equal-path empty case) and subdirectories are inside;
    // anything climbing out — including exactly ".." — was chosen.
    let inside = match relative_to(install, cwd) {
        None => false,
        Some(rel) => !rel.starts_with(".."),
    };
    !inside
}

/// Lexical `filepath.Rel`: `Some` when `target` sits under `base` (or equals
/// it), `None` when no relative path exists.
fn relative_to(base: &Path, target: &Path) -> Option<PathBuf> {
    let mut base = base.components().peekable();
    let mut target = target.components().peekable();
    while let (Some(b), Some(t)) = (base.peek(), target.peek()) {
        if !same_component(b.as_os_str(), t.as_os_str()) {
            break;
        }
        base.next();
        target.next();
    }
    if base.peek().is_some() {
        return None;
    }
    let mut rel = PathBuf::new();
    for c in target {
        rel.push(c.as_os_str());
    }
    Some(rel)
}

fn same_component(a: &std::ffi::OsStr, b: &std::ffi::OsStr) -> bool {
    let (a, b) = (a.to_string_lossy(), b.to_string_lossy());
    if cfg!(windows) {
        a.eq_ignore_ascii_case(&b)
    } else {
        a == b
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_loopback_listener_opens_the_setup_surface_and_keeps_its_address() {
        assert_eq!(
            provider_setup_for_listener("127.0.0.1:54321"),
            ProviderSetup::Open("127.0.0.1:54321".to_owned())
        );
    }

    #[test]
    fn an_install_exists_only_for_a_host_that_states_all_three() {
        let app = if cfg!(windows) {
            "C:\\apps\\studio\\Reasonix Studio.exe"
        } else {
            "/apps/studio/reasonix-studio"
        };
        for (name, version, application, pid) in [
            ("nothing", "", "", 0),
            ("version only", "9.9.9", "", 0),
            ("application only", "", app, 0),
            ("process only", "", "", 4242),
            ("a blank version", "   ", app, 4242),
            ("no process", "9.9.9", app, 0),
            ("a process before launch", "9.9.9", app, -1),
        ] {
            assert_eq!(
                HostInstall::stated(version, Path::new(application), pid),
                None,
                "{name} owned an install it cannot honour"
            );
        }
        let install =
            HostInstall::stated(" 9.9.9 ", Path::new(app), 4242).expect("all three stated");
        assert_eq!(install.version(), "9.9.9");
    }

    #[test]
    fn the_install_layout_follows_the_stated_application() {
        let base = tmp_dir("stated-install");
        let application = base.join(if cfg!(windows) {
            "Reasonix Studio.exe"
        } else {
            "reasonix-studio"
        });
        let install = HostInstall::stated("9.9.9", &application, 4242).expect("stated");
        assert_eq!(install.application_dir(), base);
        assert_eq!(install.root(), base.join("updates"));

        let updater = build_host_updater(&install, &serve::boot::Config::default())
            .expect("an updater builds at the stated application");
        assert_eq!(updater.current_version(), "9.9.9");
        for slot in ["current", "backup", "staging"] {
            assert!(
                base.join("updates").join(slot).is_dir(),
                "{slot} lives beside the stated application"
            );
        }
        // This process is a resource inside the application: an install anchored
        // on its own directory would swap the wrong tree.
        let here = std::env::current_exe()
            .ok()
            .and_then(|exe| exe.parent().map(|dir| dir.join("updates")));
        assert_ne!(Some(install.root()), here);
    }

    #[test]
    fn the_hub_receives_no_updater_without_a_stated_install() {
        let logged = std::sync::Mutex::new(Vec::new());
        let log = |msg: &str| {
            logged
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push(msg.to_owned())
        };
        assert!(
            host_updater(None, &serve::boot::Config::default(), &log).is_none(),
            "a nil install must not reach RouterConfig.updater"
        );
        assert!(logged.lock().unwrap().is_empty(), "silence, not a warning");

        let base = tmp_dir("nil-updater");
        let application = base.join(if cfg!(windows) {
            "Studio.exe"
        } else {
            "studio"
        });
        let install = HostInstall::stated("1.0.0", &application, 7).expect("stated");
        let updater = host_updater(Some(&install), &serve::boot::Config::default(), &log)
            .expect("a stated install owns one");
        assert_eq!(updater.current_version(), "1.0.0");
    }

    /// The kernel's own ask is config, not a build constant: a launch whose
    /// `desktop.check_updates` is off gets an updater whose background loop
    /// issues no request, and a launch that never stated one keeps asking.
    #[test]
    fn the_hub_updater_follows_the_configs_check_switch() {
        let base = tmp_dir("check-switch");
        let application = base.join(if cfg!(windows) {
            "Studio.exe"
        } else {
            "studio"
        });
        let install = HostInstall::stated("1.0.0", &application, 7).expect("stated");
        let log = |_: &str| {};
        let mut off = serve::boot::Config::default();
        off.desktop.check_updates = Some(false);

        let quiet = host_updater(Some(&install), &off, &log).expect("a stated install owns one");
        assert!(
            !quiet.auto_update_enabled(),
            "the launch must honour the config it loaded"
        );
        let asking =
            host_updater(Some(&install), &serve::boot::Config::default(), &log).expect("updater");
        assert!(
            asking.auto_update_enabled(),
            "an unstated switch keeps the default of asking"
        );
    }

    /// A launch whose hold names a build it is not running drops the hold and
    /// says so: leaving it would silently stop offering releases forever.
    #[test]
    fn a_launch_holding_another_build_drops_it_and_reports_the_drop() {
        let logged = std::sync::Mutex::new(Vec::new());
        let (path, binding, body) = held_home("stale-pin-drop", "2.19.0");
        release_stale_pin(&path, &binding, "2.20.0", &|msg| {
            logged
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push(msg.to_owned())
        });
        assert!(
            !std::fs::read_to_string(&path)
                .expect("config")
                .contains("2.19.0"),
            "the stale hold survived the launch: {body}"
        );
        assert_eq!(
            *logged.lock().unwrap(),
            ["dropped a version hold that named another build"]
        );
    }

    /// A honoured hold and a build that is not a release both leave the file
    /// untouched: the first is the person's choice working, the second proves
    /// nothing about the channel.
    #[test]
    fn a_launch_that_owes_no_drop_writes_nothing() {
        for running in ["v2.19.0", "dev"] {
            let logged = std::sync::Mutex::new(Vec::new());
            let (path, binding, body) = held_home("stale-pin-keep", "2.19.0");
            release_stale_pin(&path, &binding, running, &|msg| {
                logged
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .push(msg.to_owned())
            });
            assert_eq!(std::fs::read_to_string(&path).expect("config"), body);
            assert!(logged.lock().unwrap().is_empty(), "running {running}");
        }
    }

    /// A config with a hold, in the home a launch would read it from.
    fn held_home(
        name: &str,
        pinned: &str,
    ) -> (PathBuf, serve::boot::reasonix_config::RootEnv, String) {
        let home = tmp_dir(name);
        let binding = serve::boot::reasonix_config::RootEnv::for_home(&home.to_string_lossy());
        let path = binding.user_config_path();
        std::fs::create_dir_all(path.parent().expect("a config lives in a home")).unwrap();
        let body = format!("[desktop]\npinned_version = \"{pinned}\"\n");
        std::fs::write(&path, &body).unwrap();
        (path, binding, body)
    }

    #[test]
    fn every_loopback_spelling_the_listener_can_answer_with_is_opened() {
        for addr in [
            "127.0.0.1:8080",
            "127.0.0.2:1",
            "127.0.0.1",
            "[::1]:8080",
            "[::1]",
            "::1",
            "localhost:3000",
            "LOCALHOST:3000",
            " 127.0.0.1:9 ",
        ] {
            assert!(is_loopback_listener(addr), "{addr} is loopback");
        }
    }

    #[test]
    fn nothing_else_counts_as_the_loopback_listener() {
        for addr in [
            "",
            "   ",
            "0.0.0.0:8080",
            "10.0.0.5:8080",
            "192.168.1.2:3000",
            "example.com:443",
            "[::]:80",
            "::ffff:8.8.8.8",
            "127.0.0.1:80:90",
            ":80",
        ] {
            assert!(!is_loopback_listener(addr), "{addr} is not loopback");
        }
    }

    #[test]
    fn a_listener_that_names_nothing_keeps_the_surface_closed() {
        assert_eq!(
            provider_setup_for_listener("0.0.0.0:0"),
            ProviderSetup::Closed
        );
        assert_eq!(provider_setup_for_listener(""), ProviderSetup::Closed);
    }

    fn tmp_dir(name: &str) -> PathBuf {
        let base =
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../target/tmp/assembly-host");
        let dir = base.join(name);
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn configured_permission_rules_and_flags_reach_the_runtime_policy() {
        let mut config = serve::boot::Config::default();
        config.permissions.mode = "allow".to_owned();
        config.permissions.allow = vec!["read_file".to_owned()];
        config.permissions.ask = vec!["Bash(git *)".to_owned()];
        config.permissions.deny = vec!["remember".to_owned()];
        config.permissions.allow_dynamic_bash = true;
        config.permissions.ask_on_external_origin = true;

        let policy = runtime_policy(&config);
        assert_eq!(policy.allow[0].tool, "read_file");
        assert_eq!(policy.ask[0].tool, "Bash");
        assert_eq!(policy.ask[0].subject, "git *");
        assert_eq!(policy.deny[0].tool, "remember");
        assert!(policy.allow_dynamic_bash);
        assert!(policy.ask_on_origin);
    }

    #[test]
    fn configured_memory_budgets_reach_the_runtime_with_unverified_instructions() {
        let mut config = serve::boot::Config::default();
        config.memory.pinned_budget_chars = 1800;
        config.memory.recall_limit = 9;
        config.memory.recall_max_chars = 3600;

        let options = memory_runtime_options(&config);
        assert_eq!(options.pinned_budget_chars, 1800);
        assert_eq!(options.recall_limit, 9);
        assert_eq!(options.recall_max_chars, 3600);
        assert!(options.instructions_unverified);
    }

    #[test]
    fn unsandboxed_media_is_asked_unless_a_user_rule_already_names_it() {
        let mut config = serve::boot::Config::default();
        let policy = runtime_policy(&config);
        assert!(
            policy.ask.iter().any(|rule| rule.tool == "read_video"),
            "this build wires no OS sandbox backend: {policy:?}"
        );

        for rules in [
            (&["read_video".to_owned()][..], &[][..], &[][..]),
            (&[][..], &["read_video".to_owned()][..], &[][..]),
            (&[][..], &[][..], &["read_video".to_owned()][..]),
        ] {
            config.permissions.allow = rules.0.to_vec();
            config.permissions.ask = rules.1.to_vec();
            config.permissions.deny = rules.2.to_vec();
            let policy = runtime_policy(&config);
            assert_eq!(
                policy
                    .ask
                    .iter()
                    .filter(|rule| rule.tool == "read_video")
                    .count(),
                usize::from(!rules.1.is_empty()),
                "a user rule owns the decision: {policy:?}"
            );
        }
    }

    #[test]
    fn the_id_is_prefix_plus_eight_bytes_hex_and_stable_per_home() {
        let id = instance_id_for("/some/home");
        assert!(id.starts_with("io.reasonix.studio."));
        let suffix = &id["io.reasonix.studio.".len()..];
        assert_eq!(suffix.len(), 16);
        assert!(suffix.chars().all(|c| c.is_ascii_hexdigit()));
        assert_eq!(instance_id_for("  /some/home  "), id);
    }

    #[test]
    fn an_empty_home_names_the_bare_prefix() {
        assert_eq!(instance_id_for(""), "io.reasonix.studio");
    }

    #[test]
    fn an_existing_marker_canonicalizes_the_home() {
        let base = tmp_dir("marker");
        std::fs::write(base.join(".reasonix-home.identity"), "x").unwrap();
        let id = instance_id_for(&base.to_string_lossy());
        let cleaned = reasonix_session::paths::clean(&base.to_string_lossy());
        let suffix = hex(&Sha256::digest(cleaned.as_bytes())[..8]);
        assert_eq!(id, format!("io.reasonix.studio.{}", suffix));
    }

    #[test]
    fn a_home_without_the_marker_hashes_the_spelling() {
        // OPEN_QUESTIONS §8: the frozen dependency policy keeps this crate
        // from reaching state's walk-through-nearest-existing-ancestor
        // resolution. When the marker file is absent the identity hashes the
        // cleaned spelling instead of resolving through an existing ancestor.
        // The shell creates the home on first launch, so this branch is a
        // narrow fallback; the behavior is pinned so a later wider resolution
        // changes this test on purpose.
        let base = tmp_dir("no-marker");
        let missing = base.join("never-created-home");
        let spelled = missing.to_string_lossy().into_owned();
        let cleaned = reasonix_session::paths::clean(&spelled);
        let suffix = hex(&Sha256::digest(cleaned.as_bytes())[..8]);
        assert_eq!(
            instance_id_for(&spelled),
            format!("io.reasonix.studio.{}", suffix)
        );
    }

    #[test]
    fn the_hash_input_keeps_the_os_separator_shape_like_go() {
        // Go's filepath.Clean spells the platform separator; the identity
        // hashes those bytes, not a rewritten "/" form (M-3).
        let (spelled, want_clean) = if cfg!(windows) {
            ("C:\\a\\.\\b\\..\\c\\", "C:\\a\\c")
        } else {
            ("/a/./b/../c/", "/a/c")
        };
        let suffix = hex(&Sha256::digest(want_clean.as_bytes())[..8]);
        assert_eq!(
            instance_id_for(spelled),
            format!("io.reasonix.studio.{}", suffix)
        );
    }

    #[test]
    fn the_install_directory_is_not_a_chosen_workspace() {
        let install = if cfg!(windows) {
            "C:\\apps\\studio\\bin"
        } else {
            "/apps/studio/bin"
        };
        let cwd = Path::new(install).parent().unwrap();
        assert!(!user_chose_dir(cwd, Path::new(install)));
    }

    #[test]
    fn the_filesystem_root_is_never_a_chosen_workspace() {
        let root = if cfg!(windows) { "C:\\" } else { "/" };
        let exe = if cfg!(windows) {
            "C:\\apps\\studio\\bin"
        } else {
            "/apps/studio/bin"
        };
        assert!(!user_chose_dir(Path::new(root), Path::new(exe)));
    }

    #[test]
    fn an_unrelated_cwd_counts_as_chosen() {
        let cwd = if cfg!(windows) {
            "C:\\work\\proj"
        } else {
            "/work/proj"
        };
        let exe = if cfg!(windows) {
            "C:\\apps\\studio\\bin\\host.exe"
        } else {
            "/apps/studio/bin/host"
        };
        assert!(user_chose_dir(Path::new(cwd), Path::new(exe)));
    }

    #[test]
    fn fallback_order_is_remembered_then_auto_then_cwd() {
        // The cwd sits in the install tree (launcher-inherited), so it is not
        // "chosen" and the fallback applies.
        let cwd = if cfg!(windows) {
            "C:\\apps\\studio\\bin"
        } else {
            "/apps/studio/bin"
        };
        let base = tmp_dir("fallback");
        let real = base.join("real");
        std::fs::create_dir_all(&real).unwrap();
        let auto_dir = base.join("auto");
        let got = pick_launch_workspace(
            Path::new(cwd),
            Path::new(if cfg!(windows) {
                "C:\\apps\\studio\\bin\\host.exe"
            } else {
                "/apps/studio/bin/host"
            }),
            &[PathBuf::from("/missing/dir"), real.clone()],
            &auto_dir,
        );
        assert_eq!(got, real);
        let got = pick_launch_workspace(
            Path::new(cwd),
            Path::new(if cfg!(windows) {
                "C:\\apps\\studio\\bin\\host.exe"
            } else {
                "/apps/studio/bin/host"
            }),
            &[PathBuf::from("/missing/dir")],
            &auto_dir,
        );
        assert_eq!(got, auto_dir);
        assert!(auto_dir.is_dir());
    }

    #[test]
    fn with_nothing_at_all_the_cwd_wins() {
        let cwd = Path::new(if cfg!(windows) {
            "C:\\apps\\studio\\bin"
        } else {
            "/apps/studio/bin"
        });
        let exe = Path::new(if cfg!(windows) {
            "C:\\apps\\studio\\bin\\host.exe"
        } else {
            "/apps/studio/bin/host"
        });
        // The auto branch must be unreachable, and deterministically so: an
        // uncreatable path under a FILE, not one that guesses at what the
        // machine refuses. A root-level spelling like /nowhere depends on
        // host policy and leaves the created tree behind on machines where
        // creation succeeds — pollution this suite then reads back.
        let blocker = tmp_dir("auto-blocker");
        std::fs::write(blocker.join("not-a-dir"), b"").unwrap();
        let auto = blocker.join("not-a-dir").join("deep");
        let got = pick_launch_workspace(cwd, exe, &[], &auto);
        assert_eq!(got, cwd);
    }

    #[test]
    fn a_first_launch_opens_the_auto_workspace_not_the_inherited_home() {
        // A Start-menu launch inherits the install directory and remembers
        // nothing: the auto workspace is created and opened, and the home the
        // launcher handed over never becomes a project in the sidebar.
        let base = tmp_dir("first-launch");
        let install = base.join("apps").join("studio").join("bin");
        std::fs::create_dir_all(&install).unwrap();
        let auto = base.join("data").join("auto");
        let got = pick_launch_workspace(
            &install,
            &install.join(if cfg!(windows) { "host.exe" } else { "host" }),
            &[],
            &auto,
        );
        assert_eq!(got, auto);
        assert!(auto.is_dir(), "the auto workspace is created when it wins");
    }

    #[test]
    fn the_launch_project_wins_over_the_remembered_order() {
        // serve-workspaces.json keeps the sidebar order and the launch project
        // apart: the launch opens first without the stored order being rewritten.
        let base = tmp_dir("launch-project");
        let state = base.join("state");
        std::fs::create_dir_all(&state).unwrap();
        let first = base.join("first");
        let launch = base.join("launch");
        for dir in [&first, &launch] {
            std::fs::create_dir_all(dir).unwrap();
        }
        let list = state.join("serve-workspaces.json");
        std::fs::write(
            &list,
            serde_json::json!({
                "paths": [first.to_string_lossy(), launch.to_string_lossy()],
                "launch": launch.to_string_lossy(),
            })
            .to_string(),
        )
        .unwrap();
        let remembered: Vec<PathBuf> = reasonix_session::workspacelist::launch_workspaces(&list)
            .into_iter()
            .map(PathBuf::from)
            .collect();
        assert_eq!(remembered[0], launch);
        let install = base.join("bin");
        std::fs::create_dir_all(&install).unwrap();
        let got = pick_launch_workspace(
            &install,
            &install.join(if cfg!(windows) { "host.exe" } else { "host" }),
            &remembered,
            &base.join("auto"),
        );
        assert_eq!(got, launch);
        assert_eq!(
            reasonix_session::workspacelist::workspaces(&list),
            vec![
                first.to_string_lossy().into_owned(),
                launch.to_string_lossy().into_owned()
            ],
            "a launch is a read, never a reorder"
        );
    }

    #[test]
    fn the_kernel_language_follows_the_setting_then_the_shell_environment() {
        // host.md §6.2, the six rows of the matrix verbatim. The desktop
        // setting dresses the shell only; it is held to a different value here
        // so a read of it would change the answer.
        let system = |setting: &str, system_lang: &str, reasonix_lang: &str, locale: &str| {
            let config = serve::boot::Config {
                language: setting.to_string(),
                desktop: serve::boot::reasonix_config::DesktopSection {
                    language: "en".to_string(),
                    ..Default::default()
                },
                ..Default::default()
            };
            let env = |k: &str| -> String {
                match k {
                    "REASONIX_SYSTEM_LANG" => system_lang.to_string(),
                    "REASONIX_LANG" => reasonix_lang.to_string(),
                    "LC_ALL" => locale.to_string(),
                    _ => String::new(),
                }
            };
            kernel_language_from(&config, &env)
        };
        // system              | desktop | REASONIX_LANG | locale | want
        // zh-Hans-CN          | auto    | —             | —      | zh
        assert_eq!(system("auto", "zh-Hans-CN", "", ""), "zh");
        // zh-Hant-TW          | auto    | —             | —      | zh-TW
        assert_eq!(system("auto", "zh-Hant-TW", "", ""), "zh-TW");
        // zh-Hans-CN          | en      | —             | —      | en
        assert_eq!(system("en", "zh-Hans-CN", "", ""), "en");
        // zh-Hans-CN          | auto    | en-US         | —      | en
        assert_eq!(system("auto", "zh-Hans-CN", "en-US", ""), "en");
        // en-US               | zh      | en            | —      | zh
        assert_eq!(system("zh", "en-US", "en", ""), "zh");
        // zh-Hans-CN          | auto    | —             | C      | en
        assert_eq!(system("auto", "zh-Hans-CN", "", "C"), "en");
    }

    #[test]
    fn the_icon_answer_comes_from_the_users_own_file() {
        let base = tmp_dir("tray");
        let user = base.join("config.toml");
        std::fs::write(
            &user,
            "[desktop]
tray = \"off\"
",
        )
        .unwrap();
        assert!(!tray_icon_live(&user));
        std::fs::write(
            &user,
            "[desktop]
tray = \"auto\"
",
        )
        .unwrap();
        assert!(tray_icon_live(&user));
    }

    #[test]
    fn a_missing_or_unparsable_user_file_keeps_the_icon_up() {
        let base = tmp_dir("tray-default");
        assert!(tray_icon_live(&base.join("absent.toml")));
        let broken = base.join("broken.toml");
        std::fs::write(
            &broken,
            "this is not = = toml
",
        )
        .unwrap();
        assert!(
            tray_icon_live(&broken),
            "a file that will not parse is not a request to hide the icon"
        );
    }

    #[test]
    fn a_project_file_cannot_drop_the_tray_icon() {
        // Only the user's file is asked: a repository could otherwise decide
        // that nobody sees the status icon.
        let base = tmp_dir("tray-project");
        let user = base.join("user.toml");
        std::fs::write(
            &user,
            "language = \"en\"
",
        )
        .unwrap();
        std::fs::write(
            base.join("project.toml"),
            "[desktop]
tray = \"off\"
",
        )
        .unwrap();
        assert!(tray_icon_live(&user));
    }
}
