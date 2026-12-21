//! The rollback of a fresh worktree (Go `rollback.go`): a published worktree
//! is durable and must never be passed here, and `managed_root` must be the
//! same trusted root the create was given.

use std::time::Instant;

use super::error::WorktreeError;
use super::gate;
use super::run::{self, exit_detail};
use super::{CreateResult, base_go, go_rel, is_local, join, parent_go};
use crate::git::real_path;
use crate::git::Repo;

/// Rolls back a fresh worktree before any session can use it (Go
/// `DiscardUnpublished`).
pub fn discard_unpublished(
    repo: &Repo,
    managed_root: &str,
    result: &CreateResult,
    outer: Option<Instant>,
) -> Result<(), WorktreeError> {
    let relative = go_rel(managed_root, &result.worktree_root)
        .filter(|rel| is_local(rel) && rel != ".")
        .ok_or_else(|| WorktreeError::OutsideManagedRoot(result.worktree_root.clone()))?;
    let candidate = join(managed_root, &[&relative]);
    let candidate = candidate.to_string_lossy().into_owned();

    let registered = gate::run_worktree(repo, &["list", "--porcelain", "-z"], outer)?;
    if !registered.ok() {
        return Err(WorktreeError::GitCommand {
            context: "list the registered worktrees",
            detail: exit_detail(&registered),
            stderr: String::new(),
        });
    }
    // A symlinked parent resolves the spelling git registered the entry under.
    let mut root = candidate.clone();
    if let Some(parent) = real_path(&parent_go(&root)) {
        root = parent.join(base_go(&root)).to_string_lossy().into_owned();
    }
    let mut found = false;
    for entry in registered.stdout.split('\0') {
        let entry = entry.replace('\\', "/");
        if entry == format!("worktree {}", root.replace('\\', "/"))
            || entry == format!("worktree {}", candidate.replace('\\', "/"))
        {
            found = true;
        }
    }
    if !found {
        let branch_ref = format!("refs/heads/{}", result.branch);
        let branch_missing = match run::run(
            repo,
            &["show-ref", "--verify", "--quiet", &branch_ref],
            outer,
        ) {
            Ok(out) => !out.stopped && out.code == Some(1),
            Err(_) => false,
        };
        if branch_missing && std::fs::symlink_metadata(&candidate).is_err() {
            // The entry is gone and nothing partial remains to retain.
            return Ok(());
        }
        return Err(WorktreeError::UnregisteredPartial(
            result.worktree_root.clone(),
        ));
    }
    let head = run::run(
        repo,
        &[
            "rev-parse",
            "--verify",
            &format!("refs/heads/{}", result.branch),
        ],
        outer,
    )?;
    let head_matches = match &head {
        out if out.ok() => out.stdout.trim() == result.head,
        _ => false,
    };
    if !head_matches {
        return Err(WorktreeError::BranchMoved(result.worktree_root.clone()));
    }
    let removed = gate::run_worktree(repo, &["remove", "--force", &candidate], outer)?;
    if !removed.ok() {
        return Err(WorktreeError::GitCommand {
            context: "remove the unpublished worktree",
            detail: exit_detail(&removed),
            stderr: String::new(),
        });
    }
    let deleted = run::run(
        repo,
        &[
            "update-ref",
            "-d",
            &format!("refs/heads/{}", result.branch),
            &result.head,
        ],
        outer,
    )?;
    if !deleted.ok() {
        return Err(WorktreeError::GitCommand {
            context: "delete the worktree's branch",
            detail: exit_detail(&deleted),
            stderr: String::new(),
        });
    }
    Ok(())
}
