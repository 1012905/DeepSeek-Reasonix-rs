//! The workspace explorer's listing (Go `serve/workspace_listing.go`): one
//! folder, or the whole tree for a path query, with the entries a project never
//! owns left out. Only the workspace itself failing is an error the caller hears
//! about; a sibling folder it cannot open is passed over.

use std::path::Path;

use serde::Serialize;

use reasonix_state::checkpoint;

use crate::workspace_files::from_slash;

/// Go `workspaceListing` (`workspace_listing.go:20-23`). Both lists always
/// answer, empty rather than absent: the explorer draws both panes.
#[derive(Debug, Default, Serialize)]
pub(crate) struct WorkspaceListing {
    files: Vec<String>,
    directories: Vec<String>,
}

/// Why a folder listing failed: the sentinels of Go `workspace_listing.go` plus
/// the workspace root's own I/O error.
pub(crate) enum ListFailure {
    /// `errListingOutsideTree`: a folder whose real path leaves the workspace.
    OutsideTree,
    /// `fs.ErrNotExist`.
    Missing,
    Failed(String),
}

/// Go `listedName` (`workspace_listing.go:28-33`): a VCS store and a dependency
/// tree never belong to the project; other dot entries only when asked for.
fn listed_name(name: &str, dir: bool, dots: bool) -> bool {
    if reasonix_core::vcs::is_vcs_store_dir(name) || (!dots && name.starts_with('.')) {
        return false;
    }
    !dir || (name != "node_modules" && name != "vendor")
}

/// Go `insideRealRoot` (`workspace_listing.go:142-153`) answered by the same seam
/// the reads use: a link on the way out is the escape this reports.
fn inside_root(root: &Path, rel: &Path) -> bool {
    checkpoint::safe_path(root, rel).is_ok()
}

/// Go `linkInTree` (`workspace_listing.go:129-139`): a link that dangles or
/// leaves the tree names nothing the explorer can open.
fn link_in_tree(root: &Path, absolute: &Path, rel: &Path) -> Option<bool> {
    if !inside_root(root, rel) {
        return None;
    }
    std::fs::metadata(absolute).ok().map(|info| info.is_dir())
}

/// Go `listFolder` (`workspace_listing.go:38-78`): one folder, both lists sorted.
/// It reads that folder only, so a sibling the process cannot open has no
/// bearing on opening this one.
pub(crate) fn list_folder(
    root: &str,
    rel: &str,
    dots: bool,
) -> Result<WorkspaceListing, ListFailure> {
    let mut out = WorkspaceListing::default();
    let base = Path::new(root);
    let folder = if rel.is_empty() {
        base.to_path_buf()
    } else {
        let rel_path = from_slash(rel);
        if !inside_root(base, &rel_path) {
            return Err(ListFailure::OutsideTree);
        }
        base.join(rel_path)
    };
    for entry in read_sorted(&folder).map_err(classify_listing)? {
        let name = entry.file_name().to_string_lossy().into_owned();
        let kind = entry.file_type().ok();
        let mut is_dir = kind.is_some_and(|kind| kind.is_dir());
        if kind.is_some_and(|kind| kind.is_symlink()) {
            let child = join_relative(rel, &name);
            let absolute = folder.join(&name);
            match link_in_tree(base, &absolute, Path::new(&child)) {
                Some(found) => is_dir = found,
                None => continue,
            }
        }
        if !listed_name(&name, is_dir, dots) {
            continue;
        }
        let path = join_relative(rel, &name);
        if is_dir {
            out.directories.push(path);
        } else {
            out.files.push(path);
        }
    }
    out.files.sort();
    out.directories.sort();
    Ok(out)
}

/// `os.ReadDir` sorts by name; Go's walker relies on that order.
fn read_sorted(dir: &Path) -> std::io::Result<Vec<std::fs::DirEntry>> {
    let mut entries: Vec<_> = std::fs::read_dir(dir)?.flatten().collect();
    entries.sort_by_key(|entry| entry.file_name());
    Ok(entries)
}

fn classify_listing(source: std::io::Error) -> ListFailure {
    match source.kind() {
        std::io::ErrorKind::NotFound => ListFailure::Missing,
        kind => ListFailure::Failed(kind.to_string()),
    }
}

fn join_relative(rel: &str, name: &str) -> String {
    if rel.is_empty() {
        name.to_owned()
    } else {
        format!("{rel}/{name}")
    }
}

/// Go `searchFiles` (`workspace_listing.go:83-124`): the whole tree for a path
/// containing the query. A folder it cannot read is passed over, so one
/// unreadable corner does not turn every search into a failure; only the
/// workspace itself failing is the error a caller hears about.
pub(crate) fn search_files(
    root: &str,
    query: &str,
    dots: bool,
) -> Result<WorkspaceListing, ListFailure> {
    let mut out = WorkspaceListing::default();
    collect(root, Path::new(root), "", query, dots, &mut out)?;
    out.files.sort();
    Ok(out)
}

fn collect(
    root: &str,
    dir: &Path,
    rel: &str,
    query: &str,
    dots: bool,
    out: &mut WorkspaceListing,
) -> Result<(), ListFailure> {
    let entries = match read_sorted(dir) {
        Ok(entries) => entries,
        Err(source) => {
            // Go answers `filepath.SkipDir` for a folder below the root and the
            // error itself for the root.
            return if rel.is_empty() {
                Err(classify_listing(source))
            } else {
                Ok(())
            };
        }
    };
    for entry in entries {
        let name = entry.file_name().to_string_lossy().into_owned();
        let is_dir = entry.file_type().is_ok_and(|kind| kind.is_dir());
        if !listed_name(&name, is_dir, dots) {
            continue;
        }
        let path = join_relative(rel, &name);
        let absolute = dir.join(&name);
        if is_dir {
            collect(root, &absolute, &path, query, dots, out)?;
            continue;
        }
        if entry.file_type().is_ok_and(|kind| kind.is_symlink())
            && link_in_tree(Path::new(root), &absolute, Path::new(&path)).is_none_or(|found| found)
        {
            // Go keeps neither a link that leaves the tree nor one that lands on
            // a folder: only a file inside the tree is a hit.
            continue;
        }
        if path.to_lowercase().contains(query) {
            out.files.push(path);
        }
    }
    Ok(())
}
