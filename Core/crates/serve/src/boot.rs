//! The configuration the desktop host's boot reads, reached through this
//! frontend because the composition root reaches config only through
//! frontend crates (ADR-0001 key choice 3).

use std::path::{Path, PathBuf};

pub use reasonix_config::{self, Config, ConfigError, auto_workspace_dir, user_config_path};
// Installed-plugin package overlay, reached through this frontend like the
// rest of configuration so the composition root keeps one dependency direction.
pub use reasonix_config::plugin_packages::{
    self as plugin_packages, InstalledPackage, PackageMcpServer, PackageOverlay,
    merge_installed_packages,
};
// The installed-state read and the disk-to-config package mapping, reached
// through this frontend like the rest of configuration.
pub use reasonix_config::plugin_install::{
    self as plugin_install, InstallStateError, InstalledPackageSet, InstalledPluginEntry,
    InstalledState, load_installed_packages, load_installed_state,
    overlay_installed_packages_for_root,
};
// Boot-lane legacy session migration and the background legacy-listings mount,
// re-exported for the assembly boot orchestrator.
/// The language the kernel speaks, reached through this frontend like
/// configuration so the composition root keeps one dependency direction.
pub use reasonix_core::i18n;
pub use reasonix_state::sessionstore::legacy_listings::{LegacyListings, acquire_legacy_listings};
pub use reasonix_state::sessionstore::legacy_migration::{
    migrate_legacy_sessions, migrate_legacy_sessions_from_config_dir,
};

pub use reasonix_config::FlagOverrides;
pub use reasonix_config::root_load::LoadForRootOptions;

/// Go `config.Load()`: the whole `loadForRoot` pipeline — user and project
/// layers (bad TOML is a warning and the user layer falls back to the last
/// known good snapshot), dotenv expansion, the non-TOML MCP sources, the edit
/// normalizers, bring-forward, and provider credential resolution.
pub fn load_config(cwd: &Path) -> Result<Config, ConfigError> {
    load_config_with_flags(cwd, &FlagOverrides::default())
}

/// The boot load with the flag layer applied last (CONFIG-001): the caller's
/// command-line values outrank the user and project files.
pub fn load_config_with_flags(cwd: &Path, flags: &FlagOverrides) -> Result<Config, ConfigError> {
    // Arming writes process-wide globals, so tests that load a config have to
    // take turns with the ones that assert on the armed value. The lock is
    // test-only: production loads run on one boot thread and hold no lock.
    #[cfg(test)]
    let _serial = test_env_lock();
    let binding = reasonix_config::RootEnv::process();
    let config = reasonix_config::root_load::load_for_root_with_flags(
        &binding,
        cwd,
        LoadForRootOptions::default(),
        flags,
    );
    arm_secrets(&config);
    Ok(config)
}

/// Runs the one-time user-config upgrades before any load (`config-upgrade`
/// boot phase): the 3..6 version ladder, the shipped desktop posture release,
/// and the provider-key ledger reconciliation. A failure is a warning the
/// caller logs, never a boot stopper — the load itself stays tolerant.
pub fn upgrade_user_config() -> Result<bool, reasonix_config::pricing::UpgradeError> {
    let binding = reasonix_config::RootEnv::process();
    reasonix_config::apply_user_config_upgrades_on_startup(&binding, &binding.user_config_path())
}

/// Arms the [secrets] globals and the credential-name registry from the loaded
/// config. [secrets] is user-global, so arming package globals right after the
/// load — before any subprocess can spawn — is correct for every concurrent
/// workspace (Go build.go:229-232 arms the same globals).
pub fn arm_secrets(config: &Config) {
    reasonix_tools::builtin::set_protect_sensitive_files(config.secrets.protect_sensitive_files);
    reasonix_core::secrets::set_filter_subprocess_env(config.secrets.filter_subprocess_env);
    let binding = reasonix_config::RootEnv::process();
    reasonix_core::secrets::register_credential_env_keys(&config.credential_env_names(&binding));
}

/// The test-only lock that serializes every serve test touching the armed
/// secrets global: `load_config` writes it, and the assertion test below reads
/// it. Poisoning is ignored — a panicking test must not wedge the others.
#[cfg(test)]
pub(crate) fn test_env_lock() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    LOCK.lock().unwrap_or_else(|poison| poison.into_inner())
}

/// How long a desktop approval or ask prompt blocks. The reference leaves the
/// value to each frontend's `boot.Options`; until the desktop transport supplies
/// one, a day bounds a walked-away user without wedging the runtime.
pub const APPROVAL_PROMPT_TIMEOUT: std::time::Duration =
    std::time::Duration::from_secs(24 * 60 * 60);

/// The desktop runtime always exposes an interactive approval surface (Go:
/// publish-time `EnableInteractiveApproval`). An unnamed posture defaults to
/// Ask because this build has no confining OS sandbox to justify Auto.
pub fn runtime_approval(config: &Config) -> reasonix_agent::approval::ApprovalConfig {
    let mode = config.desktop_default_tool_approval_mode().unwrap_or("ask");
    reasonix_agent::approval::ApprovalConfig {
        mode,
        timeout: APPROVAL_PROMPT_TIMEOUT,
    }
}

/// Go `config.ReasonixHomeDir()`, re-exported for the host's `-instance-id`
/// mode: the data home the root chain resolves, empty when none can be.
pub fn reasonix_home_dir() -> PathBuf {
    reasonix_config::reasonix_home_dir()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn scratch(name: &str) -> tempfile::TempDir {
        let base = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../..")
            .join("target")
            .join("test-tmp");
        fs::create_dir_all(&base).expect("create test-tmp base");
        tempfile::Builder::new()
            .prefix(name)
            .tempdir_in(&base)
            .expect("create boot test temp dir")
    }

    // [secrets] arms the boot globals (Go build.go:229-230): each loaded value
    // reaches the global the consumers read, default off.
    #[test]
    fn a_configured_secrets_toggle_arms_the_read_denylists() {
        let _serial = test_env_lock();
        reasonix_tools::builtin::set_protect_sensitive_files(false);
        reasonix_core::secrets::set_filter_subprocess_env(false);
        arm_secrets(&Config {
            secrets: reasonix_config::SecretsSection {
                filter_subprocess_env: true,
                protect_sensitive_files: true,
            },
            ..Config::default()
        });
        assert!(reasonix_tools::builtin::protect_sensitive_files());
        assert!(reasonix_core::secrets::filter_subprocess_env());
        arm_secrets(&Config::default());
        assert!(!reasonix_tools::builtin::protect_sensitive_files());
        assert!(!reasonix_core::secrets::filter_subprocess_env());
    }

    // M-2: two coexisting project files must read the root one only — the
    // project layer is a fallback chain, not a merge (config.md §12.6).
    #[test]
    fn coexisting_project_files_read_the_root_one_only() {
        let cwd = scratch(".bootboth");
        fs::write(
            cwd.path().join("reasonix.toml"),
            "language = \"root-marker\"\n",
        )
        .unwrap();
        fs::create_dir_all(cwd.path().join(".reasonix-rs")).unwrap();
        fs::write(
            cwd.path().join(".reasonix-rs").join("reasonix.toml"),
            "language = \"nested-marker\"\n",
        )
        .unwrap();
        let config = load_config(cwd.path()).unwrap();
        assert_eq!(config.language, "root-marker");
    }

    #[test]
    fn a_missing_root_falls_back_to_the_nested_file() {
        let cwd = scratch(".bootnested");
        fs::create_dir_all(cwd.path().join(".reasonix-rs")).unwrap();
        fs::write(
            cwd.path().join(".reasonix-rs").join("reasonix.toml"),
            "language = \"nested-marker\"\n",
        )
        .unwrap();
        let config = load_config(cwd.path()).unwrap();
        assert_eq!(config.language, "nested-marker");
    }

    // Boot reaches the full `loadForRoot` pipeline, not only the layered TOML
    // read: the project `.mcp.json` merge (load.go:187) happens at boot.
    #[test]
    fn boot_reads_the_project_mcp_sources() {
        let cwd = scratch(".bootmcp");
        fs::write(
            cwd.path().join(".mcp.json"),
            r#"{"mcpServers":{"bootproj":{"command":"boot-cmd"}}}"#,
        )
        .unwrap();
        let config = load_config(cwd.path()).unwrap();
        let plugin = config
            .plugins
            .iter()
            .find(|plugin| plugin.name == "bootproj")
            .expect("project MCP server reaches boot");
        assert_eq!(
            plugin.source,
            reasonix_config::plugin::PluginSource::ProjectMcpJson
        );
        assert_eq!(plugin.command, "boot-cmd");
    }

    // The edit normalizers run inside the boot load (load.go:203-208): a
    // retired multi-threshold value is filled with the built-in ratio.
    #[test]
    fn boot_runs_the_load_for_root_normalizers() {
        let cwd = scratch(".bootnormalize");
        fs::write(
            cwd.path().join("reasonix.toml"),
            "[agent]\ncompact_ratio = 0.0\n",
        )
        .unwrap();
        let config = load_config(cwd.path()).unwrap();
        assert_eq!(config.agent.compact_ratio, 0.90);
    }

    #[test]
    fn a_flag_model_outranks_the_project_file_at_boot() {
        let cwd = scratch(".bootflagmodel");
        fs::write(
            cwd.path().join("reasonix.toml"),
            "default_model = \"project-model\"\n",
        )
        .unwrap();
        let flags = FlagOverrides {
            model: Some("flag-model".to_owned()),
            ..FlagOverrides::default()
        };

        let config = load_config_with_flags(cwd.path(), &flags).unwrap();
        assert_eq!(config.default_model, "flag-model");
        // The same project file wins when no flag carries a value.
        let plain = load_config(cwd.path()).unwrap();
        assert_eq!(plain.default_model, "project-model");
    }

    #[test]
    fn a_flag_effort_reaches_the_boot_resolution() {
        let cwd = scratch(".bootflag-effort");
        fs::write(
            cwd.path().join("reasonix.toml"),
            r#"[[providers]]
name = "boot-flag-gw"
kind = "openai"
base_url = "https://flag.example/v1"
models = ["m"]
effort = "low"
"#,
        )
        .unwrap();
        let flags = FlagOverrides {
            effort: Some("high".to_owned()),
            ..FlagOverrides::default()
        };

        let config = load_config_with_flags(cwd.path(), &flags).unwrap();
        let entry = config
            .resolve_model("boot-flag-gw/m")
            .expect("project provider reaches boot");
        assert_eq!(entry.effort, "high");
    }

    #[test]
    fn desktop_runtime_keeps_an_interactive_approval_posture() {
        for (raw, want) in [
            ("", "ask"),
            ("workspace-write", "ask"),
            ("ask", "ask"),
            ("auto", "auto"),
            ("danger-full-access", "yolo"),
            ("future-mode", "ask"),
        ] {
            let mut config = Config::default();
            config.desktop.default_tool_approval_mode = raw.to_owned();
            let approval = runtime_approval(&config);
            assert_eq!(approval.mode, want, "posture = {raw:?}");
        }
    }

    #[test]
    fn neither_file_present_loads_with_no_project_layer() {
        let cwd = scratch(".bootnone");
        let config = load_config(cwd.path()).unwrap();
        // Whatever the user layer holds, no project marker can appear.
        assert_ne!(config.language, "root-marker");
        assert_ne!(config.language, "nested-marker");
    }
}
