//! The project roots a schedule may read (Go `internal/runtime/scheduler/
//! folders.go`, docs/contracts/session-format.md §19.7).
//!
//! The list comes from the person's own record — the remembered projects and
//! the current folder when it is one — never from a request.

use std::path::{Component, Path, PathBuf};

use reasonix_state::workspacelist;

/// The remembered projects, and `current` when it is one, that the person has
/// marked trusted.
///
/// `trusted` is the workspace-trust answer: an agent crate may not reach the
/// configuration that records it (ADR-0001), so the caller passes
/// `ProjectGrantStore::workspace_trust` in. The order is the list's own, then
/// `current`; a project that is no longer a directory is skipped, because a
/// schedule cannot read one.
pub fn folders(list_path: &Path, current: &str, trusted: impl Fn(&str) -> bool) -> Vec<String> {
    let mut candidates = workspacelist::read(list_path)
        .map(|list| list.paths)
        .unwrap_or_default();
    if !current.trim().is_empty() {
        candidates.push(current.to_owned());
    }
    let mut out: Vec<String> = Vec::new();
    for path in candidates {
        if !trusted(&path) || out.iter().any(|have| same_path(have, &path)) {
            continue;
        }
        if !Path::new(&path).is_dir() {
            continue;
        }
        out.push(path);
    }
    out
}

/// The folder in `folders` that `requested` names, in the list's own spelling.
///
/// The comparison is textual, so a requested path is never followed or opened:
/// a parent directory, a relative path, a missing folder and an untrusted
/// project are all simply not in the list.
pub fn match_folder(folders: &[String], requested: &str) -> Option<String> {
    let requested = requested.trim();
    if requested.is_empty() || !Path::new(requested).is_absolute() {
        return None;
    }
    folders
        .iter()
        .find(|folder| same_path(folder, requested))
        .cloned()
}

/// Whether two paths name one folder after lexical cleanup; Windows and macOS
/// fold case, as their filesystems do.
pub fn same_path(a: &str, b: &str) -> bool {
    let a = clean(a);
    let b = clean(b);
    if cfg!(windows) || cfg!(target_os = "macos") {
        a.to_string_lossy().to_lowercase() == b.to_string_lossy().to_lowercase()
    } else {
        a == b
    }
}

/// Go `filepath.Clean` for the shapes a folder list carries.
fn clean(path: &str) -> PathBuf {
    let mut out = PathBuf::new();
    for component in Path::new(path.trim()).components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    if out.as_os_str().is_empty() {
        PathBuf::from(".")
    } else {
        out
    }
}
