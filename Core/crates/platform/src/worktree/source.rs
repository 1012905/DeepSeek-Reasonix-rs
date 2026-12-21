//! The starting points a worktree can be cut from (Go `source.go`).

use std::time::Instant;

use super::error::WorktreeError;
use super::run::{self, exit_detail};
use crate::git::Repo;
use crate::worktree::Source;

/// The local and remote-tracking branches a new, independently named branch
/// can start from (Go `Sources`): branches checked out by other worktrees
/// remain valid starting points, and nothing is ever fetched.
pub fn sources(repo: &Repo, outer: Option<Instant>) -> Result<Vec<Source>, WorktreeError> {
    let mut list: Vec<Source> = Vec::new();
    if !repo.valid() {
        return Ok(list);
    }
    let out = run::run(
        &repo.top(),
        &[
            "for-each-ref",
            "--sort=refname",
            "--format=%(refname)%00%(HEAD)%00%(symref)",
            "refs/heads/",
            "refs/remotes/",
        ],
        outer,
    )?;
    if !out.ok() {
        return Err(WorktreeError::GitCommand {
            context: "list the repository's branches",
            detail: exit_detail(&out),
            stderr: String::new(),
        });
    }
    for line in out.stdout.split('\n') {
        let fields: Vec<&str> = line.split('\0').collect();
        if fields.len() != 3 || !fields[2].is_empty() {
            continue;
        }
        let remote = fields[0].starts_with("refs/remotes/");
        let name = fields[0]
            .strip_prefix("refs/heads/")
            .unwrap_or(fields[0])
            .strip_prefix("refs/remotes/")
            .unwrap_or(fields[0]);
        list.push(Source {
            r#ref: fields[0].to_owned(),
            name: name.to_owned(),
            remote,
            current: fields[1] == "*",
        });
    }
    Ok(list)
}
