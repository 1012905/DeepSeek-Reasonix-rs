//! Data-root safety guard: pre-migration backup, schema-version read-only gate,
//! and same-machine coexistence notice.
//!
//! The legacy import in [`crate::migration`] owns the format conversion; this
//! module sits in front of it. It snapshots what the import would touch before
//! any write, refuses writes to data a newer build wrote, and records one-time
//! notices. Probed sources are read, never deleted; a migration failure rolls
//! back from the snapshot and leaves the backup in place.

use std::path::{Path, PathBuf};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::model::FRESH_CONFIG_VERSION;
use crate::roots::{RootEnv, RootId};
use crate::support::{SUPPORT_ITEMS, copy_dir, copy_file};

/// Directory prefix of one pre-migration snapshot: `backup-<UTC timestamp>`.
const BACKUP_DIR_PREFIX: &str = "backup-";
/// Guard state under the state root: one-time markers this module owns.
const GUARD_STATE_DIR: &str = "data-guard";
/// Marker recording that this root has already been snapshotted once.
const BACKUP_MARKER_FILE: &str = "backup-migration-v1";
/// Marker recording the coexistence notice has already been shown once.
const COEXISTENCE_MARKER_FILE: &str = "coexistence-notice-v1";
/// Snapshot manifest inside a backup directory.
const MANIFEST_FILE: &str = "MANIFEST.json";
/// Manifest format this guard writes; a reader refuses a newer manifest.
const MANIFEST_SCHEMA: i64 = 1;

/// Home-root files a snapshot captures when present.
const HOME_FILES: [&str; 4] = ["config.toml", ".env", "settings.json", "hooks.json"];

/// Why a guard operation could not proceed. Each variant carries an identity
/// the caller branches on, never a sentence to match.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum GuardError {
    /// The data root could not be resolved, so there is nothing to guard.
    #[error("resolve data root: {message}")]
    NoRoot { message: String },
    /// A probed entry could not be read.
    #[error("probe {path}: {message}")]
    Probe { path: String, message: String },
    /// Snapshotting one entry into the backup failed.
    #[error("backup copy {rel}: {message}")]
    BackupCopy { rel: String, message: String },
    /// The on-disk schema is newer than what this build supports.
    #[error("schema newer than supported: found {found}, supported {supported} ({source_path})")]
    SchemaTooNew {
        found: i64,
        supported: i64,
        source_path: String,
    },
    /// A write was refused because the data root is read-only.
    #[error("write refused: data is read-only")]
    ReadOnly,
    /// Restoring a snapshot failed; the backup directory is kept either way.
    #[error("rollback {backup}: {message}")]
    Rollback { backup: String, message: String },
}

/// Why the data root is held read-only, in terms the UI can show verbatim.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReadOnlyReason {
    /// Schema version the on-disk data declares.
    pub found: i64,
    /// Highest schema version this build can write.
    pub supported: i64,
    /// File the version was read from, for diagnostics.
    pub source: String,
}

impl ReadOnlyReason {
    /// User-readable explanation: what happened, what to do about it.
    pub fn message(&self) -> String {
        format!(
            "Detected data written by a newer Reasonix version (schema {}, this build supports {}). \
             Back up your data or install the matching version; this session is read-only.",
            self.found, self.supported
        )
    }
}

/// Outcome of the schema-version check against the on-disk data.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SchemaVerdict {
    /// Data this build can read and write.
    Compatible,
    /// Data written by a newer build: read-only, writes are refused.
    ReadOnly(ReadOnlyReason),
}

impl SchemaVerdict {
    /// The read-only reason, when the verdict is read-only.
    pub fn read_only_reason(&self) -> Option<&ReadOnlyReason> {
        match self {
            Self::Compatible => None,
            Self::ReadOnly(reason) => Some(reason),
        }
    }

    /// Whether any write to this data root must be refused.
    pub fn is_read_only(&self) -> bool {
        self.read_only_reason().is_some()
    }
}

/// One existing entry a snapshot would capture, relative to the data root.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProbeEntry {
    /// Path inside the backup directory the entry lands under.
    pub rel: String,
    /// Absolute source captured at probe time.
    pub source: PathBuf,
    /// Whether the source is a directory tree.
    pub is_dir: bool,
}

/// What the probe found under the data root.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProbeReport {
    /// Resolved data root; empty when it could not be resolved.
    pub root: PathBuf,
    /// Existing entries eligible for a snapshot, in probe order.
    pub entries: Vec<ProbeEntry>,
}

/// One snapshot entry, recorded in the backup manifest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackupEntryRecord {
    /// Path inside the backup directory.
    pub rel: String,
    /// Absolute source captured at backup time.
    pub source: String,
    /// Whether the source was a directory tree.
    pub is_dir: bool,
}

/// A completed pre-migration snapshot, ready to roll back from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackupRecord {
    /// Snapshot directory under the data root.
    pub dir: PathBuf,
    /// Data root the snapshot was taken from.
    pub root: PathBuf,
    /// Entries captured, in manifest order.
    pub entries: Vec<BackupEntryRecord>,
    /// Config schema version observed at backup time, when a config existed.
    pub schema_version: Option<i64>,
    /// RFC 3339 UTC instant the snapshot was taken.
    pub created_at: String,
}

#[derive(Serialize, Deserialize)]
struct Manifest {
    manifest_schema: i64,
    created_at: String,
    root: String,
    entries: Vec<BackupEntryRecord>,
}

/// In-memory write gate for one launch: derived from the schema verdict.
#[derive(Debug, Clone, Default)]
pub struct GuardState {
    read_only: Option<ReadOnlyReason>,
}

impl GuardState {
    /// A writable guard state for a fresh install.
    pub fn writable() -> Self {
        Self::default()
    }

    /// Derives the gate from a schema verdict.
    pub fn from_verdict(verdict: &SchemaVerdict) -> Self {
        Self {
            read_only: verdict.read_only_reason().cloned(),
        }
    }

    /// Whether this launch must refuse every write.
    pub fn is_read_only(&self) -> bool {
        self.read_only.is_some()
    }

    /// The read-only reason, when present.
    pub fn reason(&self) -> Option<&ReadOnlyReason> {
        self.read_only.as_ref()
    }

    /// Refuses a write when the data root is read-only.
    pub fn assert_writable(&self) -> Result<(), GuardError> {
        match &self.read_only {
            Some(reason) => Err(GuardError::SchemaTooNew {
                found: reason.found,
                supported: reason.supported,
                source_path: reason.source.clone(),
            }),
            None => Ok(()),
        }
    }
}

/// Known upstream process names. This build's own host binary
/// (`reasonix-studio-host`) deliberately does not match: it is this launch,
/// not another install.
const UPSTREAM_BINARY_NAMES: [&str; 4] = [
    "reasonix",
    "reasonix.exe",
    "reasonix-studio",
    "reasonix-studio.exe",
];

/// Same-machine coexistence probe result.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CoexistenceReport {
    /// Another Reasonix install exists on this machine.
    pub other_installed: bool,
    /// Another Reasonix process is running right now.
    pub other_running: bool,
}

impl CoexistenceReport {
    /// Whether any coexistence signal was detected.
    pub fn present(&self) -> bool {
        self.other_installed || self.other_running
    }
}

/// Probes a same-machine install and process coexistence. Process names and
/// install candidates are supplied by the caller so this stays testable and
/// platform-neutral.
pub fn probe_coexistence(running: &[String], install_candidates: &[PathBuf]) -> CoexistenceReport {
    let other_installed = install_candidates
        .iter()
        .any(|path| !path.as_os_str().is_empty() && path.exists());
    let other_running = running.iter().any(|name| {
        let normalized = name.trim().to_ascii_lowercase();
        UPSTREAM_BINARY_NAMES
            .iter()
            .any(|upstream| normalized == *upstream || normalized == format!("{upstream}.exe"))
    });
    CoexistenceReport {
        other_installed,
        other_running,
    }
}

/// The state directory one-time guard markers live under.
fn guard_state_dir(binding: &RootEnv) -> PathBuf {
    let state = binding.dir(RootId::State);
    if !state.as_os_str().is_empty() {
        return state.join(GUARD_STATE_DIR);
    }
    binding.dir(RootId::Home).join(GUARD_STATE_DIR)
}

/// Lists existing home-root and legacy entries eligible for a snapshot.
pub fn probe_root(binding: &RootEnv) -> ProbeReport {
    let root = binding.dir(RootId::Home);
    let mut report = ProbeReport {
        root: root.clone(),
        entries: Vec::new(),
    };
    if root.as_os_str().is_empty() {
        return report;
    }
    for name in HOME_FILES {
        let source = root.join(name);
        if let Ok(info) = std::fs::metadata(&source)
            && info.is_file()
        {
            report.entries.push(ProbeEntry {
                rel: (*name).to_owned(),
                source,
                is_dir: false,
            });
        }
    }
    for name in SUPPORT_ITEMS {
        let source = root.join(name);
        if let Ok(info) = std::fs::metadata(&source)
            && info.is_dir()
        {
            report.entries.push(ProbeEntry {
                rel: (*name).to_owned(),
                source,
                is_dir: true,
            });
        }
    }
    let legacy_json = binding.legacy_config_path();
    if !legacy_json.as_os_str().is_empty()
        && let Ok(info) = std::fs::metadata(&legacy_json)
        && info.is_file()
    {
        report.entries.push(ProbeEntry {
            rel: "legacy/config.json".to_owned(),
            source: legacy_json,
            is_dir: false,
        });
    }
    report
}

/// Snapshots the probed data root before the legacy import runs.
///
/// The first call copies every existing entry into
/// `<root>/backup-<UTC timestamp>/` and records a one-time marker. Later
/// calls are a no-op: they neither duplicate the backup nor rewrite the
/// marker. Sources are read, never modified or deleted.
pub fn backup_before_migration(binding: &RootEnv) -> Result<Option<BackupRecord>, GuardError> {
    let root = binding.dir(RootId::Home);
    if root.as_os_str().is_empty() {
        return Ok(None);
    }
    let marker = guard_state_dir(binding).join(BACKUP_MARKER_FILE);
    if let Some(dir) = prior_backup_dir(&marker)
        && dir.exists()
    {
        return Ok(None);
    }

    let report = probe_root(binding);
    if report.entries.is_empty() {
        return Ok(None);
    }

    let now = Utc::now();
    let dir = root.join(backup_dir_name(&now));
    std::fs::create_dir_all(&dir).map_err(|error| GuardError::NoRoot {
        message: error.to_string(),
    })?;

    let mut entries = Vec::with_capacity(report.entries.len());
    for entry in &report.entries {
        let target = dir.join(&entry.rel);
        if entry.is_dir {
            copy_dir(&entry.source, &target).map_err(|error| GuardError::BackupCopy {
                rel: entry.rel.clone(),
                message: error.to_string(),
            })?;
        } else {
            copy_file(&entry.source, &target).map_err(|error| GuardError::BackupCopy {
                rel: entry.rel.clone(),
                message: error.to_string(),
            })?;
        }
        entries.push(BackupEntryRecord {
            rel: entry.rel.clone(),
            source: entry.source.to_string_lossy().into_owned(),
            is_dir: entry.is_dir,
        });
    }

    let schema_version = observed_schema_version(binding);
    let created_at = now.to_rfc3339();
    let manifest = Manifest {
        manifest_schema: MANIFEST_SCHEMA,
        created_at: created_at.clone(),
        root: root.to_string_lossy().into_owned(),
        entries: entries.clone(),
    };
    write_manifest(&dir, &manifest)?;

    if let Some(parent) = marker.parent() {
        std::fs::create_dir_all(parent).map_err(|error| GuardError::NoRoot {
            message: error.to_string(),
        })?;
    }
    std::fs::write(&marker, dir.to_string_lossy().as_bytes()).map_err(|error| {
        GuardError::NoRoot {
            message: error.to_string(),
        }
    })?;

    Ok(Some(BackupRecord {
        dir,
        root,
        entries,
        schema_version,
        created_at,
    }))
}

/// Restores a snapshot over the data root after a failed migration.
///
/// Entries are copied back from the backup; the backup directory itself is
/// kept so the user can inspect or re-copy it later.
pub fn restore_backup(record: &BackupRecord) -> Result<(), GuardError> {
    let manifest_path = record.dir.join(MANIFEST_FILE);
    let manifest: Manifest = match std::fs::read(&manifest_path) {
        Ok(body) => serde_json::from_slice(&body).map_err(|error| GuardError::Rollback {
            backup: record.dir.to_string_lossy().into_owned(),
            message: error.to_string(),
        })?,
        Err(error) => {
            return Err(GuardError::Rollback {
                backup: record.dir.to_string_lossy().into_owned(),
                message: error.to_string(),
            });
        }
    };
    if manifest.manifest_schema > MANIFEST_SCHEMA {
        return Err(GuardError::Rollback {
            backup: record.dir.to_string_lossy().into_owned(),
            message: format!("unsupported manifest schema {}", manifest.manifest_schema),
        });
    }
    for entry in &manifest.entries {
        let source = record.dir.join(&entry.rel);
        let target = record.root.join(&entry.rel);
        let result = if entry.is_dir {
            copy_dir(&source, &target)
        } else {
            copy_file(&source, &target)
        };
        result.map_err(|error| GuardError::Rollback {
            backup: record.dir.to_string_lossy().into_owned(),
            message: format!("{}: {error}", entry.rel),
        })?;
    }
    Ok(())
}

/// Builds the schema verdict for an already-read config version, used by
/// callers that load a source outside the process root.
pub fn assess_schema_for_version(found: i64, source: &Path) -> SchemaVerdict {
    if found > FRESH_CONFIG_VERSION {
        SchemaVerdict::ReadOnly(ReadOnlyReason {
            found,
            supported: FRESH_CONFIG_VERSION,
            source: source.to_string_lossy().into_owned(),
        })
    } else {
        SchemaVerdict::Compatible
    }
}

/// Assesses the on-disk config schema against what this build supports.
///
/// A missing or unreadable file stays compatible: the lenient loader already
/// falls back to defaults, and a corrupt legacy file must not lock the root.
pub fn assess_schema(binding: &RootEnv) -> SchemaVerdict {
    let path = binding.user_config_path();
    if path.as_os_str().is_empty() {
        return SchemaVerdict::Compatible;
    }
    let Ok(config) = crate::model::Config::load(std::slice::from_ref(&path)) else {
        return SchemaVerdict::Compatible;
    };
    if config.config_version > FRESH_CONFIG_VERSION {
        SchemaVerdict::ReadOnly(ReadOnlyReason {
            found: config.config_version,
            supported: FRESH_CONFIG_VERSION,
            source: path.to_string_lossy().into_owned(),
        })
    } else {
        SchemaVerdict::Compatible
    }
}

/// Re-checks the on-disk schema and refuses when the root is read-only.
pub fn assert_root_writable(binding: &RootEnv) -> Result<(), GuardError> {
    match assess_schema(binding) {
        SchemaVerdict::Compatible => Ok(()),
        SchemaVerdict::ReadOnly(reason) => Err(GuardError::SchemaTooNew {
            found: reason.found,
            supported: reason.supported,
            source_path: reason.source,
        }),
    }
}

/// Whether the coexistence notice has not been shown for a detected peer.
pub fn coexistence_notice_pending(binding: &RootEnv, report: &CoexistenceReport) -> bool {
    report.present() && coexistence_marker(binding).metadata().is_err()
}

/// Records that the coexistence notice has been shown once.
pub fn mark_coexistence_notice_shown(binding: &RootEnv) -> Result<(), GuardError> {
    let marker = coexistence_marker(binding);
    if let Some(parent) = marker.parent() {
        std::fs::create_dir_all(parent).map_err(|error| GuardError::NoRoot {
            message: error.to_string(),
        })?;
    }
    std::fs::write(&marker, b"v1\n").map_err(|error| GuardError::NoRoot {
        message: error.to_string(),
    })
}

fn coexistence_marker(binding: &RootEnv) -> PathBuf {
    guard_state_dir(binding).join(COEXISTENCE_MARKER_FILE)
}

/// Reads the backup directory recorded by a prior successful snapshot.
fn prior_backup_dir(marker: &Path) -> Option<PathBuf> {
    let body = std::fs::read_to_string(marker).ok()?;
    let trimmed = body.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(PathBuf::from(trimmed))
    }
}

/// Highest config schema version observed on disk, when a config existed.
fn observed_schema_version(binding: &RootEnv) -> Option<i64> {
    let path = binding.user_config_path();
    if path.as_os_str().is_empty() {
        return None;
    }
    let config = crate::model::Config::load(&[path]).ok()?;
    Some(config.config_version)
}

/// Writes the snapshot manifest atomically enough for a rollback to read it.
fn write_manifest(dir: &Path, manifest: &Manifest) -> Result<(), GuardError> {
    let body = serde_json::to_vec_pretty(manifest).map_err(|error| GuardError::BackupCopy {
        rel: MANIFEST_FILE.to_owned(),
        message: error.to_string(),
    })?;
    let path = dir.join(MANIFEST_FILE);
    std::fs::write(&path, body).map_err(|error| GuardError::BackupCopy {
        rel: MANIFEST_FILE.to_owned(),
        message: error.to_string(),
    })
}

/// The backup directory name for one UTC instant.
fn backup_dir_name(now: &DateTime<Utc>) -> String {
    format!("{BACKUP_DIR_PREFIX}{}", now.format("%Y%m%d-%H%M%S-%3f"))
}

// Test-only helpers live beside the module so the probe and backup run against
// an isolated home instead of the real profile.
#[cfg(test)]
mod tests {
    use super::*;
    use crate::paths::DirEnv;
    use crate::roots::RootId;
    use std::collections::BTreeMap;
    use std::path::PathBuf;

    fn setup() -> (RootEnv, tempfile::TempDir) {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        let config = tmp.path().join("config");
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
        std::fs::create_dir_all(binding.dir(RootId::Home)).unwrap();
        (binding, tmp)
    }

    fn home(binding: &RootEnv) -> PathBuf {
        binding.dir(RootId::Home)
    }

    fn backup_dirs(root: &Path) -> Vec<PathBuf> {
        std::fs::read_dir(root)
            .unwrap()
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .filter(|path| {
                path.file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| name.starts_with(BACKUP_DIR_PREFIX))
            })
            .collect()
    }

    #[test]
    fn backup_snapshots_home_and_legacy_entries_and_keeps_sources() {
        let (binding, _keep) = setup();
        let root = home(&binding);
        std::fs::write(root.join("config.toml"), "default_model = \"x\"\n").unwrap();
        std::fs::write(root.join(".env"), "DEEPSEEK_API_KEY=sk-old\n").unwrap();
        std::fs::create_dir_all(root.join("sessions")).unwrap();
        std::fs::write(root.join("sessions").join("one.json"), "entry").unwrap();
        let legacy = binding.legacy_config_path();
        std::fs::create_dir_all(legacy.parent().unwrap()).unwrap();
        std::fs::write(&legacy, r#"{"apiKey":"sk-legacy"}"#).unwrap();

        let record = backup_before_migration(&binding)
            .unwrap()
            .expect("first run backs up");
        let rels: Vec<&str> = record.entries.iter().map(|e| e.rel.as_str()).collect();
        assert!(rels.contains(&"config.toml"));
        assert!(rels.contains(&".env"));
        assert!(rels.contains(&"sessions"));
        assert!(rels.contains(&"legacy/config.json"));

        assert!(record.dir.join("MANIFEST.json").exists());
        assert!(record.dir.join("sessions/one.json").exists());
        // Sources are untouched by the snapshot.
        assert_eq!(
            std::fs::read_to_string(root.join("config.toml")).unwrap(),
            "default_model = \"x\"\n"
        );
        assert_eq!(
            std::fs::read_to_string(&legacy).unwrap(),
            r#"{"apiKey":"sk-legacy"}"#
        );
    }

    #[test]
    fn the_second_backup_run_is_a_noop_with_no_duplicate_dir() {
        let (binding, _keep) = setup();
        let root = home(&binding);
        std::fs::write(root.join("config.toml"), "language = \"en\"\n").unwrap();

        let first = backup_before_migration(&binding)
            .unwrap()
            .expect("first backup");
        let second = backup_before_migration(&binding).unwrap();
        assert!(second.is_none(), "second run must not snapshot again");
        assert_eq!(backup_dirs(&root).len(), 1, "no duplicate backup directory");
        assert_eq!(first.entries.len(), 1);
    }

    #[test]
    fn a_corrupt_legacy_config_json_does_not_crash_the_guard() {
        let (binding, _keep) = setup();
        let legacy = binding.legacy_config_path();
        std::fs::create_dir_all(legacy.parent().unwrap()).unwrap();
        std::fs::write(&legacy, "{ this is not json ").unwrap();

        let report = probe_root(&binding);
        assert!(report.entries.iter().any(|e| e.rel == "legacy/config.json"));
        let record = backup_before_migration(&binding).unwrap();
        assert!(
            record.is_some(),
            "an unreadable legacy source must not abort backup"
        );
    }

    #[test]
    fn a_newer_config_schema_enters_read_only_and_refuses_writes() {
        let (binding, _keep) = setup();
        std::fs::write(home(&binding).join("config.toml"), "config_version = 99\n").unwrap();

        let verdict = assess_schema(&binding);
        let reason = verdict.read_only_reason().expect("read-only verdict");
        assert_eq!(reason.found, 99);
        assert_eq!(reason.supported, FRESH_CONFIG_VERSION);
        assert!(reason.message().contains("newer Reasonix version"));

        let state = GuardState::from_verdict(&verdict);
        assert!(state.is_read_only());
        assert!(state.assert_writable().is_err());
        assert!(assert_root_writable(&binding).is_err());
    }

    #[test]
    fn a_missing_or_older_schema_stays_writable() {
        let (binding, _keep) = setup();
        assert_eq!(assess_schema(&binding), SchemaVerdict::Compatible);
        assert!(assert_root_writable(&binding).is_ok());

        std::fs::write(
            home(&binding).join("config.toml"),
            format!("config_version = {FRESH_CONFIG_VERSION}\n"),
        )
        .unwrap();
        assert_eq!(assess_schema(&binding), SchemaVerdict::Compatible);
        assert!(GuardState::writable().assert_writable().is_ok());
    }

    #[test]
    fn rollback_restores_the_snapshot_and_keeps_the_backup() {
        let (binding, _keep) = setup();
        std::fs::write(home(&binding).join("config.toml"), "original\n").unwrap();
        let record = backup_before_migration(&binding)
            .unwrap()
            .expect("backup before migration");

        std::fs::write(home(&binding).join("config.toml"), "changed\n").unwrap();
        restore_backup(&record).expect("rollback restores the snapshot");
        assert_eq!(
            std::fs::read_to_string(home(&binding).join("config.toml")).unwrap(),
            "original\n"
        );
        // The backup survives the rollback for inspection.
        assert!(record.dir.join("MANIFEST.json").exists());
    }

    #[test]
    fn coexistence_detects_an_upstream_install_and_process_then_marks_the_notice() {
        let (binding, tmp) = setup();
        let install = tmp.path().join("other-install");
        std::fs::create_dir_all(&install).unwrap();

        let report = probe_coexistence(&["reasonix.exe".to_owned()], &[install]);
        assert!(report.present());
        assert!(coexistence_notice_pending(&binding, &report));

        mark_coexistence_notice_shown(&binding).unwrap();
        assert!(!coexistence_notice_pending(&binding, &report));
    }

    #[test]
    fn the_own_host_binary_name_is_not_an_upstream_process() {
        let report = probe_coexistence(&["reasonix-studio-host.exe".to_owned()], &[]);
        assert!(!report.other_running);
        assert!(!report.present());
    }

    #[test]
    fn an_empty_root_backs_up_nothing_and_writes_no_marker() {
        let binding = RootEnv::default();
        assert!(backup_before_migration(&binding).unwrap().is_none());
        assert_eq!(assess_schema(&binding), SchemaVerdict::Compatible);
    }

    #[test]
    fn a_fresh_home_with_no_entries_writes_no_backup_marker() {
        let (binding, _keep) = setup();
        assert!(backup_before_migration(&binding).unwrap().is_none());
        let marker = guard_state_dir(&binding).join(BACKUP_MARKER_FILE);
        assert!(!marker.exists());
    }
}
