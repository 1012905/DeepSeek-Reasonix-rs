//! The availability probe (Go `worktree.go` `inspectFrom`): checks git and
//! repository prerequisites without changing state — no ref is created, no
//! checkout is touched — and resolves the head a worktree would start from.

use std::time::Instant;

use super::error::WorktreeError;
use super::run::{self, command_error, exit_detail};
use super::source;
use crate::git::{GitError, Repo};
use crate::worktree::Availability;

/// Everything a create needs, resolved once (Go `inspection`): the availability
/// the caller sees, the repository pinned at its work tree root, the head the
/// worktree starts from, and the selected project path inside the repository.
pub(crate) struct Inspection {
    pub availability: Availability,
    pub repo: Repo,
    pub head: String,
    pub prefix: String,
}

/// Checks Git and repository prerequisites without changing state (Go
/// `Inspect`). The failure is the typed identity; the availability carries its
/// sentence for a person.
pub fn inspect(repo: &Repo, outer: Option<Instant>) -> Availability {
    match inspect_from(repo, "", outer) {
        Ok(info) => info.availability,
        Err(err) => Availability {
            available: false,
            reason: err.to_string(),
            ..Availability::default()
        },
    }
}

pub(crate) fn inspect_from(
    repo: &Repo,
    ref_: &str,
    outer: Option<Instant>,
) -> Result<Inspection, WorktreeError> {
    let ref_ = ref_.trim();
    let workspace_root = repo.dir.trim();
    if workspace_root.is_empty() {
        return Err(WorktreeError::ProjectFolderRequired);
    }
    let meta = std::fs::metadata(workspace_root)
        .map_err(|err| WorktreeError::FolderUnavailable(err.to_string()))?;
    if !meta.is_dir() {
        return Err(WorktreeError::NotAFolder);
    }
    if !crate::git::git_available() {
        return Err(WorktreeError::GitMissing);
    }
    if !repo.valid() {
        return Err(WorktreeError::NotRepository(
            GitError::NotRepository.to_string(),
        ));
    }
    let top = repo.top();
    let ref_ = if ref_.is_empty() { "HEAD" } else { ref_ };
    if ref_ != "HEAD" {
        let sources = source::sources(repo, outer)?;
        if !sources.iter().any(|s| s.r#ref == ref_) {
            return Err(WorktreeError::SourceUnknown(ref_.to_owned()));
        }
    }
    let head = match run::run(
        &top,
        &[
            "rev-parse",
            "--verify",
            "--end-of-options",
            &format!("{ref_}^{{commit}}"),
        ],
        outer,
    ) {
        Ok(out) if out.ok() && !out.stdout.trim().is_empty() => out.stdout.trim().to_owned(),
        Ok(_) => {
            if ref_ != "HEAD" {
                return Err(WorktreeError::SourceUnknown(ref_.to_owned()));
            }
            return Err(WorktreeError::UnbornHead);
        }
        Err(_) => {
            if ref_ != "HEAD" {
                return Err(WorktreeError::SourceUnknown(ref_.to_owned()));
            }
            return Err(WorktreeError::UnbornHead);
        }
    };
    let prefix_out = run::run(repo, &["rev-parse", "--show-prefix"], outer)
        .map_err(|err| WorktreeError::PrefixResolve(err.to_string()))?;
    if !prefix_out.ok() {
        return Err(WorktreeError::PrefixResolve(exit_detail(&prefix_out)));
    }
    let prefix = prefix_out.stdout.trim().to_owned();
    if !prefix.is_empty() {
        let object = run::run(
            &top,
            &[
                "cat-file",
                "-t",
                &format!("{}:{}", head, prefix.trim_end_matches('/')),
            ],
            outer,
        )?;
        if !object.ok() || object.stdout.trim() != "tree" {
            return Err(WorktreeError::SubdirectoryMissingFromCommit);
        }
    }
    let branch = run::run(&top, &["symbolic-ref", "--quiet", "--short", "HEAD"], outer)
        .ok()
        .map(|out| out.stdout.trim().to_owned())
        .unwrap_or_default();
    let status_out = run::run(
        &top,
        &["status", "--porcelain=v1", "--untracked-files=normal"],
        outer,
    )
    .map_err(|err| WorktreeError::StatusInspect(err.to_string()))?;
    if !status_out.ok() {
        return Err(WorktreeError::StatusInspect(exit_detail(&status_out)));
    }
    let branch = branch.trim();
    let availability = Availability {
        available: true,
        reason: String::new(),
        repo_root: top.work_tree.clone(),
        branch: branch.to_owned(),
        source_dirty: !status_out.stdout.trim().is_empty()
            && (ref_ == "HEAD" || ref_ == format!("refs/heads/{branch}")),
    };
    Ok(Inspection {
        availability,
        repo: top,
        head,
        prefix,
    })
}

/// Checks head out into a worktree the host just added, under the identity
/// that worktree resolves to now, before anything else has run in it (Go
/// `populate`). The driver listing sees an includeIf keyed on this worktree's
/// gitdir or branch — a checkout during `worktree add` would not.
pub(crate) fn populate(
    root: &str,
    head: &str,
    outer: Option<Instant>,
) -> Result<(), WorktreeError> {
    let repo =
        Repo::open(std::path::Path::new(root), None).map_err(|err| WorktreeError::GitCommand {
            context: "populate Git worktree",
            detail: err.to_string(),
            stderr: String::new(),
        })?;
    let out = run::run(&repo, &["reset", "--hard", head], outer).map_err(|err| {
        WorktreeError::GitCommand {
            context: "populate Git worktree",
            detail: err.to_string(),
            stderr: String::new(),
        }
    })?;
    if !out.ok() {
        return Err(command_error("populate Git worktree", &out));
    }
    Ok(())
}
