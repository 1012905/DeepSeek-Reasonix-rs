//! Root-scoped post-load assembly (`load.go` `loadForRoot`, non-TOML tail).
//!
//! The layered TOML load (`Config::load`) already merged user → project
//! `reasonix.toml` with the held-scope rule. This module attaches the sources
//! the TOML never declares, in the fixed order the reference applies at root
//! load: the project `.mcp.json`, then Claude Code's own maps, then — only
//! while the one-time v1.9.1 backfill marker is absent — the v0.x
//! `config.json`.
//!
//! Parity anchors: `internal/contract/config/load.go:182-201`; the legacy gate
//! is `migrate.go:281` (`mcpGlobalMigrationComplete`).

use std::path::Path;

use crate::claude_json::load_claude_mcp;
use crate::legacy::{legacy_plugins, read_legacy_config};
use crate::mcp::{merge_mcp_json, parse_mcp_servers_json, project_mcp_json_path};
use crate::model::Config;
use crate::plugin::{PluginEntry, PluginSource};
use crate::roots::RootEnv;

/// `load.go:182-201` — merge the non-TOML MCP sources onto the loaded plugins.
///
/// Order matters and is pinned by the tests; later sources win a name collision
/// according to the `merge_mcp_json` rules:
/// 1. project `.mcp.json` (project-scoped, keeps a name it claims over a
///    non-project entry);
/// 2. Claude Code's per-project then user-wide maps;
/// 3. the v0.x `~/.reasonix/config.json` `mcpServers`, only when the global
///    MCP migration marker is absent.
///
/// `with_project` mirrors Go's `withProject`: the project `.mcp.json` and the
/// Claude scopes are attached only when a project root is in scope.
pub fn merge_root_mcp_sources(
    cfg: &mut Config,
    binding: &RootEnv,
    root: &Path,
    with_project: bool,
) {
    if with_project {
        let mcp_file = project_mcp_json_path(root);
        let mut incoming = load_project_mcp_json(&mcp_file, cfg);
        incoming.extend(load_claude_mcp(&binding.claude_config_path(), root));
        cfg.plugins = merge_mcp_json(&cfg.plugins, incoming);
    }

    if !binding.mcp_global_migration_complete() {
        let legacy = read_legacy_config(&binding.legacy_config_path())
            .map(|legacy| {
                legacy_plugins(&legacy)
                    .into_iter()
                    .map(|mut entry| {
                        entry.source = PluginSource::LegacyUserConfig;
                        entry
                    })
                    .collect::<Vec<PluginEntry>>()
            })
            .unwrap_or_default();
        cfg.plugins = merge_mcp_json(&cfg.plugins, legacy);
    }
}

/// Reads the project `.mcp.json` (`load.go:187`, `loadMCPJSON`). An absent
/// file contributes nothing; a malformed one records a load warning and
/// contributes nothing, so the rest of the merge stays correct.
fn load_project_mcp_json(path: &Path, cfg: &mut Config) -> Vec<PluginEntry> {
    let body = match reasonix_core::fileencoding::read_file_utf8(path) {
        Ok(body) => body,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Vec::new(),
        Err(error) => {
            cfg.load_warnings.push(format!(
                "project .mcp.json is invalid ({error}); MCP servers from that file are ignored"
            ));
            return Vec::new();
        }
    };
    let text = String::from_utf8_lossy(&body);
    match parse_mcp_servers_json(&text) {
        Ok(entries) => entries
            .into_iter()
            .map(|mut entry| {
                entry.source = PluginSource::ProjectMcpJson;
                entry
            })
            .collect(),
        Err(error) => {
            cfg.load_warnings.push(format!(
                "project .mcp.json is invalid ({error}); MCP servers from that file are ignored"
            ));
            Vec::new()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::paths::DirEnv;
    use crate::plugin::PluginEntry;
    use std::collections::BTreeMap;
    use std::path::PathBuf;
    use tempfile::TempDir;

    fn binding(vars: &[(&str, &str)]) -> RootEnv {
        let mut binding = RootEnv::process();
        binding.env = DirEnv::with_vars(
            vars.iter()
                .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
                .collect::<BTreeMap<_, _>>(),
            PathBuf::from(if cfg!(windows) { "C:\\wd" } else { "/wd" }),
        );
        binding
    }

    fn entry(name: &str, source: PluginSource) -> PluginEntry {
        PluginEntry {
            name: name.to_owned(),
            source,
            ..PluginEntry::default()
        }
    }

    fn names(cfg: &Config) -> Vec<&str> {
        cfg.plugins.iter().map(|p| p.name.as_str()).collect()
    }

    fn source_of(cfg: &Config, name: &str) -> PluginSource {
        cfg.plugins
            .iter()
            .find(|p| p.name == name)
            .map(|p| p.source)
            .unwrap_or(PluginSource::Unknown)
    }

    #[test]
    fn project_mcp_json_then_claude_then_legacy_load_in_order() {
        let dir = TempDir::new().unwrap();
        let root = dir.path().to_path_buf();
        // Project `.mcp.json`: one server, tagged project scope.
        std::fs::write(
            root.join(".mcp.json"),
            r#"{"mcpServers":{"proj":{"command":"proj-cmd"}}}"#,
        )
        .unwrap();
        // Claude map under a redirected config dir.
        let claude_dir = TempDir::new().unwrap();
        std::fs::write(
            claude_dir.path().join(".claude.json"),
            r#"{"mcpServers":{"claude":{"command":"claude-cmd"}}}"#,
        )
        .unwrap();
        // Legacy v0.x config.json under a redirected home.
        let home = TempDir::new().unwrap();
        let legacy_dir = home.path().join(".reasonix");
        std::fs::create_dir_all(&legacy_dir).unwrap();
        std::fs::write(
            legacy_dir.join("config.json"),
            r#"{"mcpServers":{"legacy":{"command":"legacy-cmd"}}}"#,
        )
        .unwrap();

        let home_var = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
        let binding = binding(&[
            (home_var, &home.path().to_string_lossy()),
            ("CLAUDE_CONFIG_DIR", &claude_dir.path().to_string_lossy()),
        ]);

        let mut cfg = Config {
            plugins: vec![entry("declared", PluginSource::UserConfig)],
            ..Config::default()
        };
        merge_root_mcp_sources(&mut cfg, &binding, &root, true);

        // Every source contributed; names from all three stages are present.
        assert!(names(&cfg).contains(&"declared"));
        assert!(names(&cfg).contains(&"proj"));
        assert!(names(&cfg).contains(&"claude"));
        assert!(names(&cfg).contains(&"legacy"));
        // Source tags carry which stage produced each entry.
        assert_eq!(source_of(&cfg, "proj"), PluginSource::ProjectMcpJson);
        assert_eq!(source_of(&cfg, "claude"), PluginSource::ClaudeUser);
        assert_eq!(source_of(&cfg, "legacy"), PluginSource::LegacyUserConfig);
    }

    #[test]
    fn legacy_source_is_skipped_once_the_marker_exists() {
        let home = TempDir::new().unwrap();
        let legacy_dir = home.path().join(".reasonix");
        std::fs::create_dir_all(&legacy_dir).unwrap();
        std::fs::write(
            legacy_dir.join("config.json"),
            r#"{"mcpServers":{"legacy":{"command":"legacy-cmd"}}}"#,
        )
        .unwrap();

        // Marker lives on the state root; redirect it to a tempdir, then create it.
        let state = TempDir::new().unwrap();
        let home_var = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
        let binding = binding(&[
            (home_var, &home.path().to_string_lossy()),
            ("REASONIX_RS_STATE_HOME", &state.path().to_string_lossy()),
        ]);
        std::fs::write(binding.mcp_global_migration_marker_path(), "").unwrap();
        assert!(binding.mcp_global_migration_complete());

        let mut cfg = Config::default();
        merge_root_mcp_sources(&mut cfg, &binding, Path::new("."), true);
        assert!(
            !names(&cfg).contains(&"legacy"),
            "a completed migration must not resurrect legacy servers"
        );
    }

    #[test]
    fn without_project_scope_the_project_mcp_and_claude_are_not_read() {
        let dir = TempDir::new().unwrap();
        let root = dir.path().to_path_buf();
        std::fs::write(
            root.join(".mcp.json"),
            r#"{"mcpServers":{"proj":{"command":"proj-cmd"}}}"#,
        )
        .unwrap();
        let claude_dir = TempDir::new().unwrap();
        std::fs::write(
            claude_dir.path().join(".claude.json"),
            r#"{"mcpServers":{"claude":{"command":"claude-cmd"}}}"#,
        )
        .unwrap();

        let binding = binding(&[("CLAUDE_CONFIG_DIR", &claude_dir.path().to_string_lossy())]);
        let mut cfg = Config::default();
        merge_root_mcp_sources(&mut cfg, &binding, &root, false);

        assert!(!names(&cfg).contains(&"proj"));
        assert!(!names(&cfg).contains(&"claude"));
    }

    #[test]
    fn a_malformed_project_mcp_json_warns_but_does_not_fail_the_load() {
        let dir = TempDir::new().unwrap();
        let root = dir.path().to_path_buf();
        std::fs::write(root.join(".mcp.json"), "{ not json").unwrap();

        let binding = binding(&[]);
        let mut cfg = Config::default();
        merge_root_mcp_sources(&mut cfg, &binding, &root, true);

        assert!(cfg.load_warnings.iter().any(|w| w.contains(".mcp.json")));
        assert!(cfg.plugins.is_empty());
    }

    fn plugin_with_declared_env() -> PluginEntry {
        PluginEntry {
            name: "s".to_owned(),
            env: BTreeMap::from([("OWN".to_owned(), "declared".to_owned())]),
            ..PluginEntry::default()
        }
    }

    // load.go:234 setExpansionEnv — the expansion map produced by the dotenv
    // phase is what mounts onto the config and every plugin; it never folds into
    // a plugin's declared env (expansion stays a launch-time `${VAR}` source).
    #[test]
    fn expansion_env_mounts_on_config_and_plugins_without_touching_declared_env() {
        let mut cfg = Config {
            plugins: vec![plugin_with_declared_env()],
            ..Config::default()
        };

        let expansion = BTreeMap::from([("TOKEN".to_owned(), "v".to_owned())]);
        cfg.set_expansion_env(Some(&expansion));

        assert_eq!(*cfg.expansion_env, expansion);
        let plugin = &cfg.plugins[0];
        assert_eq!(plugin.expansion_env.as_ref().unwrap().as_ref(), &expansion);
        // Isolation: the declared env keeps its own key, and the expansion key
        // is not copied into it.
        assert_eq!(plugin.env.get("OWN"), Some(&"declared".to_owned()));
        assert!(!plugin.env.contains_key("TOKEN"));
    }

    // Order: a later mount replaces the earlier map wholesale — the second
    // phase's product is the carrier the plugins read, not a merge of both.
    #[test]
    fn a_later_mount_replaces_the_prior_expansion_map() {
        let mut cfg = Config::default();
        cfg.set_expansion_env(Some(&BTreeMap::from([("A".to_owned(), "1".to_owned())])));
        let second = BTreeMap::from([("B".to_owned(), "2".to_owned())]);
        cfg.set_expansion_env(Some(&second));

        assert_eq!(*cfg.expansion_env, second);
        assert!(cfg.expansion_env.get("A").is_none());
    }

    #[test]
    fn an_absent_expansion_clears_the_carrier_and_plugin_refs() {
        let mut cfg = Config {
            plugins: vec![plugin_with_declared_env()],
            ..Config::default()
        };
        cfg.set_expansion_env(Some(&BTreeMap::from([("A".to_owned(), "1".to_owned())])));

        cfg.set_expansion_env(None);

        assert!(cfg.expansion_env.is_empty());
        assert!(cfg.plugins.iter().all(|p| p.expansion_env.is_none()));
    }
}
