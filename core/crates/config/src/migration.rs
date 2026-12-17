//! The one-time legacy import (migrate.go, §10.27; paths.md §5).
//!
//! An install from the v0.x TypeScript line or the v1-era TOML line has to
//! arrive in the current user config without losing anything, and it arrives
//! once: the destination's existence is the trigger, so a migration never runs
//! twice and never overwrites what the user has since written.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use crate::model::Config;
use crate::paths::clean_path;
use crate::plugin::{PluginEntry, PluginSource, normalize_plugin_command_line};
use crate::roots::{RootEnv, same_path};
use crate::save::SaveError;

/// What a one-time import carried across, for the boot-time notice.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MigrationResult {
    /// The legacy file the values came from.
    pub from: String,
    /// The user config the values were written to.
    pub to: String,
    /// An API key moved out of the config file into the credentials store.
    pub key_to_env: bool,
    /// MCP servers carried into `[[plugins]]`.
    pub plugins: usize,
    /// Everything the import could not settle on its own.
    pub warnings: Vec<String>,
}

impl MigrationResult {
    /// The startup notice: what moved, where it went, and the standing fact
    /// that the legacy files are still there (`(*MigrationResult).Notice`).
    pub fn notice(&self) -> String {
        let mut out = format!(
            "migrated your previous configuration: {} → {}",
            self.from, self.to
        );
        if self.plugins > 0 {
            let _ = write!(out, " ({} MCP server(s))", self.plugins);
        }
        if self.key_to_env {
            out.push_str("; API key saved to reasonix's credentials store");
        }
        out.push_str(". The old files were left untouched.");
        for warning in &self.warnings {
            let _ = write!(out, "\n  note: {warning}");
        }
        out
    }
}

/// Why a one-time import could not finish. Each variant is a step the import
/// took and the disk refused, never a sentence a caller has to read.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum MigrationError {
    /// A legacy file exists but is not the document its line wrote.
    #[error("parse legacy config {path}: {message}")]
    Parse { path: String, message: String },
    /// The document declares a schema version this build does not read. A
    /// newer line wrote the file, and importing it into an older model would
    /// silently drop or reinterpret keys the newer build owns.
    #[error(
        "legacy config {path} declares config version {found}; \
         this build reads versions 0 through {supported}"
    )]
    UnknownVersion {
        path: String,
        found: i64,
        supported: i64,
    },
    /// The config directory could not be created.
    #[error("create config dir: {message}")]
    CreateDir { message: String },
    /// The config the import would publish was refused by the save path. The
    /// variant is the caller-facing identity and `source` keeps the save's own
    /// reason, so a caller tells an unparsable source from a disk refusal
    /// without reading a sentence.
    #[error("write {path}: {source}")]
    Write { path: String, source: SaveError },
    /// The completion marker could not be recorded; the config it follows did
    /// land, so the next start will scan again rather than lose the write.
    #[error("write marker {path}: {message}")]
    Marker { path: String, message: String },
    /// The key could not reach the credentials store.
    #[error("write credentials: {message}")]
    Credentials { message: String },
    /// Another edit holds the destination's lock, or the registry refused it.
    #[error("config edit lock: {message}")]
    Lock { message: String },
    /// The global config the backfill would append to cannot be read or
    /// parsed; the strict loader refuses rather than saving defaults over it.
    #[error("config layer {path} is invalid: {message}")]
    StrictLoad { path: String, message: String },
}

/// The v1.8.1 one-time import: v1-era TOML first, then the v0.x JSON, into the
/// user config — and only when that config does not exist yet.
///
/// A pinned home means a test or a sandbox: nothing is read from the real one
/// and nothing is written to it. The credentials step runs before this and its
/// error is carried across, so a keyring that would not answer cannot lose a
/// key a file did bring.
pub fn migrate_legacy_if_needed_for_root(
    binding: &RootEnv,
    probe: &dyn crate::legacy_keyring::KeyringProbe,
) -> Result<Option<MigrationResult>, MigrationError> {
    migrate_legacy_if_needed_at_root(binding, Path::new("."), probe)
}

/// The root-explicit startup migration: the credential step reads the project
/// layer at `root`, matching `MigrateLegacyConfigIfNeededForRoot(root)`.
pub fn migrate_legacy_if_needed_at_root(
    binding: &RootEnv,
    root: &Path,
    probe: &dyn crate::legacy_keyring::KeyringProbe,
) -> Result<Option<MigrationResult>, MigrationError> {
    if !binding.pinned_home_dir().as_os_str().is_empty() {
        return Ok(None);
    }
    // Legacy credential root first (migrate.go:95): the file/keyring import
    // runs before the config lookup, and its error is carried across the
    // early returns below so a store failure cannot lose a key a file brought.
    let cred = crate::legacy_keyring::migrate_legacy_credentials_at_root(binding, root, probe);
    let cred_err = cred.err().map(|error| MigrationError::Credentials {
        message: error.to_string(),
    });

    let dest = binding.user_config_path();
    if dest.as_os_str().is_empty() {
        return cred_err.map_or(Ok(None), Err);
    }
    let _locks = match lock_config_edit(binding, &dest) {
        Ok(locks) => locks,
        Err(lock) => return Err(combine_credential_error(cred_err, lock)),
    };
    if dest.exists() {
        return cred_err.map_or(Ok(None), Err);
    }
    let Some(home) = crate::paths::user_home_dir_in(&binding.env) else {
        return cred_err.map_or(Ok(None), Err);
    };
    if let Some(result) = migrate_legacy_toml_if_needed(binding, &dest, &home)? {
        return Ok(Some(result));
    }
    let src = home.join(".reasonix").join("config.json");
    let Ok(body) = reasonix_core::fileencoding::read_file_utf8(&src) else {
        return Ok(None);
    };
    let display = path_text(&src);
    let legacy =
        crate::legacy::parse_legacy_config(&body).map_err(|error| MigrationError::Parse {
            path: display.clone(),
            message: error.to_string(),
        })?;

    let mut cfg = Config::builtin_defaults();
    let mut res = MigrationResult {
        from: display,
        to: path_text(&dest),
        ..Default::default()
    };
    if !legacy.lang.is_empty() {
        cfg.language = legacy.lang.clone();
        let _ = cfg.set_desktop_language(&legacy.lang);
    }
    if !legacy.model.is_empty() {
        cfg.default_model = match cfg.resolve_model(&legacy.model) {
            Some(entry) => format!("{}/{}", entry.name, entry.model),
            None => legacy.model.clone(),
        };
    }
    crate::legacy::migrate_legacy_base_url(&mut cfg, &legacy.base_url);
    cfg.plugins = crate::legacy::legacy_plugins(&legacy);
    res.plugins = cfg.plugins.len();

    let mut credentials: Option<String> = None;
    let key = legacy.api_key.trim();
    if !key.is_empty() {
        credentials = Some(key.to_owned());
        res.key_to_env = true;
        let base = legacy.base_url.trim();
        if !base.is_empty() && !base.contains("deepseek.com") {
            res.warnings.push(format!(
                "your previous base_url was {base} — it was applied to the built-in \
                 DeepSeek providers; verify models if this endpoint is not DeepSeek-compatible"
            ));
        }
    }

    write_config(&cfg, &dest)?;
    if let Some(value) = credentials {
        write_credentials_env(binding, &home, "DEEPSEEK_API_KEY", &value)?;
    }
    Ok(Some(res))
}

/// Stores one key in the user's credential file. The home `.env` is the fallback
/// only when no credentials path resolved: a project `.env` would put the key in
/// the user's repository.
fn write_credentials_env(
    binding: &RootEnv,
    home: &Path,
    key: &str,
    value: &str,
) -> Result<(), MigrationError> {
    let path = binding.user_credentials_path();
    let mut assignments = std::collections::BTreeMap::new();
    assignments.insert(key.to_owned(), value.to_owned());
    match crate::credentials::store_credentials_in_file(&path, &assignments) {
        Ok(()) => Ok(()),
        Err(_) if path.as_os_str().is_empty() && !home.as_os_str().is_empty() => {
            let body = format!("{key}={value}\n");
            std::fs::write(home.join(".env"), body).map_err(|error| {
                MigrationError::Credentials {
                    message: error.to_string(),
                }
            })?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = std::fs::set_permissions(
                    home.join(".env"),
                    std::fs::Permissions::from_mode(0o600),
                );
            }
            Ok(())
        }
        Err(error) => Err(MigrationError::Credentials {
            message: error.to_string(),
        }),
    }
}

/// Takes the destination's edit lock for as long as the import runs.
fn lock_config_edit(
    binding: &RootEnv,
    dest: &Path,
) -> Result<crate::edit_lock::ConfigEditLocks, MigrationError> {
    use crate::edit_lock::{
        CONFIG_EDIT_LOCK_TIMEOUT, config_edit_lock_identity, config_edit_lock_registry_dir_for,
        current_uid, lock_config_files_edits,
    };
    use crate::roots::RootId;
    let uid = current_uid().map(|value| value.to_string());
    let home = binding.dir(RootId::Home);
    let lock_error = |error: crate::edit_lock::EditLockError| MigrationError::Lock {
        message: error.to_string(),
    };
    let identity = config_edit_lock_identity(uid.as_deref(), None, Some(&path_text(&home)))
        .map_err(lock_error)?;
    let registry = config_edit_lock_registry_dir_for(&identity, Some(&home)).map_err(lock_error)?;
    lock_config_files_edits(
        &[dest.to_path_buf()],
        &registry,
        CONFIG_EDIT_LOCK_TIMEOUT,
        current_uid(),
    )
    .map_err(lock_error)
}

/// `errors.Join(credErr, lock)` equivalent: a credential-store failure rides
/// along with the edit-lock refusal when both exist.
fn combine_credential_error(
    cred_err: Option<MigrationError>,
    lock: MigrationError,
) -> MigrationError {
    match cred_err {
        None => lock,
        Some(cred) => MigrationError::Lock {
            message: format!("{cred}; {lock}"),
        },
    }
}

/// The v1-era TOML candidates, in the order a load would have read them, with
/// the destination excluded and duplicates by cleaned path removed.
pub fn legacy_toml_paths(binding: &RootEnv, dest: &Path, home: &Path) -> Vec<PathBuf> {
    let mut paths: Vec<PathBuf> = Vec::new();
    let mut add = |path: &Path| {
        if path.as_os_str().is_empty() {
            return;
        }
        let clean = clean_path(path);
        if !paths.iter().any(|seen| same_path(seen, &clean)) {
            paths.push(clean);
        }
    };
    add(&binding.legacy_user_config_path());
    for legacy in binding.legacy_xdg_config_paths() {
        add(&legacy);
        if let Some(parent) = legacy.parent() {
            add(&parent.join("reasonix.toml"));
        }
    }
    if let Some(parent) = dest.parent() {
        add(&parent.join("reasonix.toml"));
    }
    if !home.as_os_str().is_empty() {
        add(&home.join(".reasonix").join("reasonix.toml"));
    }
    paths
}

/// Imports the newest v1-era TOML the install still holds, then moves what sat
/// beside it. The first candidate that exists settles the question.
///
/// The document is read through `legacy_toml::read_legacy_toml`: the array
/// sections are taken wholesale (a v1-era file's providers and plugins are the
/// user's, not a layer to merge), the legacy normalizers run once so the
/// destination holds normalized state, and every field this build does not
/// model is named in the notice before it is dropped. A malformed document is
/// `Parse`; a document from a newer schema is `UnknownVersion` and nothing is
/// written at all.
pub fn migrate_legacy_toml_if_needed(
    binding: &RootEnv,
    dest: &Path,
    home: &Path,
) -> Result<Option<MigrationResult>, MigrationError> {
    for src in legacy_toml_paths(binding, dest, home) {
        if src.as_os_str().is_empty() || clean_path(&src) == clean_path(dest) {
            continue;
        }
        let Ok(info) = std::fs::metadata(&src) else {
            continue;
        };
        if !info.is_file() {
            continue;
        }
        let imported = crate::legacy_toml::read_legacy_toml(&src)?;
        let cfg = imported.config;
        write_config(&cfg, dest)?;
        let legacy_dir = src.parent().unwrap_or(Path::new("")).to_path_buf();
        let new_dir = dest.parent().unwrap_or(Path::new("")).to_path_buf();
        let mut res = MigrationResult {
            from: path_text(&src),
            to: path_text(dest),
            plugins: cfg.plugins.len(),
            warnings: imported.warnings,
            ..Default::default()
        };
        if !same_path(&legacy_dir, &new_dir) {
            res.warnings.extend(crate::support::migrate_support_data(
                binding,
                &legacy_dir,
                &new_dir,
            ));
        }
        return Ok(Some(res));
    }
    Ok(None)
}

fn path_text(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

/// Writes the config the way a full save does: the user scope, atomically, at
/// the mode a file holding credential slots gets.
fn write_config(cfg: &Config, dest: &Path) -> Result<(), MigrationError> {
    if let Some(parent) = dest.parent()
        && !parent.as_os_str().is_empty()
        && !parent.exists()
    {
        std::fs::create_dir_all(parent).map_err(|error| MigrationError::CreateDir {
            message: error.to_string(),
        })?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o755));
        }
    }
    let body = crate::render_scope::render_toml_for_scope(
        cfg,
        crate::render_scope::RenderScope::User,
        &path_text(dest),
    );
    crate::write::write_config_file(dest, body.as_bytes(), true).map_err(|error| {
        MigrationError::Write {
            path: path_text(dest),
            source: error.into(),
        }
    })
}

/// The v1.9.1 MCP backfill: servers lifted into the user-global config.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct McpGlobalMigrationResult {
    /// The user config they were appended to.
    pub to: String,
    /// Entries this run added.
    pub added: usize,
    /// Sources that held at least one entry.
    pub sources: usize,
}

/// The v1.9.1 one-time MCP backfill entry point (migrate.go
/// `MigrateMCPToUserConfigOnUpgrade`).
///
/// Lifts MCP servers found in legacy TOML, known project roots, and the v0.x
/// JSON into the user-global config so the MCP settings page stays stable
/// across the Global/project tabs. Existing global entries win on name
/// collisions; source files are left untouched. A one-time marker under the
/// state root keeps the scan from running again.
pub fn migrate_mcp_to_user_config_on_upgrade(
    binding: &RootEnv,
    project_roots: &[String],
) -> Result<Option<McpGlobalMigrationResult>, MigrationError> {
    let dest = binding.user_config_path();
    if dest.as_os_str().is_empty() {
        return Ok(None);
    }
    let _locks = lock_config_edit(binding, &dest)?;

    let marker = binding.mcp_global_migration_marker_path();
    if marker.as_os_str().is_empty() {
        return Ok(None);
    }
    match std::fs::metadata(&marker) {
        Ok(_) => return Ok(None),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => {
            return Err(MigrationError::StrictLoad {
                path: path_text(&marker),
                message: error.to_string(),
            });
        }
    }

    let Some(result) = migrate_mcp_to_user_config(binding, &dest, project_roots)? else {
        return Ok(None);
    };

    if let Some(parent) = marker.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent).map_err(|error| MigrationError::CreateDir {
            message: error.to_string(),
        })?;
    }
    std::fs::write(&marker, b"v1\n").map_err(|error| MigrationError::Marker {
        path: path_text(&marker),
        message: error.to_string(),
    })?;
    Ok(Some(result))
}

/// Applies the backfill to the in-memory global config, leaving the save and
/// the marker to the entry point. Returns `None` when every source was empty.
fn migrate_mcp_to_user_config(
    binding: &RootEnv,
    dest: &Path,
    project_roots: &[String],
) -> Result<Option<McpGlobalMigrationResult>, MigrationError> {
    let mut user_cfg = Config::load_strict(&[dest.to_path_buf()]).map_err(|error| match error {
        crate::load::ConfigError::InvalidLayer { path, reason } => MigrationError::StrictLoad {
            path,
            message: reason,
        },
        crate::load::ConfigError::EmptyPath => MigrationError::StrictLoad {
            path: path_text(dest),
            message: "config path is empty".to_owned(),
        },
    })?;

    let mut have: std::collections::BTreeSet<String> = user_cfg
        .plugins
        .iter()
        .map(|entry| entry.name.trim().to_owned())
        .filter(|name| !name.is_empty())
        .collect();

    let mut result = McpGlobalMigrationResult {
        to: path_text(dest),
        added: 0,
        sources: 0,
    };

    let mut accept = |entries: Vec<PluginEntry>,
                      user_cfg: &mut Config,
                      have: &mut std::collections::BTreeSet<String>| {
        if entries.is_empty() {
            return;
        }
        result.sources += 1;
        for entry in entries {
            let (mut entry, _) = normalize_plugin_command_line(&entry);
            let name = entry.name.trim().to_owned();
            if name.is_empty() || have.contains(&name) {
                continue;
            }
            if crate::mcp::validate_plugin(&entry).is_err() {
                continue;
            }
            entry.source = PluginSource::UserConfig;
            user_cfg.plugins.push(entry);
            have.insert(name);
            result.added += 1;
        }
    };

    let home = crate::paths::user_home_dir_in(&binding.env).unwrap_or_default();
    for src in legacy_toml_paths(binding, dest, &home) {
        if src.as_os_str().is_empty() || same_path(&src, dest) {
            continue;
        }
        accept(load_toml_plugins(&src), &mut user_cfg, &mut have);
    }
    for root in normalized_mcp_roots(project_roots) {
        accept(
            load_toml_plugins(&crate::mcp::project_config_path(&root)),
            &mut user_cfg,
            &mut have,
        );
        accept(
            load_mcp_json_plugins(&crate::mcp::project_mcp_json_path(&root)),
            &mut user_cfg,
            &mut have,
        );
    }
    accept(
        load_legacy_json_plugins(&binding.legacy_config_path()),
        &mut user_cfg,
        &mut have,
    );

    if result.sources == 0 {
        return Ok(None);
    }
    if result.added > 0 {
        save_migrated_config(&user_cfg, binding, dest)?;
    }
    Ok(Some(result))
}

/// The backfill's write, on the shared save path (migrate.go `userCfg.SaveTo`):
/// the path decides whether it may overwrite its own source, so a config the
/// loader recovered from an unparsable file is refused, never published over.
fn save_migrated_config(
    cfg: &Config,
    binding: &RootEnv,
    dest: &Path,
) -> Result<(), MigrationError> {
    cfg.save_to_in(binding, dest)
        .map_err(|error| MigrationError::Write {
            path: path_text(dest),
            source: error,
        })
}

/// Reads the declared plugins from one legacy TOML file; an absent or
/// unreadable file contributes nothing (migrate.go `loadPluginEntriesFromTOML`).
fn load_toml_plugins(path: &Path) -> Vec<PluginEntry> {
    if path.as_os_str().is_empty() || std::fs::metadata(path).is_err() {
        return Vec::new();
    }
    let Ok(cfg) = Config::load(&[path.to_path_buf()]) else {
        return Vec::new();
    };
    cfg.plugins
}

/// Reads the `mcpServers` map from one project `.mcp.json` (migrate.go
/// `loadMCPJSON`); an absent or malformed file contributes nothing.
fn load_mcp_json_plugins(path: &Path) -> Vec<PluginEntry> {
    if path.as_os_str().is_empty() {
        return Vec::new();
    }
    let Ok(body) = reasonix_core::fileencoding::read_file_utf8(path) else {
        return Vec::new();
    };
    let text = String::from_utf8_lossy(&body).into_owned();
    crate::mcp::parse_mcp_servers_json(&text).unwrap_or_default()
}

/// Reads the MCP servers from the v0.x `config.json` (migrate.go
/// `loadLegacyConfigPlugins`); an absent or malformed file contributes nothing.
fn load_legacy_json_plugins(path: &Path) -> Vec<PluginEntry> {
    if path.as_os_str().is_empty() {
        return Vec::new();
    }
    let Ok(body) = reasonix_core::fileencoding::read_file_utf8(path) else {
        return Vec::new();
    };
    let Ok(legacy) = crate::legacy::parse_legacy_config(&body) else {
        return Vec::new();
    };
    crate::legacy::legacy_plugins(&legacy)
}

/// Trims, cleans and de-duplicates the caller-supplied project roots
/// (migrate.go `normalizedMCPMigrationRoots`).
fn normalized_mcp_roots(roots: &[String]) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = Vec::new();
    let mut seen: std::collections::BTreeSet<PathBuf> = std::collections::BTreeSet::new();
    for raw in roots {
        let root = raw.trim();
        if root.is_empty() {
            continue;
        }
        let path = clean_path(Path::new(root));
        if seen.insert(path.clone()) {
            out.push(path);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::credentials::env_file_has_value;
    use crate::paths::DirEnv;
    use crate::roots::RootId;
    use std::collections::BTreeMap;
    use std::path::PathBuf;

    /// A non-pinned binding rooted in disposable home/config/cache dirs, so
    /// the legacy chain and the global config resolve inside the temp dir
    /// instead of the real profile.
    fn setup() -> (RootEnv, tempfile::TempDir) {
        let tmp = tempfile::tempdir().unwrap();
        (binding_under(tmp.path()), tmp)
    }

    /// A binding whose home, config and cache all resolve under `dir`.
    fn binding_under(dir: &Path) -> RootEnv {
        let home = dir.join("home");
        let config = dir.join("config");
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
        RootEnv {
            env: DirEnv::with_vars(vars, home.clone()),
            stated_home: PathBuf::new(),
            configured: Vec::new(),
        }
    }

    fn saved_plugins(binding: &RootEnv) -> Vec<PluginEntry> {
        Config::load(&[binding.user_config_path()]).unwrap().plugins
    }

    #[test]
    fn backfill_lifts_project_toml_servers_and_writes_the_marker() {
        let (binding, _keep) = setup();
        let root = tempfile::tempdir().unwrap();
        std::fs::write(
            root.path().join("reasonix.toml"),
            "[[plugins]]\nname = \"legacy-srv\"\ncommand = \"npx legacy\"\n",
        )
        .unwrap();
        let roots = vec![root.path().to_string_lossy().into_owned()];

        let result = migrate_mcp_to_user_config_on_upgrade(&binding, &roots)
            .unwrap()
            .expect("backfill runs");
        assert_eq!(result.added, 1);
        assert_eq!(result.sources, 1);
        let names: Vec<String> = saved_plugins(&binding)
            .into_iter()
            .map(|plugin| plugin.name)
            .collect();
        assert!(names.contains(&"legacy-srv".to_owned()));
        assert!(binding.mcp_global_migration_marker_path().exists());
    }

    #[test]
    fn the_second_backfill_run_is_a_noop() {
        let (binding, _keep) = setup();
        let root = tempfile::tempdir().unwrap();
        std::fs::write(
            root.path().join("reasonix.toml"),
            "[[plugins]]\nname = \"legacy-srv\"\ncommand = \"npx legacy\"\n",
        )
        .unwrap();
        let roots = vec![root.path().to_string_lossy().into_owned()];

        let first = migrate_mcp_to_user_config_on_upgrade(&binding, &roots)
            .unwrap()
            .expect("first backfill");
        assert_eq!(first.added, 1);

        // The marker from the successful run keeps the scan from repeating:
        // the second call finds it and does not touch the config.
        let again = migrate_mcp_to_user_config_on_upgrade(&binding, &roots).unwrap();
        assert!(again.is_none());
        assert_eq!(saved_plugins(&binding).len(), 1);
    }

    #[test]
    fn existing_global_entries_win_the_name_collision() {
        let (binding, _keep) = setup();
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(binding.user_config_path().parent().unwrap()).unwrap();
        std::fs::write(
            binding.user_config_path(),
            "[[plugins]]\nname = \"legacy-srv\"\ncommand = \"existing-cmd\"\n",
        )
        .unwrap();
        std::fs::write(
            root.path().join("reasonix.toml"),
            "[[plugins]]\nname = \"legacy-srv\"\ncommand = \"npx legacy\"\n",
        )
        .unwrap();
        let roots = vec![root.path().to_string_lossy().into_owned()];

        let result = migrate_mcp_to_user_config_on_upgrade(&binding, &roots)
            .unwrap()
            .expect("backfill runs");
        assert_eq!(result.added, 0);
        let saved = saved_plugins(&binding);
        assert_eq!(saved.len(), 1);
        assert_eq!(saved[0].command, "existing-cmd");
    }

    #[test]
    fn invalid_and_blank_entries_are_skipped() {
        let (binding, _keep) = setup();
        let root = tempfile::tempdir().unwrap();
        std::fs::write(
            root.path().join("reasonix.toml"),
            "[[plugins]]\nname = \"\"\ncommand = \"npx blank\"\n\n\
             [[plugins]]\nname = \"bad-http\"\ntype = \"http\"\n\n\
             [[plugins]]\nname = \"good\"\ncommand = \"npx good\"\n",
        )
        .unwrap();
        let roots = vec![root.path().to_string_lossy().into_owned()];

        let result = migrate_mcp_to_user_config_on_upgrade(&binding, &roots)
            .unwrap()
            .expect("backfill runs");
        assert_eq!(result.added, 1);
        let names: Vec<String> = saved_plugins(&binding)
            .into_iter()
            .map(|plugin| plugin.name)
            .collect();
        assert_eq!(names, vec!["good".to_owned()]);
    }

    #[test]
    fn mcp_json_servers_are_lifted_into_the_global_config() {
        let (binding, _keep) = setup();
        let root = tempfile::tempdir().unwrap();
        std::fs::write(
            root.path().join(".mcp.json"),
            r#"{"mcpServers": {"json-srv": {"command": "npx json-srv"}}}"#,
        )
        .unwrap();
        let roots = vec![root.path().to_string_lossy().into_owned()];

        let result = migrate_mcp_to_user_config_on_upgrade(&binding, &roots)
            .unwrap()
            .expect("backfill runs");
        assert_eq!(result.added, 1);
        let names: Vec<String> = saved_plugins(&binding)
            .into_iter()
            .map(|plugin| plugin.name)
            .collect();
        assert!(names.contains(&"json-srv".to_owned()));
    }

    #[test]
    fn a_malformed_global_config_is_refused_and_left_untouched() {
        let (binding, _keep) = setup();
        let dest = binding.user_config_path();
        std::fs::create_dir_all(dest.parent().unwrap()).unwrap();
        std::fs::write(&dest, "[desktop\nbroken").unwrap();
        let original = std::fs::read(&dest).unwrap();

        let error = migrate_mcp_to_user_config_on_upgrade(&binding, &[]).unwrap_err();
        assert!(
            matches!(error, MigrationError::StrictLoad { .. }),
            "error = {error:?}"
        );
        // The destination is never saved over, and no marker records a success.
        assert_eq!(std::fs::read(&dest).unwrap(), original);
        assert!(!binding.mcp_global_migration_marker_path().exists());
    }

    #[test]
    fn an_empty_scan_writes_no_marker() {
        let (binding, _keep) = setup();

        let result = migrate_mcp_to_user_config_on_upgrade(&binding, &[]).unwrap();
        assert!(result.is_none());
        assert!(!binding.mcp_global_migration_marker_path().exists());
        assert!(!binding.user_config_path().exists());
    }

    #[test]
    fn a_bare_result_says_only_that_the_files_are_still_there() {
        let got = MigrationResult {
            from: "/home/u/.reasonix/config.json".to_owned(),
            to: "/home/u/config.toml".to_owned(),
            ..Default::default()
        }
        .notice();
        assert_eq!(
            got,
            "migrated your previous configuration: \
             /home/u/.reasonix/config.json → /home/u/config.toml. \
             The old files were left untouched."
        );
    }

    #[test]
    fn zero_servers_add_no_count_at_all() {
        // The clause is conditional: "(0 MCP server(s))" would read as a
        // migration that found nothing yet announced a number.
        let with = MigrationResult {
            plugins: 0,
            ..Default::default()
        }
        .notice();
        assert!(!with.contains("MCP server"), "{with}");
    }

    #[test]
    fn a_server_count_and_a_moved_key_ride_the_first_line() {
        let got = MigrationResult {
            from: "a".to_owned(),
            to: "b".to_owned(),
            key_to_env: true,
            plugins: 3,
            warnings: Vec::new(),
        }
        .notice();
        assert_eq!(
            got,
            "migrated your previous configuration: a → b (3 MCP server(s)); \
             API key saved to reasonix's credentials store. \
             The old files were left untouched."
        );
    }

    #[test]
    fn one_server_keeps_the_plural_spelling_of_the_reference() {
        // Measured: Go writes "(1 MCP server(s))" — the form is not
        // pluralised, so a port that pluralises diverges on the common case.
        let got = MigrationResult {
            plugins: 1,
            ..Default::default()
        }
        .notice();
        assert!(got.contains(" (1 MCP server(s))."), "{got}");
    }

    #[test]
    fn one_key_still_says_it_even_with_no_servers() {
        let got = MigrationResult {
            from: "a".to_owned(),
            to: "b".to_owned(),
            key_to_env: true,
            ..Default::default()
        }
        .notice();
        assert!(
            got.starts_with("migrated your previous configuration: a → b; API key"),
            "{got}"
        );
    }

    #[test]
    fn every_warning_gets_its_own_indented_note_line() {
        let got = MigrationResult {
            from: "a".to_owned(),
            to: "b".to_owned(),
            warnings: vec!["first note".to_owned(), "second note".to_owned()],
            ..Default::default()
        }
        .notice();
        assert!(
            got.ends_with(
                ". The old files were left untouched.\n  note: first note\n  note: second note"
            ),
            "{got}"
        );
    }

    #[test]
    fn the_notice_ends_before_the_notes_and_never_at_a_newline() {
        let got = MigrationResult {
            warnings: vec!["x".to_owned()],
            ..Default::default()
        }
        .notice();
        assert!(!got.ends_with('\n'));
        assert_eq!(got.lines().count(), 2, "one sentence plus one note line");
    }

    #[test]
    fn legacy_credentials_import_even_when_the_primary_config_exists() {
        let (binding, _keep) = setup();
        // The primary config already exists: the config import is skipped, but
        // the legacy credential file still lands in the store
        // (migrate.go:95, 105-107 — credential root runs before the dest
        // short circuit).
        let dest = binding.user_config_path();
        std::fs::create_dir_all(dest.parent().unwrap()).unwrap();
        std::fs::write(&dest, "default_model = \"deepseek-chat\"\n").unwrap();
        let home = binding.dir(RootId::Home);
        std::fs::create_dir_all(&home).unwrap();
        std::fs::write(home.join("credentials"), "DEEPSEEK_API_KEY=sk-old-creds\n").unwrap();

        let result =
            migrate_legacy_if_needed_for_root(&binding, &crate::legacy_keyring::UnavailableProbe)
                .unwrap();
        assert!(result.is_none(), "existing config skips the config import");
        assert!(env_file_has_value(
            &binding.user_credentials_path(),
            "DEEPSEEK_API_KEY"
        ));
    }

    #[test]
    fn the_startup_migration_reads_the_project_layer_at_the_passed_root() {
        use crate::legacy_keyring::{KeyringProbe, ProbeOutcome, ProbeStatus};

        struct WorkspaceProbe;
        impl KeyringProbe for WorkspaceProbe {
            fn probe(&self, key: &str) -> ProbeOutcome {
                if key == "WORKSPACE_KEY" {
                    ProbeOutcome {
                        status: ProbeStatus::Found,
                        value: "sk-workspace".to_owned(),
                    }
                } else {
                    ProbeOutcome {
                        status: ProbeStatus::Absent,
                        value: String::new(),
                    }
                }
            }
        }

        let (binding, tmp) = setup();
        let workspace = tmp.path().join("workspace");
        std::fs::create_dir_all(&workspace).unwrap();
        std::fs::write(
            workspace.join("reasonix.toml"),
            r#"[[providers]]
name = "workspace-gw"
kind = "openai"
base_url = "https://workspace.example/v1"
models = ["m"]
api_key_env = "WORKSPACE_KEY"
"#,
        )
        .unwrap();

        migrate_legacy_if_needed_at_root(&binding, &workspace, &WorkspaceProbe).unwrap();

        assert!(env_file_has_value(
            &binding.user_credentials_path(),
            "WORKSPACE_KEY"
        ));
    }

    #[test]
    fn pinned_home_skips_the_whole_legacy_step() {
        let (base, _keep) = setup();
        let pinned = RootEnv {
            env: base.env.clone(),
            stated_home: base.dir(RootId::Home),
            configured: base.configured.clone(),
        };
        let home = pinned.dir(RootId::Home);
        std::fs::create_dir_all(&home).unwrap();
        std::fs::write(home.join("credentials"), "DEEPSEEK_API_KEY=sk-pinned\n").unwrap();

        let result =
            migrate_legacy_if_needed_for_root(&pinned, &crate::legacy_keyring::UnavailableProbe)
                .unwrap();
        assert!(result.is_none());
        assert!(!env_file_has_value(
            &pinned.user_credentials_path(),
            "DEEPSEEK_API_KEY"
        ));
    }

    #[test]
    fn the_legacy_toml_wins_over_the_legacy_config_json() {
        let (binding, _keep) = setup();
        let home = crate::paths::user_home_dir_in(&binding.env).unwrap();
        std::fs::create_dir_all(home.join(".reasonix")).unwrap();
        std::fs::write(
            home.join(".reasonix").join("reasonix.toml"),
            "default_model = \"toml-model\"\n",
        )
        .unwrap();
        std::fs::write(
            home.join(".reasonix").join("config.json"),
            r#"{"apiKey":"sk-json","model":"json-model"}"#,
        )
        .unwrap();

        let result =
            migrate_legacy_if_needed_for_root(&binding, &crate::legacy_keyring::UnavailableProbe)
                .unwrap()
                .expect("a legacy source migrates");
        assert!(
            result.from.ends_with("reasonix.toml"),
            "from = {}",
            result.from
        );
        let saved = Config::load(&[binding.user_config_path()]).unwrap();
        assert_eq!(saved.default_model, "toml-model");
    }

    #[test]
    fn the_json_key_moves_to_the_credentials_store_with_a_non_official_warning() {
        let (binding, _keep) = setup();
        let home = crate::paths::user_home_dir_in(&binding.env).unwrap();
        std::fs::create_dir_all(home.join(".reasonix")).unwrap();
        std::fs::write(
            home.join(".reasonix").join("config.json"),
            // One key per line: the standards linter reads braces inside a raw
            // string, so a single-line JSON with a `//` URL mis-truncates its own
            // closing brace and the function then measures to end of file.
            r#"{
  "apiKey": "sk-json-key",
  "baseUrl": "https://relay.example/v1",
  "model": "deepseek-chat"
}"#,
        )
        .unwrap();

        let result =
            migrate_legacy_if_needed_for_root(&binding, &crate::legacy_keyring::UnavailableProbe)
                .unwrap()
                .expect("the legacy json migrates");
        assert!(result.key_to_env);
        assert!(
            result
                .warnings
                .iter()
                .any(|warning| warning.contains("https://relay.example/v1"))
        );
        assert!(env_file_has_value(
            &binding.user_credentials_path(),
            "DEEPSEEK_API_KEY"
        ));
    }

    /// Scratch under the workspace `target/`: the system temp path is denied in
    /// some environments, and these cases inspect the directory for a temp the
    /// atomic writer failed to clean up.
    fn scratch(name: &str) -> PathBuf {
        let base = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../target/test-tmp");
        std::fs::create_dir_all(&base).expect("create test-tmp base");
        let dir = base.join(name);
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create scratch dir");
        dir
    }

    fn stray_temps(dir: &Path) -> Vec<String> {
        std::fs::read_dir(dir)
            .expect("read scratch dir")
            .filter_map(Result::ok)
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .filter(|name| name.starts_with(".atomic-"))
            .collect()
    }

    /// One project root holding a server the backfill would lift.
    fn root_with_server(dir: &Path, name: &str, command: &str) -> Vec<String> {
        std::fs::create_dir_all(dir).expect("create project root");
        std::fs::write(
            dir.join("reasonix.toml"),
            format!("[[plugins]]\nname = \"{name}\"\ncommand = \"{command}\"\n"),
        )
        .expect("write project config");
        vec![dir.to_string_lossy().into_owned()]
    }

    #[test]
    fn a_damaged_destination_is_never_rewritten_even_with_a_server_to_add() {
        let dir = scratch("backfill-damaged-destination");
        let binding = binding_under(&dir);
        let dest = binding.user_config_path();
        std::fs::create_dir_all(dest.parent().unwrap()).unwrap();
        std::fs::write(&dest, "[[plugins\nname = \"cut-off\"\n").unwrap();
        let original = std::fs::read(&dest).unwrap();
        let roots = root_with_server(&dir.join("project"), "legacy-srv", "npx legacy");

        let error = migrate_mcp_to_user_config_on_upgrade(&binding, &roots).unwrap_err();
        // The strict load refuses this today; the save carries the same refusal
        // so it holds whatever reaches the write.
        assert!(
            matches!(
                error,
                MigrationError::StrictLoad { .. }
                    | MigrationError::Write {
                        source: SaveError::LoadedFromUnparsed { .. },
                        ..
                    }
            ),
            "error = {error:?}"
        );
        assert_eq!(
            std::fs::read(&dest).unwrap(),
            original,
            "the damaged bytes were rewritten"
        );
        assert!(stray_temps(dest.parent().unwrap()).is_empty());
        assert!(!binding.mcp_global_migration_marker_path().exists());
    }

    #[test]
    fn the_backfill_save_refuses_a_source_the_loader_could_not_parse() {
        // Pinned on the unit the backfill calls: `load_for_edit` recovers to
        // built-in defaults today, so the entry point refuses at its strict load
        // and this arm goes live when the last-known-good recovery lands.
        let dir = scratch("backfill-save-unparsable");
        let binding = binding_under(&dir);
        let dest = binding.user_config_path();
        std::fs::create_dir_all(dest.parent().unwrap()).unwrap();
        std::fs::write(&dest, "[[plugins\nname = \"cut-off\"\n").unwrap();
        let original = std::fs::read(&dest).unwrap();

        let mut recovered = Config::load_for_edit(&dest);
        recovered.plugins.push(PluginEntry {
            name: "legacy-srv".to_owned(),
            command: "npx legacy".to_owned(),
            ..Default::default()
        });

        let error = save_migrated_config(&recovered, &binding, &dest).unwrap_err();
        assert!(
            matches!(
                error,
                MigrationError::Write {
                    source: SaveError::LoadedFromUnparsed { .. },
                    ..
                }
            ),
            "error = {error:?}"
        );
        assert_eq!(
            std::fs::read(&dest).unwrap(),
            original,
            "recovered defaults were published over the damaged file"
        );
        assert!(stray_temps(dest.parent().unwrap()).is_empty());
    }

    #[test]
    fn the_backfill_still_writes_the_merged_servers_to_the_user_config() {
        let dir = scratch("backfill-user-scope-write");
        let binding = binding_under(&dir);
        let dest = binding.user_config_path();
        std::fs::create_dir_all(dest.parent().unwrap()).unwrap();
        std::fs::write(
            &dest,
            "[[providers]]\nname = \"relay\"\nkind = \"relay\"\n\
             base_url = \"https://relay.example/v1\"\napi_key_env = \"RELAY_KEY\"\n\n\
             [[plugins]]\nname = \"kept\"\ncommand = \"kept-cmd\"\n",
        )
        .unwrap();
        let roots = root_with_server(&dir.join("project"), "legacy-srv", "npx legacy");

        let result = migrate_mcp_to_user_config_on_upgrade(&binding, &roots)
            .unwrap()
            .expect("backfill runs");
        assert_eq!(result.added, 1);
        // The shared save reads its scope from the binding, so the destination
        // has to stay one of the user candidates or the write turns project-side.
        assert!(binding.is_user_config_path(&dest));
        let bytes = std::fs::read_to_string(&dest).unwrap();
        assert!(
            bytes.contains("kept-cmd") && bytes.contains("legacy-srv"),
            "{bytes}"
        );
        let saved = Config::load(&[&dest]).unwrap();
        let names: Vec<String> = saved.plugins.iter().map(|p| p.name.clone()).collect();
        assert!(
            names.contains(&"kept".to_owned()) && names.contains(&"legacy-srv".to_owned()),
            "{names:?}"
        );
        assert!(
            saved.providers.iter().any(|p| p.name == "relay"),
            "the user-scoped provider did not survive the write"
        );
        assert!(stray_temps(dest.parent().unwrap()).is_empty());
        assert!(binding.mcp_global_migration_marker_path().exists());
    }

    #[test]
    fn an_unresolvable_destination_keeps_its_own_typed_arm() {
        let dir = scratch("backfill-blank-destination");
        let binding = binding_under(&dir);
        let error = save_migrated_config(&Config::builtin_defaults(), &binding, Path::new("   "))
            .unwrap_err();
        assert_eq!(
            error,
            MigrationError::Write {
                path: "   ".to_owned(),
                source: SaveError::EmptyPath,
            }
        );
        // Two refusals that read identically and mean different things: the
        // caller tells them apart on the arm, never on the sentence.
        let same_text = MigrationError::Write {
            path: "   ".to_owned(),
            source: SaveError::Write(crate::WriteError::EmptyPath),
        };
        assert_eq!(error.to_string(), same_text.to_string());
        assert_ne!(error, same_text);
    }

    #[test]
    fn a_destination_the_disk_refuses_keeps_its_detail_under_a_stable_identity() {
        // The config home sits under a regular file: the destination reads as
        // absent and no directory can be made for the write.
        let dir = scratch("backfill-disk-refusal");
        std::fs::write(dir.join("blocker"), b"not a directory").unwrap();
        let home = dir.join("blocker").join("reasonix");
        let mut vars = BTreeMap::new();
        #[cfg(windows)]
        vars.insert(
            "USERPROFILE".to_owned(),
            home.to_string_lossy().into_owned(),
        );
        #[cfg(not(windows))]
        vars.insert("HOME".to_owned(), home.to_string_lossy().into_owned());
        let binding = RootEnv {
            env: DirEnv::with_vars(vars, dir.clone()),
            stated_home: PathBuf::new(),
            configured: Vec::new(),
        };
        let dest = binding.user_config_path();
        assert!(!dest.as_os_str().is_empty());
        assert!(binding.is_user_config_path(&dest));

        let error = save_migrated_config(&Config::builtin_defaults(), &binding, &dest).unwrap_err();
        let MigrationError::Write { path, source } = &error else {
            panic!("error = {error:?}");
        };
        assert!(
            matches!(source, SaveError::Write(_) | SaveError::Preserve(_)),
            "source = {source:?}"
        );
        assert!(error.to_string().contains(&source.to_string()), "{error}");
        assert!(error.to_string().contains(path), "{error}");
    }
}
