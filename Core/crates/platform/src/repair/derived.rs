//! The derived-state reset (Go `internal/platform/repair/derived.go`,
//! docs/contracts/session-format.md §19.6): four derived files the retired
//! desktop shell wrote, quarantined under a UTC stamp so a rebuild starts empty
//! without destroying what was there.

use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;

use chrono::{SecondsFormat, Utc};
use sha2::{Digest, Sha256};

use reasonix_core::{filelock, fileutil};

/// A derived-state target the repair reset knows by name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum DerivedTarget {
    Tabs,
    Projects,
    Window,
    Zoom,
}

impl DerivedTarget {
    /// The name the reset and the plan refer to it by.
    pub fn as_str(self) -> &'static str {
        match self {
            DerivedTarget::Tabs => "tabs",
            DerivedTarget::Projects => "projects",
            DerivedTarget::Window => "window",
            DerivedTarget::Zoom => "zoom",
        }
    }
}

/// How long a repair waits for a competing mutation.
pub const MUTATION_LOCK_WAIT: Duration = Duration::from_secs(5);

/// The quarantine suffix stem: `<path>.reasonix-rebuild-<UTC stamp>`.
pub const REBUILD_SUFFIX: &str = ".reasonix-rebuild-";

/// Why a derived-state reset refused or failed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RebuildError {
    #[error("unknown derived-state target {target:?} (want tabs|projects|window|zoom|all)")]
    UnknownTarget { target: String },
    #[error("lock repair mutations: {reason}")]
    Lock { reason: String },
    #[error(
        "repair plan preview changed since confirmation; re-preview and re-confirm (expected {expected}, got {actual})"
    )]
    PreviewChanged { expected: String, actual: String },
    #[error("prepare derived-state quarantine: {reason}")]
    Prepare { reason: String },
    #[error("commit derived-state undo state: {reason}")]
    Commit { reason: String },
    #[error("commit derived-state undo state: {reason}; confirmed state retained at {quarantine}")]
    CommitRetained { reason: String, quarantine: String },
    #[error("{0}")]
    Io(String),
    #[error(
        "repair plan preview changed since confirmation; target was recreated during quarantine; confirmed state remains at {quarantine}"
    )]
    RecreatedDuringQuarantine { quarantine: String },
}

/// Seams for forcing the races the Go package's test hooks force.
#[derive(Default, Clone, Copy)]
pub struct RebuildHooks<'a> {
    /// Runs in the interval between the last state check and the rename.
    pub before_rename: Option<&'a dyn Fn(&Path)>,
    /// Runs after the write-ahead intent is durable and before the rename.
    pub after_prepare: Option<&'a dyn Fn(&Path)>,
    /// Runs right after the confirmed node is quarantined.
    pub after_rename: Option<&'a dyn Fn(&Path)>,
}

/// The four derived files and where each lives: the tabs and projects
/// snapshots sit in the home root, the window and zoom geometry in the state
/// root. A root that cannot resolve contributes no entry.
pub fn derived_state_paths(home: &Path, state: &Path) -> BTreeMap<DerivedTarget, PathBuf> {
    let mut paths = BTreeMap::new();
    if !home.as_os_str().is_empty() {
        paths.insert(DerivedTarget::Tabs, home.join("desktop-tabs.json"));
        paths.insert(DerivedTarget::Projects, home.join("desktop-projects.json"));
    }
    if !state.as_os_str().is_empty() {
        paths.insert(DerivedTarget::Window, state.join("desktop-window.json"));
        paths.insert(DerivedTarget::Zoom, state.join("desktop-zoom.json"));
    }
    paths
}

/// The target names and files one reset owns, `all` in sorted name order.
pub fn target_paths(
    home: &Path,
    state: &Path,
    target: &str,
) -> Result<Vec<(DerivedTarget, PathBuf)>, RebuildError> {
    let target = target.trim().to_lowercase();
    let paths = derived_state_paths(home, state);
    if target == "all" {
        let mut all: Vec<(DerivedTarget, PathBuf)> = paths.into_iter().collect();
        all.sort_by_key(|(named, _)| named.as_str());
        return Ok(all);
    }
    let named = match target.as_str() {
        "tabs" => DerivedTarget::Tabs,
        "projects" => DerivedTarget::Projects,
        "window" => DerivedTarget::Window,
        "zoom" => DerivedTarget::Zoom,
        _ => {
            return Err(RebuildError::UnknownTarget { target });
        }
    };
    match paths.get(&named) {
        Some(path) => Ok(vec![(named, path.clone())]),
        None => Err(RebuildError::UnknownTarget { target }),
    }
}

/// Quarantines the named derived state and answers the quarantine paths, in
/// the order they were reset.
pub fn rebuild_derived_state(
    home: &Path,
    state: &Path,
    locks_root: &Path,
    target: &str,
) -> Result<Vec<PathBuf>, RebuildError> {
    rebuild_derived_state_with(home, state, locks_root, target, &RebuildHooks::default())
}

/// [`rebuild_derived_state`] with the test seams the Go package exposes.
pub fn rebuild_derived_state_with(
    home: &Path,
    state: &Path,
    locks_root: &Path,
    target: &str,
    hooks: &RebuildHooks<'_>,
) -> Result<Vec<PathBuf>, RebuildError> {
    let targets = target_paths(home, state, target)?;
    let expected: Vec<(PathBuf, String)> = targets
        .iter()
        .map(|(_, path)| (path.clone(), node_state_id(path).unwrap_or_default()))
        .collect();

    let repair_dir = state.join("repair");
    let journal = JournalPaths {
        last: repair_dir.join("last-repair.json"),
        pending: repair_dir.join("pending-repair.json"),
        log: repair_dir.join("repair-log.jsonl"),
    };
    let _journal_locks =
        lock_mutations(locks_root, &[journal.last.clone(), journal.pending.clone()])?;
    let target_paths: Vec<PathBuf> = targets.iter().map(|(_, path)| path.clone()).collect();
    let _target_locks = lock_mutations(locks_root, &target_paths)?;

    let stamp = Utc::now();
    let stamp = format!("{}{}", stamp.format("%Y%m%dT%H%M%S"), "Z");
    let transaction = Transaction {
        schema_version: 1,
        id: format!(
            "repair-{}",
            Utc::now().timestamp_nanos_opt().unwrap_or_default()
        ),
        created_at: Utc::now().to_rfc3339_opts(SecondsFormat::Nanos, true),
        changes: Vec::new(),
        prepared_last_repair_state_id: String::new(),
    };
    let mut committed: Vec<Change> = Vec::new();
    let mut applied = Vec::new();
    for (named, path) in &targets {
        match fs::symlink_metadata(path) {
            Ok(_) => {}
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => continue,
            Err(err) => return Err(RebuildError::Io(err.to_string())),
        }
        let expected_id = expected_state(&expected, path);
        verify_state_id(path, &expected_id)?;
        if let Some(hook) = hooks.before_rename {
            hook(path);
        }
        verify_state_id(path, &expected_id)?;
        let quarantine = quarantine_path(path, &stamp);
        let prepared = Change {
            scope: format!("derived:{}", named.as_str()),
            target_path: path_string(path),
            previous_path: path_string(&quarantine),
            previous_state_id: expected_id.clone(),
            remove_on_undo: false,
            prepared: true,
        };
        write_pending(&journal, &transaction, &committed, &prepared)?;
        if let Some(hook) = hooks.after_prepare {
            hook(path);
        }
        rename_node_no_replace(path, &quarantine)
            .map_err(|err| RebuildError::Io(err.to_string()))?;
        if let Some(hook) = hooks.after_rename {
            hook(path);
        }
        if let Err(err) = verify_state_id(&quarantine, &expected_id) {
            restore_node(&quarantine, path)?;
            return Err(err);
        }
        let committed_change = Change {
            prepared: false,
            ..prepared.clone()
        };
        committed.push(committed_change);
        if let Err(err) = commit_journal(&journal, &transaction, &committed) {
            let quarantine_text = path_string(&quarantine);
            return match restore_node(&quarantine, path) {
                Ok(()) => Err(RebuildError::Commit {
                    reason: err.to_string(),
                }),
                Err(restore) => Err(RebuildError::CommitRetained {
                    reason: format!("{err}; restore failed: {restore}"),
                    quarantine: quarantine_text,
                }),
            };
        }
        match fs::symlink_metadata(path) {
            Ok(_) => {
                return Err(RebuildError::RecreatedDuringQuarantine {
                    quarantine: path_string(&quarantine),
                });
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => return Err(RebuildError::Io(err.to_string())),
        }
        applied.push(quarantine);
    }
    Ok(applied)
}

fn expected_state(expected: &[(PathBuf, String)], path: &Path) -> String {
    expected
        .iter()
        .find(|(known, _)| known == path)
        .map(|(_, state)| state.clone())
        .unwrap_or_default()
}

fn verify_state_id(path: &Path, expected: &str) -> Result<(), RebuildError> {
    let actual = node_state_id(path).unwrap_or_default();
    if actual != expected {
        return Err(RebuildError::PreviewChanged {
            expected: expected.to_owned(),
            actual,
        });
    }
    Ok(())
}

fn quarantine_path(path: &Path, stamp: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(REBUILD_SUFFIX);
    name.push(stamp);
    PathBuf::from(name)
}

/// The identity of the node at `path`: type, read-only bit and content.
fn node_state_id(path: &Path) -> Option<String> {
    let meta = fs::symlink_metadata(path).ok()?;
    let mut hasher = Sha256::new();
    if meta.file_type().is_symlink() {
        hasher.update(b"link\0");
        hasher.update(fs::read_link(path).ok()?.to_string_lossy().as_bytes());
    } else if meta.is_dir() {
        hasher.update(b"dir\0");
    } else if meta.is_file() {
        hasher.update(b"file\0");
        hasher.update(fs::read(path).ok()?);
    } else {
        hasher.update(b"other\0");
    }
    hasher.update([u8::from(meta.permissions().readonly())]);
    Some(hex(&hasher.finalize()))
}

/// Renames `old` onto `new` only when `new` does not exist: a hard link
/// publishes the node and refuses a replace, so a concurrent writer's node is
/// never overwritten. Directories (which cannot be linked) fall back to a
/// checked rename.
fn rename_node_no_replace(old: &Path, new: &Path) -> std::io::Result<()> {
    if fs::symlink_metadata(new).is_ok() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::AlreadyExists,
            "repair target already exists",
        ));
    }
    match fs::hard_link(old, new) {
        Ok(()) => fs::remove_file(old),
        Err(err) => {
            if fs::symlink_metadata(old)
                .map(|meta| meta.is_dir())
                .unwrap_or(false)
            {
                fs::rename(old, new)
            } else {
                Err(err)
            }
        }
    }
}

fn restore_node(quarantine: &Path, target: &Path) -> Result<(), RebuildError> {
    rename_node_no_replace(quarantine, target).map_err(|err| RebuildError::Io(err.to_string()))
}

fn lock_mutations(
    locks_root: &Path,
    paths: &[PathBuf],
) -> Result<Vec<filelock::FileLockGuard>, RebuildError> {
    if locks_root.as_os_str().is_empty() || paths.is_empty() {
        if locks_root.as_os_str().is_empty() && !paths.is_empty() {
            return Err(RebuildError::Lock {
                reason: "OS user cache directory is unavailable".to_owned(),
            });
        }
        return Ok(Vec::new());
    }
    let dir = locks_root.join("repair-mutation-locks");
    fileutil::mkdir_all_mode(&dir, 0o700).map_err(|err| RebuildError::Lock {
        reason: err.to_string(),
    })?;
    let mut keys: Vec<String> = paths.iter().map(|path| lock_key(path)).collect();
    keys.sort();
    keys.dedup();
    let mut guards = Vec::with_capacity(keys.len());
    for key in keys {
        let path = dir.join(format!("{}.lock", hex(&Sha256::digest(key.as_bytes()))));
        let guard =
            filelock::acquire(&path, MUTATION_LOCK_WAIT).map_err(|err| RebuildError::Lock {
                reason: err.to_string(),
            })?;
        guards.push(guard);
    }
    Ok(guards)
}

fn lock_key(path: &Path) -> String {
    let abs = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    crate::path_clean::clean_lexical(&abs)
        .to_string_lossy()
        .into_owned()
}

struct JournalPaths {
    last: PathBuf,
    pending: PathBuf,
    log: PathBuf,
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
struct Change {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    scope: String,
    #[serde(rename = "targetPath")]
    target_path: String,
    #[serde(
        rename = "previousPath",
        default,
        skip_serializing_if = "String::is_empty"
    )]
    previous_path: String,
    #[serde(
        rename = "previousStateId",
        default,
        skip_serializing_if = "String::is_empty"
    )]
    previous_state_id: String,
    #[serde(
        rename = "removeOnUndo",
        default,
        skip_serializing_if = "std::ops::Not::not"
    )]
    remove_on_undo: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    prepared: bool,
}

#[derive(serde::Serialize, serde::Deserialize)]
struct Transaction {
    #[serde(rename = "schemaVersion")]
    schema_version: i64,
    id: String,
    #[serde(rename = "createdAt")]
    created_at: String,
    changes: Vec<Change>,
    #[serde(
        rename = "preparedLastRepairStateId",
        default,
        skip_serializing_if = "String::is_empty"
    )]
    prepared_last_repair_state_id: String,
}

fn write_pending(
    journal: &JournalPaths,
    base: &Transaction,
    committed: &[Change],
    prepared: &Change,
) -> Result<(), RebuildError> {
    let mut changes = committed.to_vec();
    changes.push(prepared.clone());
    let pending = Transaction {
        schema_version: base.schema_version,
        id: base.id.clone(),
        created_at: base.created_at.clone(),
        changes,
        prepared_last_repair_state_id: node_state_id(&journal.last).unwrap_or_default(),
    };
    write_transaction(&journal.pending, &pending)
}

fn commit_journal(
    journal: &JournalPaths,
    base: &Transaction,
    committed: &[Change],
) -> Result<(), RebuildError> {
    let last = Transaction {
        schema_version: base.schema_version,
        id: base.id.clone(),
        created_at: base.created_at.clone(),
        changes: committed.to_vec(),
        prepared_last_repair_state_id: String::new(),
    };
    write_transaction(&journal.last, &last)?;
    let _ = fs::remove_file(&journal.pending);
    append_log(&journal.log, &last);
    Ok(())
}

fn write_transaction(path: &Path, transaction: &Transaction) -> Result<(), RebuildError> {
    if let Some(dir) = path.parent() {
        fileutil::mkdir_all_mode(dir, 0o700).map_err(|err| RebuildError::Prepare {
            reason: err.to_string(),
        })?;
    }
    let data = serde_json::to_vec_pretty(transaction).map_err(|err| RebuildError::Prepare {
        reason: err.to_string(),
    })?;
    fileutil::atomic_write_file(path, &data, 0o600).map_err(|err| RebuildError::Prepare {
        reason: err.to_string(),
    })
}

fn append_log(path: &Path, transaction: &Transaction) {
    let Ok(mut line) = serde_json::to_vec(transaction) else {
        return;
    };
    line.push(b'\n');
    if let Ok(mut file) = fs::OpenOptions::new().create(true).append(true).open(path) {
        let _ = file.write_all(&line);
    }
}

fn path_string(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

fn hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}
