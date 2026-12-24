//! Root-scoped load (`load.go` `loadForRoot`): the ordered pipeline from the
//! dotenv expansion through the layered TOML read, the non-TOML MCP sources,
//! the edit normalizers, the forward pass and provider credential resolution.
//!
//! Parity anchors: `internal/contract/config/load.go:73-215`; the legacy gate
//! is `migrate.go:281` (`mcpGlobalMigrationComplete`).

use std::collections::BTreeMap;
use std::path::Path;

use crate::claude_json::load_claude_mcp;
use crate::credential_resolve::{CredentialResolver, resolve_provider_credentials};
use crate::edit_load::{
    bring_config_forward, normalize_legacy_effort, normalize_plugin_command_lines,
    normalize_retired_multi_threshold_compaction,
};
use crate::legacy::{legacy_plugins, read_legacy_config};
use crate::lkg::{LkgSource, load_last_known_good_user_config, recover_user_config};
use crate::load::{LayerOutcome, apply_merged_lists, decode_layer};
use crate::mcp::{
    merge_mcp_json, parse_mcp_servers_json, project_config_path, project_mcp_json_path,
};
use crate::model::{Config, SystemPromptFileSource};
use crate::plugin::{PluginEntry, PluginSource};
use crate::pricing::normalize_retired_auto_plan;
use crate::roots::{RootEnv, RootId};

/// Flags `loadForRoot` takes (load.go:73): whether a project root is in scope,
/// and whether the read is the on-disk migration pass.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LoadForRootOptions {
    pub with_project: bool,
    /// `migrateOnDisk` selects the runtime snapshot reader (normalizing while
    /// reading) instead of the plain one. This build's delta decode is the one
    /// reader; the flag is carried so a caller states its intent and the
    /// pipeline stays the reference's.
    pub migrate_on_disk: bool,
}

impl Default for LoadForRootOptions {
    fn default() -> Self {
        Self {
            with_project: true,
            migrate_on_disk: false,
        }
    }
}

/// `loadForRoot` (load.go:73-215): the whole root load, in order — dotenv
/// expansion, built-in defaults, the user layer with last-known-good recovery,
/// the project layer, the list/access re-merges, the held-scope narrowing, the
/// non-TOML MCP sources, the edit normalizers, bring-forward, the project
/// default-model restore, and provider credential resolution.
///
/// A bad TOML layer is a warning, never a load failure: the user file falls
/// back to the last verified snapshot then built-in defaults and is never
/// rewritten; a project file is dropped for this workspace.
pub fn load_for_root(binding: &RootEnv, root: &Path, options: LoadForRootOptions) -> Config {
    load_for_root_with_flags(
        binding,
        root,
        options,
        &crate::flags::FlagOverrides::default(),
    )
}

/// `LoadForRootReadOnly` (load.go:69): the merged per-root view with the on-disk
/// legacy pass skipped, so the read writes no file.
pub fn load_for_root_read_only(binding: &RootEnv, root: &Path) -> Config {
    load_for_root(
        binding,
        root,
        LoadForRootOptions {
            with_project: true,
            migrate_on_disk: false,
        },
    )
}

/// The same root load with the flag layer applied last (CONFIG-001): every
/// command-line value outranks what the user and project files resolved.
pub fn load_for_root_with_flags(
    binding: &RootEnv,
    root: &Path,
    options: LoadForRootOptions,
    flags: &crate::flags::FlagOverrides,
) -> Config {
    let credentials_path = binding.user_credentials_path();
    let expansion: BTreeMap<String, String> = if options.with_project {
        crate::dotenv::project_dot_env_for_expansion(root, &credentials_path)
    } else {
        BTreeMap::new()
    };
    let mut config = Config::builtin_defaults();
    config.credentials_store = binding.credentials_store_mode();
    config.set_expansion_env(Some(&expansion));

    // 7. The user access path is resolved (and confined) before any read; a
    // failure is reported by `decode_layer` without touching the file.
    let user = binding.user_config_load_path();
    let mut sources: Vec<(crate::merge::EntrySource, crate::merge::DeclaredLists)> = Vec::new();
    let mut user_decoded = true;
    let mut user_default_explicit = false;
    let mut user_default_model = config.default_model.clone();
    if !user.as_os_str().is_empty() {
        match decode_layer(&user, true) {
            LayerOutcome::Missing => {}
            LayerOutcome::Invalid(reason) => {
                user_decoded = false;
                recover_without_parse_error(binding, &mut config, &user, &reason, &expansion);
            }
            LayerOutcome::Decoded(text) => {
                match toml::from_str::<crate::delta::LayerDelta>(&text) {
                    Ok(delta) => {
                        delta.apply(&mut config, false);
                        user_default_explicit = delta.default_model.is_some();
                        user_default_model = config.default_model.clone();
                        if delta
                            .agent
                            .as_ref()
                            .and_then(|agent| agent.system_prompt_file.as_deref())
                            .is_some_and(|value| !value.is_empty())
                        {
                            config.system_prompt_file_source = SystemPromptFileSource::User;
                        }
                        sources.push((
                            crate::merge::EntrySource::for_layer(0),
                            crate::merge::DeclaredLists::from_delta(&delta),
                        ));
                    }
                    Err(error) => {
                        user_decoded = false;
                        let recovery = recover_user_config(binding, &user, &error);
                        let what = match recovery.source {
                            LkgSource::Snapshot => "the last known good config",
                            LkgSource::Defaults => "built-in defaults",
                        };
                        config = recovery.cfg;
                        config.set_expansion_env(Some(&expansion));
                        config.credentials_store = binding.credentials_store_mode();
                        config.load_warnings.push(format!(
                            "user config {} is invalid ({error}); using {what} in memory without modifying the original file",
                            user.display()
                        ));
                    }
                }
            }
        }
    }
    // A last-known-good recovery is still trusted user configuration even
    // though the broken source file cannot provide usable TOML metadata.
    if config.system_prompt_file_source == SystemPromptFileSource::Unknown
        && !config.agent.system_prompt_file.is_empty()
    {
        config.system_prompt_file_source = SystemPromptFileSource::User;
    }
    let held_user_default_model = if user_decoded {
        user_default_model
    } else {
        config.default_model.clone()
    };

    // 8/13. The project layer is one file; its access path is resolved before
    // the read, and a failure is a warning that leaves the user values in force.
    let project = project_config_path(root);
    if options.with_project {
        match decode_layer(&project, false) {
            LayerOutcome::Missing => {}
            LayerOutcome::Invalid(reason) => {
                config.load_warnings.push(format!(
                    "project config {} is invalid ({reason}); ignored for this workspace",
                    project.display()
                ));
            }
            LayerOutcome::Decoded(text) => {
                match toml::from_str::<crate::delta::LayerDelta>(&text) {
                    Ok(delta) => {
                        delta.apply(&mut config, true);
                        sources.push((
                            crate::merge::EntrySource::for_layer(1),
                            crate::merge::DeclaredLists::from_delta(&delta),
                        ));
                    }
                    Err(error) => config.load_warnings.push(format!(
                        "project config {} is invalid ({error}); ignored for this workspace",
                        project.display()
                    )),
                }
            }
        }
    }

    // 15/16/17. `[[providers]]`, `[[plugins]]` and `desktop.provider_access`
    // are re-merged by name across the sources that decoded. A broken user
    // file keeps the snapshot's lists, as the reference's failed merge does.
    if user_decoded {
        apply_merged_lists(&mut config, &sources);
    }

    // 18/19. Claude Code's `.mcp.json` (project) then user-wide maps, then the
    // v0.x `config.json` while the migration marker is absent.
    merge_root_mcp_sources(&mut config, binding, root, options.with_project);

    // 20. Installed extension packages are overlaid by the composition root's
    // own overlay stage (it owns the installer's package list).
    // 21-25. The edit normalizers and the forward pass.
    normalize_plugin_command_lines(&mut config);
    normalize_legacy_effort(&mut config);
    config.normalize_legacy_step_limits();
    normalize_retired_auto_plan(&mut config);
    normalize_retired_multi_threshold_compaction(&mut config);
    bring_config_forward(&mut config);

    // 26. Only a user file that explicitly stated `default_model` may restore it.
    if user_default_explicit {
        config.restore_unresolvable_project_default_model(&held_user_default_model);
    }

    // 27/28. Project layers cannot move these; re-state the user's values.
    config.credentials_store = binding.credentials_store_mode();
    config.set_expansion_env(Some(&expansion));

    // 29. Provider credentials resolve last, against the project root (not the
    // auto workspace): a workspace `.env` belongs to this root.
    let store = if credentials_path.as_os_str().is_empty() {
        None
    } else {
        Some(credentials_path)
    };
    let home = binding.dir(RootId::Home);
    let home_env = if home.as_os_str().is_empty() {
        None
    } else {
        Some(home)
    };
    let resolver = CredentialResolver::new(store, root, home_env.as_deref());
    resolve_provider_credentials(&mut config, &resolver);

    // 30. The flag layer is last: no file may outrank a command-line value.
    config.apply_flags(flags);
    config
}

/// The non-parse half of the bad-user branch: the file could not be resolved or
/// read. The snapshot is still preferred over defaults, and no parse identity is
/// attached because no parse happened.
fn recover_without_parse_error(
    binding: &RootEnv,
    config: &mut Config,
    path: &Path,
    reason: &str,
    expansion: &BTreeMap<String, String>,
) {
    let mut snapshot = Config::builtin_defaults();
    snapshot.set_expansion_env(Some(expansion));
    snapshot.credentials_store = binding.credentials_store_mode();
    if load_last_known_good_user_config(&mut snapshot, binding).is_ok() {
        *config = snapshot;
        config.load_warnings.push(format!(
            "user config {} is invalid ({reason}); using the last known good config in memory without modifying the original file",
            path.display()
        ));
        return;
    }
    config.load_warnings.push(format!(
        "user config {} is invalid ({reason}); using built-in defaults in memory without modifying the original file",
        path.display()
    ));
}

/// `loadForRoot` steps 18-19 — merge the non-TOML MCP sources onto the loaded
/// plugins.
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
    use crate::sandbox::PermissionLists;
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
        std::fs::write(root.join(".mcp.json"), "not json").unwrap();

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

    /// A binding pinned to temp home/state, and a Claude dir that cannot see
    /// the real user's `.claude.json`.
    fn root_binding(home: &Path, state: &Path, claude: &Path) -> RootEnv {
        root_binding_env(home, state, claude, &[])
    }

    fn root_binding_env(
        home: &Path,
        state: &Path,
        claude: &Path,
        extra: &[(&str, &str)],
    ) -> RootEnv {
        let mut vars = BTreeMap::new();
        vars.insert(
            "REASONIX_RS_HOME".to_owned(),
            home.to_string_lossy().into_owned(),
        );
        vars.insert(
            "REASONIX_RS_STATE_HOME".to_owned(),
            state.to_string_lossy().into_owned(),
        );
        vars.insert(
            "CLAUDE_CONFIG_DIR".to_owned(),
            claude.to_string_lossy().into_owned(),
        );
        for (key, value) in extra {
            vars.insert((*key).to_owned(), (*value).to_owned());
        }
        RootEnv {
            env: DirEnv::with_vars(vars, home.to_path_buf()),
            stated_home: PathBuf::new(),
            configured: Vec::new(),
        }
    }

    struct Fixture {
        _dir: TempDir,
        home: PathBuf,
        state: PathBuf,
        claude: PathBuf,
        root: PathBuf,
    }

    fn fixture() -> Fixture {
        let dir = TempDir::new().unwrap();
        let home = dir.path().join("home");
        let state = dir.path().join("state");
        let claude = dir.path().join("claude");
        let root = dir.path().join("workspace");
        for path in [&home, &state, &claude, &root] {
            std::fs::create_dir_all(path).unwrap();
        }
        Fixture {
            _dir: dir,
            home,
            state,
            claude,
            root,
        }
    }

    #[test]
    fn the_flag_layer_is_applied_last_in_the_root_pipeline() {
        let fixture = fixture();
        let binding = root_binding(&fixture.home, &fixture.state, &fixture.claude);
        std::fs::write(
            binding.user_config_path(),
            r#"default_model = "user-model"
[[providers]]
name = "flag-gw"
kind = "openai"
base_url = "https://flag.example/v1"
models = ["m"]
effort = "low"
"#,
        )
        .unwrap();
        std::fs::write(
            fixture.root.join("reasonix.toml"),
            r#"default_model = "project-model"
"#,
        )
        .unwrap();

        let flags = crate::flags::FlagOverrides {
            model: Some("flag-model".to_owned()),
            effort: Some("high".to_owned()),
        };
        let cfg = load_for_root_with_flags(
            &binding,
            &fixture.root,
            LoadForRootOptions::default(),
            &flags,
        );

        // The flag outranks the project file, and its effort reaches every
        // resolution of the user-declared provider.
        assert_eq!(cfg.default_model, "flag-model");
        let entry = cfg.resolve_model("flag-gw/m").expect("user provider");
        assert_eq!(entry.effort, "high");
    }

    #[test]
    fn without_flags_the_root_pipeline_keeps_the_project_model() {
        let fixture = fixture();
        let binding = root_binding(&fixture.home, &fixture.state, &fixture.claude);
        std::fs::write(
            binding.user_config_path(),
            "default_model = \"user-model\"\n",
        )
        .unwrap();
        std::fs::write(
            fixture.root.join("reasonix.toml"),
            "default_model = \"project-model\"\n",
        )
        .unwrap();

        let cfg = load_for_root(&binding, &fixture.root, LoadForRootOptions::default());
        assert_eq!(cfg.default_model, "project-model");
    }

    #[test]
    fn a_broken_user_toml_recovers_the_last_known_good_snapshot() {
        let fixture = fixture();
        let binding = root_binding(&fixture.home, &fixture.state, &fixture.claude);
        let user = binding.user_config_path();
        let broken = "language = [not closed\n";
        std::fs::write(&user, broken).unwrap();
        let lkg = binding.last_known_good_config_path();
        std::fs::create_dir_all(lkg.parent().unwrap()).unwrap();
        std::fs::write(&lkg, "language = \"zh\"\n").unwrap();

        let cfg = load_for_root(&binding, &fixture.root, LoadForRootOptions::default());

        // The load did not fail, the snapshot's value is in force, and the
        // broken original is untouched.
        assert_eq!(cfg.language, "zh");
        assert_eq!(std::fs::read_to_string(&user).unwrap(), broken);
        assert!(
            cfg.load_warnings
                .iter()
                .any(|warning| warning.contains("last known good config")),
            "{:?}",
            cfg.load_warnings
        );
        // A later save must refuse to overwrite the file nothing read.
        assert!(cfg.unparsed().is_some(), "parse identity missing");
    }

    #[test]
    fn a_malformed_project_toml_is_a_warning_not_a_load_failure() {
        let fixture = fixture();
        let binding = root_binding(&fixture.home, &fixture.state, &fixture.claude);
        std::fs::write(binding.user_config_path(), "language = \"zh\"\n").unwrap();
        std::fs::write(fixture.root.join("reasonix.toml"), "[desktop\nbroken").unwrap();

        let cfg = load_for_root(&binding, &fixture.root, LoadForRootOptions::default());

        assert_eq!(cfg.language, "zh", "the user layer stayed in force");
        assert!(
            cfg.load_warnings
                .iter()
                .any(|warning| warning.contains("ignored for this workspace")),
            "{:?}",
            cfg.load_warnings
        );
    }

    #[test]
    fn the_pipeline_runs_dotenv_mcp_sources_and_the_edit_normalizers() {
        let fixture = fixture();
        let binding = root_binding(&fixture.home, &fixture.state, &fixture.claude);
        std::fs::write(
            binding.user_config_path(),
            r#"language = "zh"
[agent]
auto_plan = "auto"
compact_ratio = 0.0
[[providers]]
name = "gw"
base_url = "https://gw.example/v1"
models = ["m"]
effort = "off"
[[plugins]]
name = "shared"
command = "npx   -y   memory"
"#,
        )
        .unwrap();
        std::fs::write(fixture.root.join(".env"), "TOKEN=workspace\n").unwrap();
        std::fs::write(
            fixture.root.join(".mcp.json"),
            r#"{"mcpServers":{"shared":{"command":"proj-cmd"}}}"#,
        )
        .unwrap();

        let cfg = load_for_root(&binding, &fixture.root, LoadForRootOptions::default());

        // go:loadDotEnvForRoot — the workspace `.env` mounts for expansion.
        assert_eq!(
            cfg.expansion_env.get("TOKEN"),
            Some(&"workspace".to_owned())
        );
        // go:normalizeLegacyEffort — the retired `off` is the provider default.
        assert_eq!(cfg.providers[0].effort, "");
        // go:normalizeRetiredAutoPlan / normalizeLegacyAgentStepLimits.
        assert_eq!(cfg.agent.auto_plan, "off");
        assert_eq!(cfg.agent.max_steps, 0);
        // go:normalizeRetiredMultiThresholdCompaction.
        assert_eq!(cfg.agent.compact_ratio, 0.90);
        // go:mergeMCPJSON runs after the TOML plugin merge: the project `.mcp.json`
        // entry claims the same name over the user-config one.
        let shared = cfg
            .plugins
            .iter()
            .find(|plugin| plugin.name == "shared")
            .expect("shared plugin");
        assert_eq!(shared.source, PluginSource::ProjectMcpJson);
        assert_eq!(shared.command, "proj-cmd");
    }

    #[test]
    fn without_project_scope_the_project_mcp_sources_are_not_read() {
        let fixture = fixture();
        let binding = root_binding(&fixture.home, &fixture.state, &fixture.claude);
        std::fs::write(
            fixture.root.join(".mcp.json"),
            r#"{"mcpServers":{"proj":{"command":"proj-cmd"}}}"#,
        )
        .unwrap();

        let cfg = load_for_root(
            &binding,
            &fixture.root,
            LoadForRootOptions {
                with_project: false,
                migrate_on_disk: false,
            },
        );

        assert!(!cfg.plugins.iter().any(|plugin| plugin.name == "proj"));
    }

    #[test]
    fn the_read_only_root_load_narrows_without_writing_any_file() {
        let fixture = fixture();
        let binding = root_binding(&fixture.home, &fixture.state, &fixture.claude);
        let user = binding.user_config_path();
        let project = fixture.root.join("reasonix.toml");
        std::fs::write(
            &user,
            r#"[permissions]
mode = "allow"
allow = ["Bash(go test:*)"]
deny = ["Edit(*.env*)"]
"#,
        )
        .unwrap();
        std::fs::write(
            &project,
            r#"[permissions]
mode = "deny"
allow = ["Write(*)"]
deny = ["Read(*.env)"]
ask = ["Bash(git push:*)"]
"#,
        )
        .unwrap();
        let user_bytes = std::fs::read_to_string(&user).unwrap();
        let project_bytes = std::fs::read_to_string(&project).unwrap();

        let cfg = load_for_root_read_only(&binding, &fixture.root);
        let merged = PermissionLists::from_config(&cfg);

        // Go `permissions.apply` at project scope: a repository narrows, never
        // grants, so the user's mode and allow survive and its deny joins.
        assert_eq!(merged.mode, "allow");
        assert_eq!(merged.allow, vec!["Bash(go test:*)".to_owned()]);
        assert_eq!(merged.ask, vec!["Bash(git push:*)".to_owned()]);
        assert_eq!(
            merged.deny,
            vec!["Edit(*.env*)".to_owned(), "Read(*.env)".to_owned()]
        );
        // The user layer alone decides differently, which is what `effective` is for.
        let user_layer = PermissionLists::from_config(&Config::load_for_edit(&user));
        assert!(!user_layer.same_as(&merged));
        assert_eq!(user_layer.deny, vec!["Edit(*.env*)".to_owned()]);

        assert_eq!(std::fs::read_to_string(&user).unwrap(), user_bytes);
        assert_eq!(
            std::fs::read_to_string(&project).unwrap(),
            project_bytes,
            "the read writes nothing"
        );
        // The file in force is the project's, not the edited one.
        assert_eq!(binding.source_path_for_root(&fixture.root), project);
    }

    #[test]
    fn the_source_path_falls_back_to_the_user_file_and_to_nothing() {
        let fixture = fixture();
        let binding = root_binding(&fixture.home, &fixture.state, &fixture.claude);
        assert_eq!(
            binding.source_path_for_root(&fixture.root),
            PathBuf::new(),
            "no layer exists"
        );
        let user = binding.user_config_path();
        std::fs::write(&user, "language = \"zh\"\n").unwrap();
        assert_eq!(binding.source_path_for_root(&fixture.root), user);
        let project = fixture.root.join("reasonix.toml");
        std::fs::write(&project, "language = \"en\"\n").unwrap();
        assert_eq!(binding.source_path_for_root(&fixture.root), project);
    }

    #[test]
    fn the_environment_wins_the_credentials_store_mode_over_the_file() {
        let fixture = fixture();
        let binding = root_binding_env(
            &fixture.home,
            &fixture.state,
            &fixture.claude,
            &[("REASONIX_CREDENTIALS_STORE", "file")],
        );
        std::fs::write(
            binding.user_config_path(),
            "credentials_store = \"keyring\"\n",
        )
        .unwrap();

        let cfg = load_for_root(&binding, &fixture.root, LoadForRootOptions::default());
        assert_eq!(cfg.credentials_store, "file");
    }
}
