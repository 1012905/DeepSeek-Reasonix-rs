//! Writing the tree's version of each change into the repository's files (Go
//! `apply_paths.go`), with the line counts a publication reports.

use std::time::Instant;

use super::apply_ancestors::check_apply_ancestors;
use super::candidate::Change;
use super::error::WorktreeError;
use super::literal_paths::literal_pathspecs;
use super::run::{self, command_error};
use super::{from_slash, join};
use crate::git::Repo;

/// One changed path's line counts; `binary` marks a path git could not count
/// lines in (Go `FileStat`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FileStat {
    pub status: String,
    pub path: String,
    pub added: i64,
    pub removed: i64,
    pub binary: bool,
}

/// Writes tree's version of each change into the repository's files (Go
/// `writeChanges`): deletions are checked for redirected ancestors first, then
/// removed leaf-by-leaf, and the rest are restored from the tree by literal
/// pathspec.
pub fn write_changes(
    repo: &Repo,
    tree: &str,
    changes: &[Change],
    outer: Option<Instant>,
) -> Result<(), WorktreeError> {
    write_changes_in_root(repo, &repo.work_tree, tree, changes, outer)
}

pub(crate) fn write_changes_in_root(
    repo: &Repo,
    work_tree: &str,
    tree: &str,
    changes: &[Change],
    outer: Option<Instant>,
) -> Result<(), WorktreeError> {
    let deletions: Vec<&Change> = changes.iter().filter(|c| c.status == "D").collect();
    let restore: Vec<&str> = changes
        .iter()
        .filter(|c| c.status != "D")
        .map(|c| c.path.as_str())
        .collect();
    // Restored paths may need directories created by these deletions. Git owns
    // their checkout; deletion must not follow a redirected source ancestor.
    let deletion_changes: Vec<Change> = deletions.iter().map(|c| (*c).clone()).collect();
    check_apply_ancestors(work_tree, &deletion_changes)?;
    for change in &deletions {
        let target = join(work_tree, &[&from_slash(&change.path)]);
        remove_leaf(&target).map_err(|err| WorktreeError::ApplyDeletion {
            path: change.path.clone(),
            detail: err.to_string(),
        })?;
    }
    if restore.is_empty() {
        return Ok(());
    }
    let mut sorted: Vec<String> = restore.into_iter().map(str::to_owned).collect();
    sorted.sort();
    let specs = literal_pathspecs(&sorted);
    let source_flag = format!("--source={tree}");
    let mut args: Vec<&str> = vec!["restore", &source_flag, "--worktree", "--"];
    args.extend(specs.iter().map(String::as_str));
    let out = run::run(repo, &args, outer)?;
    if !out.ok() {
        return Err(command_error("apply candidate files", &out));
    }
    Ok(())
}

/// Removes one leaf without following it (Go `os.Root.Remove`): a file or file
/// link unlinks; a directory-shaped leaf — empty directory, junction, or
/// directory link — goes through RemoveDirectory, which deletes the link
/// itself. std reads a junction as a symlink, never a directory, and DeleteFile
/// refuses every directory reparse point with os error 5, so the file shape is
/// tried first and the directory shape takes its failures. A missing leaf is
/// already what was asked for.
fn remove_leaf(target: &std::path::Path) -> std::io::Result<()> {
    let meta = match std::fs::symlink_metadata(target) {
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(err) => return Err(err),
        Ok(meta) => meta,
    };
    if meta.is_dir() && !meta.file_type().is_symlink() {
        return std::fs::remove_dir(target);
    }
    match std::fs::remove_file(target) {
        Err(_) if meta.is_dir() || meta.file_type().is_symlink() => std::fs::remove_dir(target),
        other => other,
    }
}
