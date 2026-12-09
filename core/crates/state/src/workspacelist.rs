//! The remembered workspace list (Go `internal/state/workspacelist`,
//! docs/contracts/session-format.md §19.1).
//!
//! Serve edits the list per request and storage relocation merges an older
//! copy into it, so reading, locked atomic updates, the backup repair and the
//! one-time merge live here rather than in either caller.

use std::ffi::OsString;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use reasonix_core::{filelock, fileutil};

/// The list file at the top of the state root.
pub const FILE_NAME: &str = "serve-workspaces.json";

/// Marks a list merged into the current one, so the merge happens once.
pub const ADOPTED_SUFFIX: &str = ".adopted";

/// Bounds a caller that set no deadline of its own. Writers queue on one lock,
/// so how long the last one may wait is a property of how many a caller
/// expects, not of this module.
pub const DEFAULT_LOCK_WAIT: Duration = Duration::from_secs(5);

/// The remembered project order and the project a launch opens first.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WorkspaceList {
    pub paths: Vec<String>,
    pub launch: String,
}

/// The object form on the wire. The bare-array legacy form is parsed
/// separately, mirroring Go's `data[0] == '['` branch.
#[derive(serde::Deserialize, serde::Serialize, Default)]
struct WireList {
    #[serde(default)]
    paths: Vec<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    launch: String,
}

impl From<&WorkspaceList> for WireList {
    fn from(list: &WorkspaceList) -> Self {
        WireList {
            paths: list.paths.clone(),
            launch: list.launch.clone(),
        }
    }
}

/// A list file that could not be read or parsed.
#[derive(Debug, thiserror::Error)]
pub enum ReadError {
    #[error("{0}")]
    Io(#[from] io::Error),
    #[error("{0}")]
    Json(#[from] serde_json::Error),
}

/// A locked update that could not complete. The mutation's own error keeps
/// its identity, so a surface can answer with the refusal it built.
#[derive(Debug, thiserror::Error)]
pub enum UpdateError<E = std::convert::Infallible> {
    /// The caller named no list file.
    #[error("no workspace list directory")]
    NoDirectory,
    #[error("{0}")]
    Read(#[from] ReadError),
    #[error("{0}")]
    Io(#[from] io::Error),
    #[error("{0}")]
    Lock(#[from] filelock::FileLockError),
    #[error("{0}")]
    Mutation(E),
}

/// A merge that could not read the old list or publish the new one.
#[derive(Debug, thiserror::Error)]
pub enum MergeError {
    #[error("workspace list {path}: {source}")]
    Read {
        path: String,
        #[source]
        source: ReadError,
    },
    #[error("{0}")]
    Io(#[from] io::Error),
    #[error("{0}")]
    Update(#[from] UpdateError<std::convert::Infallible>),
}

/// Parses the list at `path`. A missing file or an empty path is an empty
/// list; a present-but-unparsable file is an error.
pub fn read(path: &Path) -> Result<WorkspaceList, ReadError> {
    if path.as_os_str().is_empty() {
        return Ok(WorkspaceList::default());
    }
    let data = match fs::read(path) {
        Ok(data) => data,
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            return Ok(WorkspaceList::default());
        }
        Err(err) => return Err(ReadError::Io(err)),
    };
    let text = String::from_utf8_lossy(&data);
    let text = text.trim();
    let mut list = if text.starts_with('[') {
        WorkspaceList {
            paths: serde_json::from_str::<Vec<String>>(text)?,
            launch: String::new(),
        }
    } else {
        let wire: WireList = serde_json::from_str(text)?;
        WorkspaceList {
            paths: wire.paths,
            launch: wire.launch,
        }
    };
    list.paths = normalize(&list.paths);
    if !list.paths.contains(&list.launch) {
        list.launch = list.paths.first().cloned().unwrap_or_default();
    }
    Ok(list)
}

/// The remembered project order. A read error answers an empty list (the
/// sidebar must render) with a warn line.
pub fn workspaces(path: &Path) -> Vec<String> {
    match read(path) {
        Ok(list) => list.paths,
        Err(err) => {
            tracing::warn!(path = %path.display(), err = %err, "read workspace list");
            Vec::new()
        }
    }
}

/// The launch project first, the rest in remembered order. The stored order
/// itself never changes.
pub fn launch_workspaces(path: &Path) -> Vec<String> {
    let list = match read(path) {
        Ok(list) => list,
        Err(err) => {
            tracing::warn!(path = %path.display(), err = %err, "read workspace list");
            return Vec::new();
        }
    };
    if list.launch.is_empty() {
        return list.paths;
    }
    let mut out = Vec::with_capacity(list.paths.len());
    out.push(list.launch.clone());
    out.extend(list.paths.iter().filter(|p| **p != list.launch).cloned());
    out
}

/// Where the list lives for a state root.
pub fn workspaces_file(state_root: &Path) -> PathBuf {
    state_root.join(FILE_NAME)
}

/// Applies `mutate` to the list under its lock and publishes the result
/// atomically, bounded by [`DEFAULT_LOCK_WAIT`].
pub fn update<E: std::fmt::Display>(
    path: &Path,
    repair: bool,
    mutate: impl FnOnce(&mut WorkspaceList) -> Result<(), E>,
) -> Result<(), UpdateError<E>> {
    update_with_wait(path, DEFAULT_LOCK_WAIT, repair, mutate)
}

/// [`update`] with the caller's own bound on the lock wait. A caller that
/// knows how many writers it queues owns that number.
pub fn update_with_wait<E: std::fmt::Display>(
    path: &Path,
    wait: Duration,
    repair: bool,
    mutate: impl FnOnce(&mut WorkspaceList) -> Result<(), E>,
) -> Result<(), UpdateError<E>> {
    if path.as_os_str().is_empty() {
        return Err(UpdateError::NoDirectory);
    }
    let dir = path.parent().unwrap_or_else(|| Path::new("."));
    fileutil::mkdir_all_mode(dir, 0o755)?;
    let _guard = filelock::acquire(&lock_path(path), wait).map_err(UpdateError::Lock)?;
    update_locked(path, repair, mutate)
}

fn update_locked<E: std::fmt::Display>(
    path: &Path,
    repair: bool,
    mutate: impl FnOnce(&mut WorkspaceList) -> Result<(), E>,
) -> Result<(), UpdateError<E>> {
    let mut list = match read(path) {
        Ok(list) => list,
        Err(ReadError::Json(_)) if repair => {
            backup(path)?;
            WorkspaceList::default()
        }
        Err(err) => return Err(UpdateError::Read(err)),
    };
    mutate(&mut list).map_err(UpdateError::Mutation)?;
    let data = serde_json::to_vec_pretty(&WireList::from(&list)).map_err(ReadError::Json)?;
    fileutil::atomic_write_file(path, &data, 0o644)?;
    Ok(())
}

/// Sets an unparsable list aside as `<name>.bak-<random>` with its raw bytes,
/// so a repair replaces it without losing what it held.
fn backup(path: &Path) -> io::Result<()> {
    let data = fs::read(path)?;
    let dir = path.parent().unwrap_or_else(|| Path::new("."));
    let base = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let (mut file, _) = fileutil::create_temp_file(dir, &format!("{base}.bak-"), "")?;
    file.write_all(&data)
}

/// Appends the projects of the list at `old` that the list at `current` lacks,
/// then renames `old` aside so the merge is exactly once: a project the user
/// forgets afterwards is not brought back by the next run. `current` keeps its
/// order and launch project. Returns how many projects were added.
pub fn merge_once(current: &Path, old: &Path) -> Result<usize, MergeError> {
    if current.as_os_str().is_empty() || old.as_os_str().is_empty() {
        return Ok(0);
    }
    match fs::metadata(old) {
        Ok(_) => {}
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(0),
        Err(err) => return Err(MergeError::Io(err)),
    }
    let incoming = read(old).map_err(|source| MergeError::Read {
        path: old.display().to_string(),
        source,
    })?;
    let mut added = 0usize;
    update(current, false, |list| {
        for dir in &incoming.paths {
            if !list.paths.iter().any(|have| same_path(have, dir)) {
                list.paths.push(dir.clone());
                added += 1;
            }
        }
        if list.launch.is_empty() && !list.paths.is_empty() {
            list.launch = list.paths[0].clone();
        }
        Ok::<(), std::convert::Infallible>(())
    })
    .map_err(MergeError::Update)?;
    fileutil::rename_aside(old, ADOPTED_SUFFIX)?;
    Ok(added)
}

/// Whether two list entries name one folder. Windows folds case, as the
/// filesystem does.
pub fn same_path(a: &str, b: &str) -> bool {
    if cfg!(windows) {
        a.to_lowercase() == b.to_lowercase()
    } else {
        a == b
    }
}

fn lock_path(path: &Path) -> PathBuf {
    let mut name: OsString = path.as_os_str().to_owned();
    name.push(".lock");
    PathBuf::from(name)
}

fn normalize(paths: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::with_capacity(paths.len());
    for dir in paths {
        let dir = dir.trim();
        if !dir.is_empty() && !out.iter().any(|have| have == dir) {
            out.push(dir.to_owned());
        }
    }
    out
}
