//! The workspace MCP backfill at profile assembly (CLI-050).
//!
//! Parity target: `internal/frontend/cli/cli.go:200-206`
//! `migrateMCPConfigForCLIWorkspace`, called from the profile setup before
//! `boot.Build`. A project root that carried MCP servers before the
//! user-global config existed gets them lifted once; the config migration's
//! marker under the state root keeps every later launch from scanning again.
//!
//! The executor and its idempotency live in
//! `reasonix_config::migration::migrate_mcp_to_user_config_on_upgrade`; this
//! module is the profile-assembly call site plus the binding seam tests drive.

use std::path::Path;

use reasonix_serve::boot::reasonix_config::RootEnv;
use reasonix_serve::boot::reasonix_config::migration::{
    McpGlobalMigrationResult, migrate_mcp_to_user_config_on_upgrade,
};

/// Runs the one-time backfill for one workspace root against a stated binding.
///
/// `Ok(None)` means there was nothing to do: the marker already recorded a
/// completed scan, or every source was empty. Errors are reported by the
/// caller as a warning; a failed backfill never blocks the boot.
pub fn backfill_workspace_mcp(
    binding: &RootEnv,
    workspace_root: &Path,
) -> Result<Option<McpGlobalMigrationResult>, String> {
    let root = workspace_root.to_string_lossy();
    let root = root.trim();
    let roots: Vec<String> = if root.is_empty() {
        Vec::new()
    } else {
        vec![root.to_owned()]
    };
    migrate_mcp_to_user_config_on_upgrade(binding, &roots).map_err(|error| error.to_string())
}

/// The production call site: the process binding and the launch cwd, exactly
/// as the reference uses `processRoots()` and `os.Getwd()`.
pub fn backfill_workspace_mcp_for_cwd(
    cwd: &Path,
) -> Result<Option<McpGlobalMigrationResult>, String> {
    backfill_workspace_mcp(&RootEnv::process(), cwd)
}

#[cfg(test)]
mod tests {
    use super::*;
    use reasonix_serve::boot::reasonix_config::{Config, paths::DirEnv};
    use std::collections::BTreeMap;
    use std::path::PathBuf;

    /// A non-pinned binding whose home, config and cache all stay under one
    /// disposable directory, so the legacy chain, the marker and the edit
    /// lock never touch the real profile.
    fn scratch(name: &str) -> (RootEnv, PathBuf) {
        let base = std::env::temp_dir().join(format!(
            "reasonix-workspace-mcp-backfill-{}-{name}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&base);
        let home = base.join("home");
        let config = base.join("config");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&config).unwrap();
        let mut vars = BTreeMap::new();
        #[cfg(windows)]
        {
            vars.insert(
                "USERPROFILE".to_owned(),
                home.to_string_lossy().into_owned(),
            );
            vars.insert("APPDATA".to_owned(), config.to_string_lossy().into_owned());
            vars.insert(
                "LOCALAPPDATA".to_owned(),
                config.join("cache").to_string_lossy().into_owned(),
            );
        }
        #[cfg(not(windows))]
        {
            vars.insert("HOME".to_owned(), home.to_string_lossy().into_owned());
            vars.insert(
                "XDG_CONFIG_HOME".to_owned(),
                config.to_string_lossy().into_owned(),
            );
            vars.insert(
                "XDG_CACHE_HOME".to_owned(),
                config.join("cache").to_string_lossy().into_owned(),
            );
        }
        let binding = RootEnv {
            env: DirEnv::with_vars(vars, home.clone()),
            stated_home: PathBuf::new(),
            configured: Vec::new(),
        };
        (binding, base)
    }

    fn plugin_names(binding: &RootEnv) -> Vec<String> {
        Config::load(&[binding.user_config_path()])
            .expect("user config loads")
            .plugins
            .into_iter()
            .map(|plugin| plugin.name)
            .collect()
    }

    #[test]
    fn the_boot_backfill_lifts_a_project_server_into_the_user_config_once() {
        let (binding, base) = scratch("once");
        let workspace = base.join("workspace");
        std::fs::create_dir_all(&workspace).unwrap();
        std::fs::write(
            workspace.join("reasonix.toml"),
            "[[plugins]]\nname = \"legacy-srv\"\ncommand = \"npx legacy\"\n",
        )
        .unwrap();

        let first = backfill_workspace_mcp(&binding, &workspace)
            .expect("the first profile assembly backfills")
            .expect("the project server is lifted");
        assert_eq!(first.added, 1);
        assert_eq!(first.sources, 1);
        assert_eq!(plugin_names(&binding), vec!["legacy-srv".to_owned()]);
        assert!(binding.mcp_global_migration_marker_path().exists());

        // The marker makes a second profile assembly a no-op: no duplicate
        // entry and no second scan.
        let second = backfill_workspace_mcp(&binding, &workspace)
            .expect("the second profile assembly does not fail");
        assert!(second.is_none(), "the marker short-circuits the rescan");
        assert_eq!(
            plugin_names(&binding),
            vec!["legacy-srv".to_owned()],
            "the same server is never appended twice"
        );
    }

    #[test]
    fn the_marker_is_shared_by_every_workspace_after_the_first_scan() {
        let (binding, base) = scratch("shared-marker");
        let first_root = base.join("first");
        let second_root = base.join("second");
        for (root, name) in [(&first_root, "one-srv"), (&second_root, "two-srv")] {
            std::fs::create_dir_all(root).unwrap();
            std::fs::write(
                root.join("reasonix.toml"),
                format!("[[plugins]]\nname = \"{name}\"\ncommand = \"npx {name}\"\n"),
            )
            .unwrap();
        }

        let first = backfill_workspace_mcp(&binding, &first_root)
            .expect("first root backfills")
            .expect("the first root had a server");
        assert_eq!(first.added, 1);

        let second =
            backfill_workspace_mcp(&binding, &second_root).expect("second root is a no-op");
        assert!(
            second.is_none(),
            "the completed marker covers every later workspace"
        );
        assert_eq!(
            plugin_names(&binding),
            vec!["one-srv".to_owned()],
            "a later workspace never re-opens the one-time scan"
        );
    }

    #[test]
    fn an_empty_workspace_root_still_lifts_the_legacy_json_source() {
        let (binding, _base) = scratch("legacy-only");
        let legacy = binding.legacy_config_path();
        assert!(
            !legacy.as_os_str().is_empty(),
            "the stated home keeps a legacy config path"
        );
        std::fs::create_dir_all(legacy.parent().unwrap()).unwrap();
        std::fs::write(
            &legacy,
            "{\"mcpServers\":{\"legacy-json-srv\":{\"command\":\"npx\",\"args\":[\"old\"]}}}",
        )
        .unwrap();

        let result = backfill_workspace_mcp(&binding, Path::new(""))
            .expect("an empty workspace root is a supported call")
            .expect("the legacy source had a server");
        assert_eq!(result.added, 1);
        assert_eq!(plugin_names(&binding), vec!["legacy-json-srv".to_owned()]);
    }
}
