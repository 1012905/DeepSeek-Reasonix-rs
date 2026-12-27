//! The filesystem git-identity walk (Go `internal/base/workspaceid`): what a
//! folder belongs to, read from files alone, so a worktree checkout and its
//! source repository converge on one identity without spawning git.

use std::path::Path;
use std::path::PathBuf;

use super::run::digest_slashed;
use crate::git::{absolute, real_path};
use crate::path_clean::clean_lexical;

/// Which question a key answers (Go `RepoPrefix` / `PathPrefix`).
pub(crate) const REPO_PREFIX: &str = "repo:";
pub(crate) const PATH_PREFIX: &str = "path:";

/// What a workspace root belongs to (Go `workspaceid.Info`); everything here
/// comes from reading files.
#[derive(Debug, Clone, Default)]
pub(crate) struct Info {
    pub key: String,
    /// The repository's shared git directory, identical across linked
    /// worktrees, or empty outside a repository.
    pub repo_dir: String,
    /// This tree's own git directory.
    pub git_dir: String,
    /// The directory containing this checkout's `.git` marker.
    pub checkout_root: String,
    /// The selected workspace relative to the checkout root.
    pub prefix: String,
    /// The checked-out branch, or empty when detached or unreadable.
    pub branch: String,
    /// The working trees sharing the repo dir, the main one included.
    pub trees: usize,
}

/// Resolves root's repository identity in one walk (Go `Describe`).
pub(crate) fn describe(root: &str) -> Info {
    let base = canonical(root);
    let mut info = Info {
        trees: 1,
        ..Info::default()
    };
    if base.is_empty() {
        return info;
    }
    let mut dir = base.clone();
    loop {
        if let Some((common, own)) = git_dirs_at(&join_native(&dir, ".git")) {
            info.repo_dir = common;
            info.git_dir = own;
            info.checkout_root = dir.clone();
            info.prefix = go_rel_text(&dir, &base);
            info.key = format!("{REPO_PREFIX}{}", digest_slashed(&info.repo_dir));
            info.branch = branch_at(&info.git_dir);
            info.trees = count_trees(&info.repo_dir);
            return info;
        }
        let parent = super::parent_go(&dir);
        if parent == dir {
            // No repository above root, so the folder itself is the identity —
            // digest base, not the drive the walk ended on.
            info.key = format!("{PATH_PREFIX}{}", digest_slashed(&base));
            return info;
        }
        dir = parent;
    }
}

/// A workspace root's identity with every path elided: the facts a scope listing
/// reads, and nothing a caller can turn into a filesystem location.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Identity {
    /// `repo:` inside a Git repository, `path:` outside one, empty when unresolved.
    pub key: String,
    /// The root shares its repository's settings with the other worktrees.
    pub repo: bool,
    /// Working trees sharing the repository, the main one included.
    pub trees: usize,
    /// The checked-out branch; `None` when detached, outside a repo, unreadable.
    pub branch: Option<String>,
}

/// Resolves `root` in one filesystem walk (Go `workspaceid.Describe` projected
/// onto what a consumer may see). The repository directories stay inside this
/// crate because they are OS-facing paths, and an empty branch is reported as
/// `None` here so the empty-string convention does not leave the crate.
pub fn workspace_identity(root: &str) -> Identity {
    let info = describe(root);
    Identity {
        key: info.key,
        repo: !info.repo_dir.is_empty(),
        trees: info.trees,
        branch: (!info.branch.is_empty()).then_some(info.branch),
    }
}

/// Resolves one `.git` marker into the shared git dir and this tree's own (Go
/// `gitDirsAt`). A directory is the repository itself; a file points at a real
/// git dir, which for a linked worktree lives under `<common>/worktrees/<name>`
/// — cutting there is what makes worktrees converge, and a submodule has no
/// such element.
fn git_dirs_at(marker: &Path) -> Option<(String, String)> {
    let meta = std::fs::symlink_metadata(marker).ok()?;
    if meta.is_dir() {
        let dir = canonical(&marker.to_string_lossy());
        return Some((dir.clone(), dir));
    }
    if !meta.is_file() {
        return None;
    }
    let body = std::fs::read_to_string(marker).ok()?;
    let mut target = String::new();
    for line in body.lines() {
        if let Some(rest) = line.trim().strip_prefix("gitdir:") {
            target = rest.trim().to_owned();
            break;
        }
    }
    if target.is_empty() {
        return None;
    }
    if !Path::new(&target).is_absolute() {
        target = join_native(
            &marker
                .parent()
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_default(),
            &target,
        )
        .to_string_lossy()
        .into_owned();
    }
    let own = canonical(&target);
    let common = canonical(&cut_worktrees(&own));
    Some((common, own))
}

/// Cuts a linked worktree's admin dir back to the shared git dir (Go
/// `cutWorktrees`).
fn cut_worktrees(git_dir: &str) -> String {
    let slash = git_dir.replace('\\', "/");
    let parts: Vec<&str> = slash.split('/').collect();
    for i in (1..parts.len()).rev() {
        if parts[i] == "worktrees" {
            return from_slash(&parts[..i].join("/"));
        }
    }
    git_dir.to_owned()
}

/// The checked-out branch from a git dir's HEAD (Go `branchAt`).
fn branch_at(git_dir: &str) -> String {
    let Ok(body) = std::fs::read_to_string(join_native(git_dir, "HEAD")) else {
        return String::new();
    };
    let head = body.trim();
    let Some(rest) = head.strip_prefix("ref:") else {
        return String::new();
    };
    let rest = rest.trim();
    rest.strip_prefix("refs/heads/").unwrap_or(rest).to_owned()
}

/// The main tree plus every linked worktree registration (Go `countTrees`).
fn count_trees(common_dir: &str) -> usize {
    let Ok(entries) = std::fs::read_dir(join_native(common_dir, "worktrees")) else {
        return 1;
    };
    1 + entries
        .filter_map(|entry| entry.ok())
        .filter(|entry| entry.file_type().map(|t| t.is_dir()).unwrap_or(false))
        .count()
}

/// Go's `canonical`: absolute, then links resolved where they resolve, then
/// lexically clean.
pub(crate) fn canonical(path: &str) -> String {
    let path = path.trim();
    if path.is_empty() {
        return String::new();
    }
    let cleaned = absolute(Path::new(path)).unwrap_or_else(|| PathBuf::from(path));
    match real_path(&cleaned.to_string_lossy()) {
        Some(real) => real.to_string_lossy().into_owned(),
        None => clean_lexical(&cleaned).to_string_lossy().into_owned(),
    }
}

fn go_rel_text(base: &str, target: &str) -> String {
    super::go_rel(base, target).unwrap_or_default()
}

fn join_native(root: &str, part: &str) -> PathBuf {
    let mut out = PathBuf::from(root);
    out.push(part);
    out
}

fn from_slash(path: &str) -> String {
    if cfg!(windows) {
        path.replace('/', "\\")
    } else {
        path.to_owned()
    }
}
