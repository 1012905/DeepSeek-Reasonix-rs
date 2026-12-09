//! Workspace version-control detection: which VCS a workspace sits under
//! (reference: internal/base/fileutil/vcs.go, internal/platform/environment/workspace_vcs.go).
//!
//! The answer is read from the filesystem rather than asked of a tool, so it
//! cannot flap on a slow subprocess. Which markers count is a declared table,
//! never a test for `.git` written at the call site.

use std::path::{Component, Path, PathBuf};

/// A version control and the directory it keeps its store in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VcsStore {
    /// The directory that marks the store.
    pub dir: &'static str,
    /// The name of the version control.
    pub name: &'static str,
}

/// The known stores, in probe order.
///
/// jj comes before git because a jj repository colocated with git keeps both,
/// and the one the user drives is the one a plain git checkout does not have.
/// A store is not the work product — `git status` alone rewrites the index —
/// so nothing downstream may read a change under one as evidence the tree was
/// touched.
pub const VCS_STORES: [VcsStore; 4] = [
    VcsStore {
        dir: ".jj",
        name: "jj",
    },
    VcsStore {
        dir: ".git",
        name: "git",
    },
    VcsStore {
        dir: ".hg",
        name: "hg",
    },
    VcsStore {
        dir: ".svn",
        name: "svn",
    },
];

/// The known stores in probe order.
pub fn vcs_stores() -> &'static [VcsStore] {
    &VCS_STORES
}

/// Reports whether a single path element names a VCS store.
pub fn is_vcs_store_dir(name: &str) -> bool {
    VCS_STORES.iter().any(|store| store.dir == name)
}

/// Reports whether a path is a VCS store or lies inside one.
pub fn under_vcs_store(path: &str) -> bool {
    if path.trim().is_empty() {
        return false;
    }
    normalized_slash_path(path).split('/').any(is_vcs_store_dir)
}

/// Where a workspace's version-control marker was found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Marker {
    /// The path of the marker.
    pub path: PathBuf,
    /// Whether the marker is a directory; a worktree's `.git` is a file.
    pub dir: bool,
}

/// Names the version control the workspace is under, or None for none.
///
/// The nearest marker wins, and within one directory the probe order decides.
pub fn workspace_vcs(root: &Path) -> Option<&'static str> {
    let mut dir = start_dir(root);
    loop {
        for store in VCS_STORES.iter() {
            // A worktree's .git is a file pointing at the real directory, so
            // the kind does not matter — only that the marker is there.
            if std::fs::symlink_metadata(dir.join(store.dir)).is_ok() {
                return Some(store.name);
            }
        }
        dir = parent_of(&dir)?;
    }
}

/// Finds the nearest marker and says which path it is and of what kind, so a
/// later look can tell it is the same one.
pub fn marker_of(root: &Path) -> Option<Marker> {
    let mut dir = root.to_path_buf();
    loop {
        for store in VCS_STORES.iter() {
            let path = dir.join(store.dir);
            if let Ok(info) = std::fs::symlink_metadata(&path) {
                return Some(Marker {
                    path,
                    dir: info.is_dir(),
                });
            }
        }
        dir = parent_of(&dir)?;
    }
}

/// The directory a walk starts from: an empty or dot root means the working
/// directory, so the answer does not depend on how the caller spelled it.
fn start_dir(root: &Path) -> PathBuf {
    if root.as_os_str().is_empty() || root == Path::new(".") {
        return std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    }
    root.to_path_buf()
}

/// The parent directory of a walk step; None ends the walk.
///
/// An empty parent and a dot parent name the same directory, and "." is the
/// end of a relative walk.
fn parent_of(dir: &Path) -> Option<PathBuf> {
    match dir.parent() {
        None => None,
        Some(parent) if parent.as_os_str().is_empty() => {
            if dir == Path::new(".") {
                None
            } else {
                Some(PathBuf::from("."))
            }
        }
        Some(parent) => Some(parent.to_path_buf()),
    }
}

/// Cleans a path lexically and renders it with forward slashes.
fn normalized_slash_path(path: &str) -> String {
    let candidate = Path::new(path);
    let absolute = candidate.is_absolute();
    let mut parts: Vec<String> = Vec::new();
    for component in candidate.components() {
        match component {
            Component::Normal(part) => parts.push(part.to_string_lossy().into_owned()),
            Component::ParentDir => {
                if parts.last().is_some_and(|last| last != "..") {
                    parts.pop();
                } else if !absolute {
                    parts.push("..".to_string());
                }
            }
            Component::RootDir | Component::CurDir | Component::Prefix(_) => {}
        }
    }
    let joined = parts.join("/");
    if absolute {
        format!("/{joined}")
    } else {
        joined
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn probe_order_puts_jj_before_git() {
        let names: Vec<&str> = VCS_STORES.iter().map(|store| store.name).collect();
        assert_eq!(names, ["jj", "git", "hg", "svn"]);
        let dirs: Vec<&str> = VCS_STORES.iter().map(|store| store.dir).collect();
        assert_eq!(dirs, [".jj", ".git", ".hg", ".svn"]);
    }

    #[test]
    fn store_directory_predicate_matches_the_table() {
        assert!(is_vcs_store_dir(".git"));
        assert!(is_vcs_store_dir(".jj"));
        assert!(!is_vcs_store_dir("git"));
        assert!(!is_vcs_store_dir(".gitignore"));
    }

    #[test]
    fn paths_under_a_store_are_recognised() {
        assert!(under_vcs_store(".git"));
        assert!(under_vcs_store(".git/config"));
        assert!(under_vcs_store("a/b/.hg/store/x"));
        assert!(under_vcs_store("a/b/../.svn/entries"));
        assert!(!under_vcs_store("a/b"));
        assert!(!under_vcs_store(""));
        assert!(!under_vcs_store("   "));
    }

    #[test]
    fn nearest_marker_wins_and_probe_order_breaks_a_tie() {
        let root = tempfile::tempdir().unwrap();
        let nested = root.path().join("a/b");
        std::fs::create_dir_all(nested.join(".git")).unwrap();
        std::fs::create_dir_all(nested.join(".jj")).unwrap();
        assert_eq!(workspace_vcs(&nested), Some("jj"));

        let marker = marker_of(&nested).unwrap();
        assert_eq!(marker.path, nested.join(".jj"));
        assert!(marker.dir);
    }

    #[test]
    fn a_worktree_git_marker_is_a_file_and_still_counts() {
        let root = tempfile::tempdir().unwrap();
        let work = root.path().join("work");
        std::fs::create_dir_all(&work).unwrap();
        std::fs::write(work.join(".git"), "gitdir: ../real").unwrap();
        assert_eq!(workspace_vcs(&work), Some("git"));
        let marker = marker_of(&work).unwrap();
        assert_eq!(marker.path, work.join(".git"));
        assert!(!marker.dir);
    }

    #[test]
    fn the_walk_reaches_the_parent_directory() {
        let root = tempfile::tempdir().unwrap();
        let repo = root.path().join("repo");
        let nested = repo.join("deep/nested");
        std::fs::create_dir_all(&nested).unwrap();
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        assert_eq!(workspace_vcs(&nested), Some("git"));
        assert_eq!(marker_of(&nested).unwrap().path, repo.join(".git"));
    }

    #[test]
    fn a_tree_without_a_store_has_no_vcs() {
        let root = tempfile::tempdir().unwrap();
        assert_eq!(workspace_vcs(root.path()), None);
        assert_eq!(marker_of(root.path()), None);
    }
}
