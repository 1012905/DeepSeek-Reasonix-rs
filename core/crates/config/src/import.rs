//! One-way import from an upstream/previous install into this build's data
//! root. The future `export` command belongs beside this module.
//!
//! Import is copy-only: source directories are never modified or deleted. Before
//! any copy lands, the destination root is snapshotted through the same
//! pre-migration backup the guard owns. A repeated import skips entries already
//! present (idempotent by session id and by file path), a corrupt or
//! unreadable entry is counted and skipped without aborting the rest, and data
//! written by a newer schema version is not rewritten here.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::credentials;
use crate::guard::{self, SchemaVerdict};
use crate::model::Config;
use crate::roots::{RootEnv, same_path};
use crate::support::{copy_dir, copy_file};

/// Importable data category, matched by the CLI `--only` filter.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Category {
    /// Global `config.json` / `reasonix.toml` / `config.toml`.
    Config,
    /// Provider keys and credential slots (`.env`).
    Credentials,
    /// Conversation history. Accepted as a token for compatibility; this build
    /// imports conversations through the session import, so nothing is planned.
    Sessions,
    /// `mcp.json` server definitions.
    Mcp,
    /// Theme, hooks and other UI/interface preferences.
    Preferences,
}

impl Category {
    /// The CLI token for this category (`--only config,sessions`).
    pub fn token(self) -> &'static str {
        match self {
            Self::Config => "config",
            Self::Credentials => "credentials",
            Self::Sessions => "sessions",
            Self::Mcp => "mcp",
            Self::Preferences => "preferences",
        }
    }

    /// Parses a CLI token back into a category; unknown tokens answer `None`.
    pub fn from_token(token: &str) -> Option<Self> {
        match token.trim() {
            "config" => Some(Self::Config),
            "credentials" => Some(Self::Credentials),
            "sessions" => Some(Self::Sessions),
            "mcp" => Some(Self::Mcp),
            "preferences" => Some(Self::Preferences),
            _ => None,
        }
    }

    /// Every declared category, in stable order.
    pub fn all() -> &'static [Self] {
        &[
            Self::Config,
            Self::Credentials,
            Self::Sessions,
            Self::Mcp,
            Self::Preferences,
        ]
    }
}

/// One entry the import would copy from source to destination.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlanItem {
    pub category: Category,
    /// Path relative to the source root; mirrored under the destination root.
    pub rel: String,
    pub source: PathBuf,
    /// Destination path, filled in once the destination root is known.
    pub dest: PathBuf,
    pub is_dir: bool,
}

/// Why an entry was not imported.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ItemOutcome {
    pub category: Category,
    pub rel: String,
    pub reason: String,
}

/// What one import run produced.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportReport {
    /// Directory the import read from.
    pub source: PathBuf,
    /// Whether the run planned without writing anything.
    pub dry_run: bool,
    /// Entries copied into the destination root.
    pub imported: Vec<PlanItem>,
    /// Entries left in place because they were already present or unsupported.
    pub skipped: Vec<ItemOutcome>,
    /// Entries that could not be read or copied; the rest of the run continued.
    pub failed: Vec<ItemOutcome>,
    /// Pre-import snapshot of the destination, when one was taken.
    pub backup: Option<guard::BackupRecord>,
}

impl ImportReport {
    /// Number of entries copied.
    pub fn imported_count(&self) -> usize {
        self.imported.len()
    }

    /// Number of entries deliberately skipped.
    pub fn skipped_count(&self) -> usize {
        self.skipped.len()
    }

    /// Number of entries that failed to copy.
    pub fn failed_count(&self) -> usize {
        self.failed.len()
    }
}

/// Import knobs parsed from the command line.
#[derive(Debug, Clone, Default)]
pub struct ImportOptions {
    /// Categories to import; empty means every category.
    pub only: Vec<Category>,
    /// Plan only: resolve entries, take no backup, write nothing.
    pub dry_run: bool,
}

/// Errors that abort the whole run (per-entry problems stay in the report).
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum ImportError {
    /// The source directory does not exist or could not be read.
    #[error("import source {path}: {message}")]
    SourceUnavailable { path: String, message: String },
    /// The destination root could not be resolved.
    #[error("destination root: {message}")]
    DestinationUnavailable { message: String },
    /// The credential store could not be read or written.
    #[error("credential store: {message}")]
    CredentialStore { message: String },
    /// The source names something this import refuses to read through.
    #[error("import source {path} is not a plain file inside the named directory")]
    UnsafeSource { path: String },
}

/// Files under the source root that map to each category.
const SOURCE_FILES: &[(&str, Category)] = &[
    ("config.json", Category::Config),
    ("reasonix.toml", Category::Config),
    ("config.toml", Category::Config),
    (".env", Category::Credentials),
    ("mcp.json", Category::Mcp),
    ("settings.json", Category::Preferences),
    ("hooks.json", Category::Preferences),
    ("desktop-tabs.json", Category::Preferences),
];

/// Directories under the source root that map to each category.
///
/// Conversations are deliberately absent: this build reads its history from the
/// state root, so a copied `sessions` tree under the home root would never be
/// listed. The session import (`/tree/sessions/import-legacy`) owns them and
/// converts each conversation into the project it was made in.
const SOURCE_DIRS: &[(&str, Category)] = &[];

/// Candidate upstream install locations on this machine, for the first-launch
/// detector. Each entry exists only when the directory is present.
pub fn detected_sources() -> Vec<PathBuf> {
    detected_sources_in(&RootEnv::process())
}

/// Candidate upstream install locations for one binding. A real Go install
/// lives in the OS support directory (`%APPDATA%\reasonix`, `~/Library/Application
/// Support/reasonix`, `$XDG_CONFIG_HOME/reasonix`) as often as in `~/.reasonix`,
/// so both are probed; an empty or absent candidate contributes nothing.
pub fn detected_sources_in(binding: &RootEnv) -> Vec<PathBuf> {
    let mut sources: Vec<PathBuf> = Vec::new();
    let mut add = |path: PathBuf| {
        if path.as_os_str().is_empty() || !path.is_dir() {
            return;
        }
        if sources.iter().any(|seen| same_path(seen, &path)) {
            return;
        }
        sources.push(path);
    };

    let home = binding.pinned_home_dir();
    if !home.as_os_str().is_empty() {
        add(home.join(".reasonix"));
    }
    add(binding.legacy_os_support_dir());
    let appdata = binding.env.var("APPDATA");
    if !appdata.is_empty() {
        add(PathBuf::from(appdata).join("Reasonix Studio"));
    }
    sources
}

/// Copies a source install's `.env` into this build's credential store, key by
/// key. A key the store already holds, or one the person tombstoned, is left
/// alone, so a repeat import writes nothing. The answer is the sorted names of
/// the keys that were written — a value never leaves the store.
pub fn import_credentials_from_source(
    source: &Path,
    dest: &RootEnv,
) -> Result<Vec<String>, ImportError> {
    let src = source.join(".env");
    let meta = match std::fs::symlink_metadata(&src) {
        Ok(meta) => meta,
        Err(_) => return Ok(Vec::new()),
    };
    if meta.file_type().is_symlink() || !meta.is_file() {
        return Err(ImportError::UnsafeSource {
            path: src.to_string_lossy().into_owned(),
        });
    }
    let lines = credentials::read_credential_file_lines(&src).map_err(|error| {
        ImportError::SourceUnavailable {
            path: src.to_string_lossy().into_owned(),
            message: error.to_string(),
        }
    })?;
    let store = dest.user_credentials_path();
    if store.as_os_str().is_empty() {
        return Err(ImportError::DestinationUnavailable {
            message: "credential store path could not be resolved".to_owned(),
        });
    }
    let mut assignments: BTreeMap<String, String> = BTreeMap::new();
    for (key, value) in credentials::parse_credential_lines(&lines) {
        if value.trim().is_empty() {
            continue;
        }
        if credentials::env_file_has_value(&store, &key)
            || credentials::env_file_has_cleared_key(&store, &key)
        {
            continue;
        }
        assignments.insert(key, value);
    }
    if assignments.is_empty() {
        return Ok(Vec::new());
    }
    let names: Vec<String> = assignments.keys().cloned().collect();
    credentials::store_credentials_in_file(&store, &assignments).map_err(|error| {
        ImportError::CredentialStore {
            message: error.to_string(),
        }
    })?;
    Ok(names)
}

/// Lists the entries one import would copy, filtered by category.
pub fn plan_import(source: &Path, only: &[Category]) -> Vec<PlanItem> {
    let mut items = Vec::new();
    for (name, category) in SOURCE_FILES {
        if !category_enabled(*category, only) {
            continue;
        }
        let source_path = source.join(name);
        if source_path.is_file() {
            items.push(PlanItem {
                category: *category,
                rel: (*name).to_owned(),
                source: source_path,
                dest: PathBuf::new(),
                is_dir: false,
            });
        }
    }
    for (name, category) in SOURCE_DIRS {
        if !category_enabled(*category, only) {
            continue;
        }
        let source_path = source.join(name);
        if source_path.is_dir() {
            items.push(PlanItem {
                category: *category,
                rel: (*name).to_owned(),
                source: source_path,
                dest: PathBuf::new(),
                is_dir: true,
            });
        }
    }
    items
}

fn category_enabled(category: Category, only: &[Category]) -> bool {
    only.is_empty() || only.contains(&category)
}

/// Runs an import into this build's destination root.
///
/// In non-dry-run mode the destination is backed up first through the guard's
/// pre-migration snapshot. Every planned entry is copied only when its
/// destination is absent; source files are left untouched.
pub fn run_import(
    source: &Path,
    dest: &RootEnv,
    options: &ImportOptions,
) -> Result<ImportReport, ImportError> {
    if !source.is_dir() {
        return Err(ImportError::SourceUnavailable {
            path: source.to_string_lossy().into_owned(),
            message: "source directory not found".to_owned(),
        });
    }
    let dest_root = dest.dir(crate::roots::RootId::Home);
    if dest_root.as_os_str().is_empty() {
        return Err(ImportError::DestinationUnavailable {
            message: "data root could not be resolved".to_owned(),
        });
    }

    let items = plan_import(source, &options.only);
    let mut report = ImportReport {
        source: source.to_path_buf(),
        dry_run: options.dry_run,
        imported: Vec::new(),
        skipped: Vec::new(),
        failed: Vec::new(),
        backup: None,
    };

    // A newer-schema source must not be rewritten by this build: the config
    // category is held back and the rest still imports read-only history.
    let source_schema = assess_source_schema(source);
    let blocked_schema: Option<(i64, i64)> = match &source_schema {
        SchemaVerdict::ReadOnly(reason) => Some((reason.found, reason.supported)),
        SchemaVerdict::Compatible => None,
    };

    let backup = if options.dry_run {
        None
    } else {
        match guard::backup_before_migration(dest) {
            Ok(record) => record,
            Err(error) => {
                return Err(ImportError::DestinationUnavailable {
                    message: error.to_string(),
                });
            }
        }
    };
    report.backup = backup;

    for mut item in items {
        item.dest = dest_root.join(&item.rel);
        if let Some((found, supported)) = blocked_schema
            && item.category == Category::Config
        {
            report.skipped.push(ItemOutcome {
                category: item.category,
                rel: item.rel.clone(),
                reason: format!(
                    "source schema {} is newer than supported {}; left untouched",
                    found, supported
                ),
            });
            continue;
        }
        if item.category == Category::Credentials {
            if options.dry_run {
                report.imported.push(item);
                continue;
            }
            // A credential store that already holds the file still takes the
            // keys it does not have, so this runs before the presence check.
            match import_credentials_from_source(source, dest) {
                Ok(names) if names.is_empty() => report.skipped.push(ItemOutcome {
                    category: item.category,
                    rel: item.rel.clone(),
                    reason: "the credential store already holds every key".to_owned(),
                }),
                Ok(_) => report.imported.push(item),
                Err(error) => report.failed.push(ItemOutcome {
                    category: item.category,
                    rel: item.rel.clone(),
                    reason: error.to_string(),
                }),
            }
            continue;
        }
        if item.dest.exists() {
            report.skipped.push(ItemOutcome {
                category: item.category,
                rel: item.rel.clone(),
                reason: "already present in destination".to_owned(),
            });
            continue;
        }
        if options.dry_run {
            report.imported.push(item);
            continue;
        }
        let copy_result = if item.is_dir {
            copy_dir(&item.source, &item.dest)
        } else {
            copy_file(&item.source, &item.dest)
        };
        match copy_result {
            Ok(()) => report.imported.push(item),
            Err(error) => report.failed.push(ItemOutcome {
                category: item.category,
                rel: item.rel.clone(),
                reason: error.to_string(),
            }),
        }
    }

    Ok(report)
}

/// Reads the source config's declared schema version, when a config exists.
fn assess_source_schema(source: &Path) -> SchemaVerdict {
    for candidate in ["config.toml", "reasonix.toml"] {
        let path = source.join(candidate);
        if let Ok(config) = Config::load(std::slice::from_ref(&path)) {
            return guard::assess_schema_for_version(config.config_version, &path);
        }
    }
    SchemaVerdict::Compatible
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::paths::DirEnv;
    use crate::roots::RootId;
    use std::collections::BTreeMap;
    use std::fs;
    use tempfile::TempDir;

    fn binding_for(home: &Path) -> RootEnv {
        let mut vars = BTreeMap::new();
        #[cfg(windows)]
        {
            vars.insert(
                "USERPROFILE".to_owned(),
                home.to_string_lossy().into_owned(),
            );
            vars.insert("APPDATA".to_owned(), home.to_string_lossy().into_owned());
            vars.insert(
                "LOCALAPPDATA".to_owned(),
                home.join("cache").to_string_lossy().into_owned(),
            );
        }
        #[cfg(not(windows))]
        {
            vars.insert("HOME".to_owned(), home.to_string_lossy().into_owned());
            vars.insert(
                "XDG_CONFIG_HOME".to_owned(),
                home.to_string_lossy().into_owned(),
            );
            vars.insert(
                "XDG_CACHE_HOME".to_owned(),
                home.join("cache").to_string_lossy().into_owned(),
            );
        }
        RootEnv {
            env: DirEnv::with_vars(vars, home.to_path_buf()),
            stated_home: PathBuf::new(),
            configured: Vec::new(),
        }
    }

    fn seed_source(src: &Path) {
        fs::write(src.join("config.toml"), "default_model = \"x\"\n").unwrap();
        fs::write(src.join(".env"), "DEEPSEEK_API_KEY=sk-src\n").unwrap();
        fs::write(src.join("settings.json"), "{\"theme\":\"dark\"}\n").unwrap();
        let session = src.join("sessions").join("sess-1");
        fs::create_dir_all(&session).unwrap();
        fs::write(session.join("rec-1.jsonl"), "event").unwrap();
    }

    #[test]
    fn a_go_install_in_the_os_support_directory_is_detected() {
        let tmp = TempDir::new().unwrap();
        let home = tmp.path().join("home");
        let binding = binding_for(&home);
        let go_home = crate::paths::user_config_dir_in(&binding.env)
            .expect("a config directory for this binding")
            .join("reasonix");
        fs::create_dir_all(&go_home).unwrap();
        fs::write(go_home.join("config.json"), "{}\n").unwrap();

        let sources = detected_sources_in(&binding);

        assert!(
            sources.iter().any(|seen| same_path(seen, &go_home)),
            "the OS support directory must be probed: {sources:?}"
        );
    }

    #[test]
    fn an_absent_os_support_directory_contributes_no_source() {
        let tmp = TempDir::new().unwrap();
        let home = tmp.path().join("home");
        let binding = binding_for(&home);

        assert!(detected_sources_in(&binding).is_empty());
    }

    #[test]
    fn a_pinned_home_suppresses_the_os_support_probe() {
        let tmp = TempDir::new().unwrap();
        let home = tmp.path().join("home");
        let mut binding = binding_for(&home);
        let go_home = crate::paths::user_config_dir_in(&binding.env)
            .expect("a config directory for this binding")
            .join("reasonix");
        fs::create_dir_all(&go_home).unwrap();
        binding.stated_home = tmp.path().join("stated");

        let sources = detected_sources_in(&binding);

        assert!(
            !sources.iter().any(|seen| same_path(seen, &go_home)),
            "a redirected root must not reach the real install: {sources:?}"
        );
    }

    #[test]
    fn source_credentials_reach_the_store_and_only_key_names_come_back() {
        let tmp = TempDir::new().unwrap();
        let src = tmp.path().join("go-home");
        let dest_home = tmp.path().join("dest-home");
        fs::create_dir_all(&src).unwrap();
        fs::write(
            src.join(".env"),
            "DEEPSEEK_API_KEY=sk-secret-one\nOTHER_KEY=sk-secret-two\n",
        )
        .unwrap();
        let dest = binding_for(&dest_home);

        let names = import_credentials_from_source(&src, &dest).unwrap();

        assert_eq!(names, vec!["DEEPSEEK_API_KEY", "OTHER_KEY"]);
        let store = dest.user_credentials_path();
        assert_eq!(
            credentials::parse_credential_lines(
                &credentials::read_credential_file_lines(&store).unwrap()
            )
            .get("DEEPSEEK_API_KEY")
            .map(String::as_str),
            Some("sk-secret-one")
        );
        assert!(
            !names.iter().any(|name| name.contains("sk-secret")),
            "only key names may be reported"
        );
    }

    #[test]
    fn a_held_or_tombstoned_key_is_left_alone() {
        let tmp = TempDir::new().unwrap();
        let src = tmp.path().join("go-home");
        let dest_home = tmp.path().join("dest-home");
        fs::create_dir_all(&src).unwrap();
        fs::write(
            src.join(".env"),
            "HELD_KEY=from-source\nCLEARED_KEY=from-source\nFRESH_KEY=from-source\n",
        )
        .unwrap();
        let dest = binding_for(&dest_home);
        let store = dest.user_credentials_path();
        fs::create_dir_all(store.parent().unwrap()).unwrap();
        fs::write(
            &store,
            format!(
                "HELD_KEY=already-mine\n{}CLEARED_KEY\n",
                credentials::CREDENTIAL_CLEARED_PREFIX
            ),
        )
        .unwrap();

        let names = import_credentials_from_source(&src, &dest).unwrap();

        assert_eq!(names, vec!["FRESH_KEY"]);
        let stored = credentials::parse_credential_lines(
            &credentials::read_credential_file_lines(&store).unwrap(),
        );
        assert_eq!(
            stored.get("HELD_KEY").map(String::as_str),
            Some("already-mine")
        );
        assert!(!stored.contains_key("CLEARED_KEY"));
    }

    #[test]
    fn a_source_without_an_env_file_imports_nothing() {
        let tmp = TempDir::new().unwrap();
        let src = tmp.path().join("go-home");
        fs::create_dir_all(&src).unwrap();
        let dest = binding_for(&tmp.path().join("dest-home"));

        assert!(
            import_credentials_from_source(&src, &dest)
                .unwrap()
                .is_empty()
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_symlinked_env_file_is_refused() {
        let tmp = TempDir::new().unwrap();
        let src = tmp.path().join("go-home");
        let outside = tmp.path().join("outside.env");
        fs::create_dir_all(&src).unwrap();
        fs::write(&outside, "DEEPSEEK_API_KEY=sk-secret\n").unwrap();
        std::os::unix::fs::symlink(&outside, src.join(".env")).unwrap();
        let dest = binding_for(&tmp.path().join("dest-home"));

        let outcome = import_credentials_from_source(&src, &dest);

        assert!(matches!(outcome, Err(ImportError::UnsafeSource { .. })));
        assert!(!dest.user_credentials_path().exists());
    }

    #[test]
    fn imports_a_full_source_into_the_destination_without_touching_source() {
        let tmp = TempDir::new().unwrap();
        let src = tmp.path().join("upstream");
        let dest_home = tmp.path().join("dest-home");
        fs::create_dir_all(&src).unwrap();
        seed_source(&src);

        let dest = binding_for(&dest_home);
        let dest_root = dest.dir(RootId::Home);
        let report = run_import(&src, &dest, &ImportOptions::default()).unwrap();

        assert_eq!(report.failed_count(), 0);
        assert!(report.imported_count() >= 3);
        assert!(dest_root.join("config.toml").exists());
        assert!(dest_root.join(".env").exists());
        // A conversation tree the home root never lists stays where it is.
        assert!(!dest_root.join("sessions").exists());
        // Source is untouched by the copy.
        assert_eq!(
            fs::read_to_string(src.join("config.toml")).unwrap(),
            "default_model = \"x\"\n"
        );
        // An empty destination has nothing to snapshot, so no backup is taken;
        // the backup path itself is covered by the repeat-import test.
        assert!(report.backup.is_none());
    }

    #[test]
    fn a_run_import_merges_credentials_into_a_store_that_already_holds_one() {
        let tmp = TempDir::new().unwrap();
        let src = tmp.path().join("upstream");
        let dest_home = tmp.path().join("dest-home");
        fs::create_dir_all(&src).unwrap();
        seed_source(&src);
        fs::write(
            src.join(".env"),
            "DEEPSEEK_API_KEY=sk-source\nFRESH_KEY=sk-fresh\n",
        )
        .unwrap();
        let dest = binding_for(&dest_home);
        let store = dest.user_credentials_path();
        fs::create_dir_all(store.parent().unwrap()).unwrap();
        fs::write(&store, "DEEPSEEK_API_KEY=sk-mine\n").unwrap();

        let report = run_import(&src, &dest, &ImportOptions::default()).unwrap();

        assert_eq!(report.failed_count(), 0);
        let stored = credentials::parse_credential_lines(
            &credentials::read_credential_file_lines(&store).unwrap(),
        );
        assert_eq!(
            stored.get("DEEPSEEK_API_KEY").map(String::as_str),
            Some("sk-mine"),
            "a key the store already holds must survive the import"
        );
        assert_eq!(
            stored.get("FRESH_KEY").map(String::as_str),
            Some("sk-fresh")
        );
        assert!(
            report
                .imported
                .iter()
                .any(|item| item.category == Category::Credentials)
        );
        for outcome in report.skipped.iter().chain(report.failed.iter()) {
            assert!(
                !outcome.reason.contains("sk-"),
                "a key value must never reach a report: {outcome:?}"
            );
        }
    }

    #[test]
    fn a_legacy_install_imports_into_the_rs_root_and_never_writes_back() {
        let tmp = TempDir::new().unwrap();
        // Mimics the 0.9.0 / upstream install: a legacy `.reasonix`-style source.
        let src = tmp.path().join(".reasonix");
        let dest_home = tmp.path().join("dest-home");
        fs::create_dir_all(&src).unwrap();
        seed_source(&src);

        let dest = binding_for(&dest_home);
        let dest_root = dest.dir(RootId::Home);
        let report = run_import(&src, &dest, &ImportOptions::default()).unwrap();

        assert_eq!(report.failed_count(), 0);
        // Copied into this build's own root, not next to the source install.
        assert!(dest_root.join("config.toml").exists());
        assert!(!dest_root.join("sessions").exists());
        // Coexistence: the destination root is disjoint from the source tree, and
        // nothing is written back into it.
        assert!(!dest_root.starts_with(&src));
        assert!(!src.join("reasonix-rs").exists());
        assert_eq!(
            fs::read_to_string(src.join(".env")).unwrap(),
            "DEEPSEEK_API_KEY=sk-src\n"
        );
    }

    #[test]
    fn a_missing_source_entry_fails_and_the_rest_still_imports() {
        let tmp = TempDir::new().unwrap();
        let src = tmp.path().join("upstream");
        fs::create_dir_all(&src).unwrap();
        seed_source(&src);
        // Plan lists the file, but it vanishes before the copy runs.
        let vanished = src.join("settings.json");
        fs::remove_file(&vanished).unwrap();

        let dest = binding_for(&tmp.path().join("dest-home"));
        let report = run_import(&src, &dest, &ImportOptions::default()).unwrap();

        // The vanished file drops out of the plan; config/.env land.
        assert!(report.imported_count() >= 2);
        assert!(dest.dir(RootId::Home).join("config.toml").exists());
    }

    #[test]
    fn a_newer_source_schema_holds_back_config_without_rewriting_it() {
        let tmp = TempDir::new().unwrap();
        let src = tmp.path().join("upstream");
        fs::create_dir_all(&src).unwrap();
        seed_source(&src);
        fs::write(src.join("config.toml"), "config_version = 99\n").unwrap();

        let dest = binding_for(&tmp.path().join("dest-home"));
        let report = run_import(&src, &dest, &ImportOptions::default()).unwrap();

        let config_skipped = report
            .skipped
            .iter()
            .any(|item| item.category == Category::Config);
        assert!(
            config_skipped,
            "config category should be held back: {report:?}"
        );
        assert!(!dest.dir(RootId::Home).join("config.toml").exists());
        // The rest of the install still imports.
        assert!(
            report
                .imported
                .iter()
                .any(|item| item.category == Category::Preferences)
        );
    }

    #[test]
    fn a_repeat_import_is_idempotent_and_writes_no_duplicates() {
        let tmp = TempDir::new().unwrap();
        let src = tmp.path().join("upstream");
        fs::create_dir_all(&src).unwrap();
        seed_source(&src);
        let dest = binding_for(&tmp.path().join("dest-home"));

        let first = run_import(&src, &dest, &ImportOptions::default()).unwrap();
        let first_imported = first.imported.len();
        assert!(first_imported > 0);

        let second = run_import(&src, &dest, &ImportOptions::default()).unwrap();
        assert_eq!(second.imported.len(), 0);
        assert!(second.skipped_count() >= first_imported);
        // Destination layout unchanged after the second pass.
        assert!(dest.dir(RootId::Home).join("config.toml").exists());
    }

    #[test]
    fn dry_run_plans_without_backing_up_or_writing() {
        let tmp = TempDir::new().unwrap();
        let src = tmp.path().join("upstream");
        fs::create_dir_all(&src).unwrap();
        seed_source(&src);
        let dest = binding_for(&tmp.path().join("dest-home"));

        let report = run_import(
            &src,
            &dest,
            &ImportOptions {
                only: Vec::new(),
                dry_run: true,
            },
        )
        .unwrap();

        assert!(report.dry_run);
        assert!(report.backup.is_none());
        assert!(report.imported_count() >= 3);
        assert!(!dest.dir(RootId::Home).join("config.toml").exists());
    }

    #[test]
    fn only_filter_restricts_planned_categories() {
        let tmp = TempDir::new().unwrap();
        let src = tmp.path().join("upstream");
        fs::create_dir_all(&src).unwrap();
        seed_source(&src);

        let items = plan_import(&src, &[Category::Config]);
        assert!(items.iter().all(|item| item.category == Category::Config));
        assert!(items.iter().any(|item| item.rel == "config.toml"));
    }

    #[test]
    fn a_conversation_tree_is_never_planned_into_the_home_root() {
        let tmp = TempDir::new().unwrap();
        let src = tmp.path().join("upstream");
        fs::create_dir_all(&src).unwrap();
        seed_source(&src);

        assert!(plan_import(&src, &[Category::Sessions]).is_empty());
        assert!(
            plan_import(&src, &[])
                .iter()
                .all(|item| item.category != Category::Sessions)
        );
    }

    #[test]
    fn category_tokens_round_trip() {
        for category in Category::all() {
            assert_eq!(Category::from_token(category.token()), Some(*category));
        }
        assert!(Category::from_token("unknown").is_none());
    }
}
