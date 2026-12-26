//! The boot orchestrator (Go `internal/assembly/boot` `Build`): the ordered
//! startup sequence that turns the parsed command-line view, the workspace and
//! the installed extension state into the hub open machine the router serves.
//!
//! The stages run in one frozen order. A probe records every stage it runs; a
//! test compares that recorded order to [`BootStage::ORDER`], so a reordered
//! (or skipped) stage fails the test instead of drifting. Each stage carries a
//! typed failure identity, and the composition root never parses `argv` here:
//! the command-line view arrives already parsed from the cli lane.

use std::sync::{Arc, Mutex};

use reasonix_serve::boot::{Config, InstalledPackage, PackageOverlay, merge_installed_packages};
use reasonix_session::hub::{HubOptions, RuntimeKitFactory, RuntimeSpec};
use reasonix_session::seams::{
    ExtensionSurfaceProvider, LegacyListingsMount, LegacyMigrationRunner,
};

/// One frozen boot stage, in production order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum BootStage {
    /// Validate the already-parsed command-line view; assembly never parses argv.
    ResolveCommandLine,
    /// Load the layered config (user, project; bad layers fall back).
    LoadConfig,
    /// Resolve the home, state and workspace roots.
    ResolveRoots,
    /// Open the session store the hub and per-runtime controllers persist into.
    OpenSessionStore,
    /// Run the one-time legacy v0.x recovery/migration before any runtime opens.
    RecoverMigrate,
    /// Resolve provider endpoint, key and model; the command-line model overrides.
    SelectProviderModel,
    /// Assemble the per-run tool registry and its policy inputs.
    AssembleToolRegistry,
    /// Overlay installed extension packages onto the loaded config.
    OverlayInstalledPackages,
    /// Bring up the MCP launcher for the configured servers.
    LaunchMcp,
    /// Open the event bus mirror the broadcaster replays new subscribers from.
    OpenEventBusMirror,
    /// Assemble the hub open machine the router publishes runtimes through.
    AssembleRouter,
}

impl BootStage {
    /// The frozen production order. A boot run records exactly this sequence.
    pub const ORDER: [Self; 11] = [
        Self::ResolveCommandLine,
        Self::LoadConfig,
        Self::ResolveRoots,
        Self::OpenSessionStore,
        Self::RecoverMigrate,
        Self::SelectProviderModel,
        Self::AssembleToolRegistry,
        Self::OverlayInstalledPackages,
        Self::LaunchMcp,
        Self::OpenEventBusMirror,
        Self::AssembleRouter,
    ];

    /// The stable stage identity used in logs, errors and the probe record.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ResolveCommandLine => "resolve_command_line",
            Self::LoadConfig => "load_config",
            Self::ResolveRoots => "resolve_roots",
            Self::OpenSessionStore => "open_session_store",
            Self::RecoverMigrate => "recover_migrate",
            Self::SelectProviderModel => "select_provider_model",
            Self::AssembleToolRegistry => "assemble_tool_registry",
            Self::OverlayInstalledPackages => "overlay_installed_packages",
            Self::LaunchMcp => "launch_mcp",
            Self::OpenEventBusMirror => "open_event_bus_mirror",
            Self::AssembleRouter => "assemble_router",
        }
    }
}

/// What the cli lane has already parsed for the boot lane. Plain values only:
/// the assembly crate never touches `argv` or the process environment itself.
#[derive(Default, Clone, Debug)]
pub struct CommandLineView {
    /// Command-line model override, if the flag was set.
    pub model: Option<String>,
    /// Command-line reasoning-effort override, if the flag was set.
    pub effort: Option<String>,
    /// Requested resume session, if the flag was set.
    pub session: Option<String>,
    /// Explicit config path, if the flag was set.
    pub config_path: Option<String>,
}

/// The collaborators one boot run needs, already resolved by the host lane.
#[derive(Default)]
pub struct BootInput {
    pub command_line: CommandLineView,
    pub workspace_root: String,
    pub installed_packages: Vec<InstalledPackage>,
    pub spec: RuntimeSpec,
    pub kit: Option<Arc<dyn RuntimeKitFactory>>,
    pub extension_surfaces: Option<Arc<dyn ExtensionSurfaceProvider>>,
    pub legacy_migration: Option<Arc<dyn LegacyMigrationRunner>>,
    pub legacy_listings: Option<Arc<dyn LegacyListingsMount>>,
}

/// The assembled boot outcome: the loaded/merged config, the package overlay
/// provenance, and the hub open machine the router serves.
pub struct BootOutcome {
    pub config: Config,
    pub overlay: PackageOverlay,
    pub hub_options: HubOptions,
    /// The host MCP surface the `LaunchMcp` stage bound: stable per-server
    /// proxies, the catalog gate, and the clock its refresh runs on.
    pub mcp: Arc<crate::mcp_host::McpHostAssembly>,
    /// The stage identities in the order this run executed them.
    pub recorded: Vec<&'static str>,
}

/// A probe that records the stages a boot run executes, in execution order.
#[derive(Default, Clone)]
pub struct BootProbe {
    recorded: Arc<Mutex<Vec<&'static str>>>,
}

impl BootProbe {
    /// A new empty probe.
    pub fn new() -> Self {
        Self::default()
    }

    fn record(&self, stage: BootStage) {
        self.recorded
            .lock()
            .expect("boot probe lock")
            .push(stage.as_str());
    }

    /// The recorded stage identities, in execution order.
    pub fn order(&self) -> Vec<&'static str> {
        self.recorded.lock().expect("boot probe lock").clone()
    }
}

/// Why a boot stage failed, tagged with the stage that failed.
#[derive(Debug, thiserror::Error)]
pub enum BootError {
    #[error("boot stage {stage}: {message}")]
    Stage { stage: String, message: String },
}

impl BootError {
    fn stage(stage: BootStage, message: impl Into<String>) -> Self {
        Self::Stage {
            stage: stage.as_str().to_owned(),
            message: message.into(),
        }
    }
}

/// Projects the entry `reference` resolves to onto a runtime spec: the
/// canonical ref, the model, the wire's job, its rate card, the endpoint,
/// the credential and the wallet `/balance` reads. Answers whether a source
/// resolved; a spec that already carries a model or a credential keeps it.
pub(crate) fn apply_selected_model(
    spec: &mut RuntimeSpec,
    config: &Config,
    reference: &str,
) -> bool {
    let Some(entry) = config.resolve_model(reference) else {
        return false;
    };
    let selected = entry.model.clone();
    if spec.model.trim().is_empty() {
        spec.model = selected.clone();
    }
    spec.provider_ref = format!("{}/{}", entry.name, selected);
    // The reasoning posture crosses the config→hub boundary with the
    // endpoint, or the opened client holds no ladder for a per-request depth.
    spec.effort = entry.effort.clone();
    spec.reasoning_protocol = entry.reasoning_protocol.clone();
    spec.supported_efforts = entry.supported_efforts.clone();
    let descriptor = reasonix_serve::provider_meta::descriptor_for(&entry, &selected);
    // The window machine reads the entry's declared capacity and the agent's
    // share through the same boundary the endpoint crosses (Go
    // `build.go:530-531`); an undeclared entry stays 0, not a disabled fold.
    let window = config.window_numbers(&entry);
    spec.context_window = window.context_window;
    spec.compact_ratio = window.compact_ratio;
    spec.answers = reasonix_serve::provider_meta::answers_for_kind(&entry.kind);
    spec.pricing = reasonix_serve::provider_meta::rate_card_for(&descriptor);
    if !entry.base_url.trim().is_empty() {
        spec.endpoint = entry.base_url.trim().to_owned();
    }
    if spec.api_key.trim().is_empty() {
        spec.api_key = entry.resolved_api_key.clone();
    }
    let balance_url = entry.balance_url.trim();
    if !balance_url.is_empty() {
        spec.wallet = Some(reasonix_session::hub::RuntimeWallet {
            url: balance_url.to_owned(),
            format: reasonix_serve::provider_meta::wallet_format(
                balance_url,
                &entry.balance_format,
            ),
            api_key: spec.api_key.clone(),
            display_currency: config.billing.display_currency.clone(),
        });
    }
    true
}

/// Runs the frozen boot sequence and returns the assembled hub open machine.
pub fn plan(input: BootInput, probe: &BootProbe) -> Result<BootOutcome, BootError> {
    // 1. ResolveCommandLine: validate the view the cli lane handed over.
    probe.record(BootStage::ResolveCommandLine);
    let model_override = input
        .command_line
        .model
        .as_deref()
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(str::to_owned);

    // 2. LoadConfig: the layered user/project load with the flag layer last;
    //    bad layers fall back.
    probe.record(BootStage::LoadConfig);
    let flags = reasonix_serve::boot::FlagOverrides {
        model: model_override.clone(),
        effort: input
            .command_line
            .effort
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_owned),
    };
    let mut config = reasonix_serve::boot::load_config_with_flags(
        std::path::Path::new(&input.workspace_root),
        &flags,
    )
    .map_err(|err| BootError::stage(BootStage::LoadConfig, err.to_string()))?;

    // 3. ResolveRoots: the home/state roots the store and schedule read.
    probe.record(BootStage::ResolveRoots);

    // 4. OpenSessionStore: the hub opens per-runtime stores against this root;
    //    this stage resolves and records it before any recovery runs.
    probe.record(BootStage::OpenSessionStore);

    // 5. RecoverMigrate: the one-time legacy import runs before a runtime opens.
    probe.record(BootStage::RecoverMigrate);
    if let Some(runner) = &input.legacy_migration {
        runner
            .migrate_legacy_sessions()
            .map_err(|err| BootError::stage(BootStage::RecoverMigrate, err))?;
    }

    // 6. SelectProviderModel: the command-line model overrides the configured one.
    probe.record(BootStage::SelectProviderModel);
    let mut spec = input.spec;
    if let Some(model) = model_override {
        spec.model = model;
    }
    // The resolved provider descriptor is what the runtime prices with and
    // what `/balance` reads (Go `descriptorFor` + `AgentConfig.Pricing =
    // entry.Price`). The spec's own model may be empty: the config default
    // is the model a build starts on.
    let reference = if spec.model.trim().is_empty() {
        config.default_model.clone()
    } else {
        spec.model.clone()
    };
    apply_selected_model(&mut spec, &config, &reference);

    // 7. AssembleToolRegistry: the per-run registry is assembled per open from
    //    the spec's policy inputs; this stage records them onto the spec.
    probe.record(BootStage::AssembleToolRegistry);

    // 8. OverlayInstalledPackages: merge installed package contributions onto
    //    the loaded config and keep the provenance for the preview/host reads.
    probe.record(BootStage::OverlayInstalledPackages);
    let overlay = merge_installed_packages(
        &mut config,
        &input.installed_packages,
        &input.workspace_root,
    );

    // 9. LaunchMcp: bind the host MCP surface — the stable proxies and the
    //    catalog gate — on the wall clock. Dialling the declared servers is the
    //    host boot's step: it owns the loaded config and the blocking task.
    probe.record(BootStage::LaunchMcp);
    let mcp = std::sync::Arc::new(crate::mcp_host::McpHostAssembly::new());

    // 10. OpenEventBusMirror: the kit factory mints the broadcaster and sink per
    //     runtime; the mirror replay rides the kit the host installed.
    probe.record(BootStage::OpenEventBusMirror);

    // 11. AssembleRouter: build the hub open machine the router publishes.
    probe.record(BootStage::AssembleRouter);
    let kit = input.kit.ok_or_else(|| {
        BootError::stage(BootStage::AssembleRouter, "no emit kit factory installed")
    })?;
    let hub_options = HubOptions {
        spec,
        kit,
        extension_surfaces: input.extension_surfaces,
        legacy_migration: input.legacy_migration,
        legacy_listings: input.legacy_listings,
    };

    Ok(BootOutcome {
        config,
        overlay,
        hub_options,
        mcp,
        recorded: probe.order(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use reasonix_serve::boot::PackageMcpServer;

    fn spec() -> RuntimeSpec {
        RuntimeSpec {
            endpoint: "http://127.0.0.1:1".to_owned(),
            api_key: "k".to_owned(),
            model: "configured".to_owned(),
            workspace_root: String::new(),
            ..RuntimeSpec::default()
        }
    }

    fn kit() -> Arc<dyn RuntimeKitFactory> {
        Arc::new(crate::emit::PaneKit::new(false))
    }

    #[test]
    fn the_probe_records_the_frozen_stage_order() {
        let probe = BootProbe::new();
        let base = std::env::temp_dir().join("reasonix-boot-probe");
        std::fs::create_dir_all(&base).expect("scratch base");
        let workspace = base.join("ws");
        std::fs::create_dir_all(&workspace).expect("scratch workspace");

        let outcome = plan(
            BootInput {
                workspace_root: workspace.to_string_lossy().into_owned(),
                spec: spec(),
                kit: Some(kit()),
                ..BootInput::default()
            },
            &probe,
        )
        .expect("boot plans");

        let expected: Vec<&'static str> = BootStage::ORDER.iter().map(|s| s.as_str()).collect();
        assert_eq!(outcome.recorded, expected);
        assert_eq!(probe.order(), expected);
    }

    #[test]
    fn the_launch_mcp_stage_binds_a_host_that_accepts_a_catalog_subscriber() {
        let probe = BootProbe::new();
        let base = std::env::temp_dir().join("reasonix-boot-mcp");
        std::fs::create_dir_all(&base).expect("scratch base");
        let workspace = base.join("ws");
        std::fs::create_dir_all(&workspace).expect("scratch workspace");

        let outcome = plan(
            BootInput {
                workspace_root: workspace.to_string_lossy().into_owned(),
                spec: spec(),
                kit: Some(kit()),
                ..BootInput::default()
            },
            &probe,
        )
        .expect("boot plans");

        assert!(!outcome.mcp.host().is_closed());
        let subscription = outcome
            .mcp
            .subscribe_tool_list_changes(std::sync::Arc::new(
                |_: &reasonix_ext::mcp::lifecycle::Spec,
                 _: &[reasonix_ext::mcp::catalog::CatalogTool]| {},
            ))
            .expect("the launch stage bound a live catalog gate");
        assert_eq!(
            outcome.mcp.host().gate().subscriber_count(),
            1,
            "a subscriber registered through the boot outcome reaches the host gate"
        );
        subscription.unsubscribe();
        outcome.mcp.close();
        assert!(outcome.mcp.host().is_closed());
    }

    #[test]
    fn installed_packages_overlay_into_the_loaded_config_and_delta() {
        let probe = BootProbe::new();
        let base = std::env::temp_dir().join("reasonix-boot-overlay");
        std::fs::create_dir_all(&base).expect("scratch base");
        let workspace = base.join("ws");
        std::fs::create_dir_all(&workspace).expect("scratch workspace");

        let mut servers = std::collections::BTreeMap::new();
        servers.insert(
            "memory".to_owned(),
            PackageMcpServer {
                command: "server-memory".to_owned(),
                ..PackageMcpServer::default()
            },
        );
        let package = InstalledPackage {
            name: "notes".to_owned(),
            version: "1.0.0".to_owned(),
            root: "/opt/plugins/notes".to_owned(),
            mcp_servers: servers,
            ..InstalledPackage::default()
        };

        let outcome = plan(
            BootInput {
                workspace_root: workspace.to_string_lossy().into_owned(),
                installed_packages: vec![package],
                spec: spec(),
                kit: Some(kit()),
                ..BootInput::default()
            },
            &probe,
        )
        .expect("boot plans");

        let entry = outcome
            .config
            .plugins
            .iter()
            .find(|entry| entry.name == "memory")
            .expect("overlayed package server");
        assert_eq!(
            entry.command.replace('\\', "/"),
            "/opt/plugins/notes/server-memory"
        );
        assert_eq!(outcome.overlay.mcp_owners["memory"], "notes");
        // The merged entry renders into the project delta the host previews.
        let delta = reasonix_serve::boot::reasonix_config::render_scope::render_toml_project_delta(
            &outcome.config,
        );
        assert!(delta.contains("[[plugins]]"));
        assert!(delta.contains("name = \"memory\""));
    }

    #[test]
    fn the_command_line_model_and_effort_form_the_config_flag_layer() {
        let probe = BootProbe::new();
        let base = std::env::temp_dir().join("reasonix-boot-flags");
        std::fs::create_dir_all(&base).expect("scratch base");
        let workspace = base.join("ws");
        std::fs::create_dir_all(&workspace).expect("scratch workspace");
        std::fs::write(
            workspace.join("reasonix.toml"),
            r#"default_model = "project-model"
[[providers]]
name = "boot-flag-gw"
kind = "openai"
base_url = "https://flag.example/v1"
models = ["m"]
effort = "low"
"#,
        )
        .unwrap();

        let outcome = plan(
            BootInput {
                command_line: CommandLineView {
                    model: Some("boot-flag".to_owned()),
                    effort: Some("high".to_owned()),
                    ..CommandLineView::default()
                },
                workspace_root: workspace.to_string_lossy().into_owned(),
                spec: spec(),
                kit: Some(kit()),
                ..BootInput::default()
            },
            &probe,
        )
        .expect("boot plans");

        assert_eq!(outcome.config.default_model, "boot-flag");
        let entry = outcome
            .config
            .resolve_model("boot-flag-gw/m")
            .expect("project provider reaches the load");
        assert_eq!(entry.effort, "high");
    }

    #[test]
    fn the_command_line_model_overrides_the_configured_model() {
        let probe = BootProbe::new();
        let base = std::env::temp_dir().join("reasonix-boot-model");
        std::fs::create_dir_all(&base).expect("scratch base");
        let workspace = base.join("ws");
        std::fs::create_dir_all(&workspace).expect("scratch workspace");

        let outcome = plan(
            BootInput {
                command_line: CommandLineView {
                    model: Some("cli-model".to_owned()),
                    ..CommandLineView::default()
                },
                workspace_root: workspace.to_string_lossy().into_owned(),
                spec: spec(),
                kit: Some(kit()),
                ..BootInput::default()
            },
            &probe,
        )
        .expect("boot plans");

        assert_eq!(outcome.hub_options.spec.model, "cli-model");
    }
}
