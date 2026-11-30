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
use crate::roots::{RootEnv, same_path};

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
    /// The config directory could not be created.
    #[error("create config dir: {message}")]
    CreateDir { message: String },
    /// The new config could not be written.
    #[error("write {path}: {message}")]
    Write { path: String, message: String },
    /// The key could not reach the credentials store.
    #[error("write credentials: {message}")]
    Credentials { message: String },
    /// Another edit holds the destination's lock, or the registry refused it.
    #[error("config edit lock: {message}")]
    Lock { message: String },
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
) -> Result<Option<MigrationResult>, MigrationError> {
    if !binding.pinned_home_dir().as_os_str().is_empty() {
        return Ok(None);
    }
    let dest = binding.user_config_path();
    if dest.as_os_str().is_empty() {
        return Ok(None);
    }
    let _locks = lock_config_edit(binding, &dest)?;
    if dest.exists() {
        return Ok(None);
    }
    let Some(home) = crate::paths::user_home_dir_in(&binding.env) else {
        return Ok(None);
    };
    if let Some(result) = migrate_legacy_toml_if_needed(binding, &dest, &home)? {
        return Ok(Some(result));
    }
    let src = home.join(".reasonix").join("config.json");
    let Ok(body) = reasonix_core::fileencoding::read_file_utf8(&src) else {
        return Ok(None);
    };
    let display = path_text(&src);
    let legacy = crate::legacy::parse_legacy_config(&body)
        .map_err(|error| MigrationError::Parse {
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
    let registry =
        config_edit_lock_registry_dir_for(&identity, Some(&home)).map_err(lock_error)?;
    lock_config_files_edits(
        &[dest.to_path_buf()],
        &registry,
        CONFIG_EDIT_LOCK_TIMEOUT,
        current_uid(),
    )
    .map_err(lock_error)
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
        let mut cfg = Config::builtin_defaults();
        merge_toml_layer(&mut cfg, &src)?;
        cfg.config_version = Config::builtin_defaults().config_version;
        if cfg.desktop.close_behavior.trim().is_empty() && !cfg.ui.close_behavior.trim().is_empty()
        {
            cfg.desktop.close_behavior = cfg.desktop_close_behavior().to_owned();
        }
        write_config(&cfg, dest)?;
        let legacy_dir = src.parent().unwrap_or(Path::new("")).to_path_buf();
        let new_dir = dest.parent().unwrap_or(Path::new("")).to_path_buf();
        let mut res = MigrationResult {
            from: path_text(&src),
            to: path_text(dest),
            plugins: cfg.plugins.len(),
            ..Default::default()
        };
        if !same_path(&legacy_dir, &new_dir) {
            res.warnings = crate::support::migrate_support_data(&legacy_dir, &new_dir);
        }
        return Ok(Some(res));
    }
    Ok(None)
}

/// Applies one TOML file's declared keys onto `cfg`, refusing a file that does
/// not parse rather than merging a half-read one.
fn merge_toml_layer(cfg: &mut Config, path: &Path) -> Result<(), MigrationError> {
    let display = path_text(path);
    let body = reasonix_core::fileencoding::read_file_utf8(path)
        .map_err(|error| MigrationError::Parse {
            path: display.clone(),
            message: error.to_string(),
        })?;
    let text = String::from_utf8_lossy(&body).into_owned();
    let delta: crate::delta::LayerDelta =
        toml::from_str(&text).map_err(|error| MigrationError::Parse {
            path: display,
            message: error.to_string(),
        })?;
    delta.apply(cfg, false);
    Ok(())
}

fn path_text(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

/// Writes the config the way a full save does: the user scope, atomically, at
/// the mode a file holding credential slots gets.
fn write_config(cfg: &Config, dest: &Path) -> Result<(), MigrationError> {
    if let Some(parent) = dest.parent() {
        if !parent.as_os_str().is_empty() && !parent.exists() {
            std::fs::create_dir_all(parent).map_err(|error| MigrationError::CreateDir {
                message: error.to_string(),
            })?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o755));
            }
        }
    }
    let body = crate::render_scope::render_toml_for_scope(cfg, crate::render_scope::RenderScope::User, &path_text(dest));
    crate::write::write_config_file(dest, body.as_bytes(), true).map_err(|error| {
        MigrationError::Write {
            path: path_text(dest),
            message: error.to_string(),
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

#[cfg(test)]
mod tests {
    use super::MigrationResult;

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
}
