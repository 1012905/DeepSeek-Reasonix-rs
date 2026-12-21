//! The repository's local branches, as a branch menu lists them (Go
//! `gitstatus/branches.go`). The switch is a write and lives in another slice.

use serde::Serialize;

use crate::git::GIT_READ_TIMEOUT;
use crate::git::repo::{GitError, Repo};
use std::time::Instant;

/// One local branch. `current` marks the branch HEAD names; a detached HEAD marks
/// none, because there is no branch to mark. `worktree` names a linked worktree of
/// the same repository holding this branch checked out, which is why git would
/// refuse to check it out here too.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Branch {
    pub name: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub current: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub worktree: String,
}

/// Lists the repository's local branches, sorted by name, the current one marked.
/// `ok` is false for a workspace that is not version controlled.
pub fn branches(repo: &Repo, deadline: Option<Instant>) -> Result<(Vec<Branch>, bool), GitError> {
    let deadline = deadline.unwrap_or_else(|| Instant::now() + GIT_READ_TIMEOUT);
    if !repo.valid() {
        return Ok((Vec::new(), false));
    }
    let top = repo.top();
    let out = top.run(
        &[
            "for-each-ref",
            "--format=%(refname:lstrip=2)%00%(HEAD)%00%(worktreepath)",
            "--sort=refname",
            "refs/heads",
        ],
        Some(deadline),
    )?;
    if !out.ok() {
        return Err(GitError::Exit {
            code: out.code,
            detail: crate::git::first_line(&out.stderr),
        });
    }
    Ok((parse_refs(&out.stdout, &repo.work_tree), true))
}

/// Decodes a `for-each-ref` payload written with the format above: records are
/// newline-separated, the three fields inside one record are NUL-separated.
/// A tag sharing a branch's name is no row, because only `refs/heads` is listed.
pub(crate) fn parse_refs(raw: &[u8], work_tree: &str) -> Vec<Branch> {
    let mut list: Vec<Branch> = Vec::new();
    for line in String::from_utf8_lossy(raw).split('\n') {
        let fields: Vec<&str> = line.splitn(3, '\0').collect();
        if fields.len() < 2 || fields[0].is_empty() {
            continue;
        }
        let mut branch = Branch {
            name: fields[0].to_owned(),
            current: fields[1].trim() == "*",
            worktree: String::new(),
        };
        if fields.len() == 3 {
            // The work tree this repo was resolved for is not a blocker for
            // itself, and Windows spells one path in more than one case.
            let at = fields[2].trim();
            if !at.is_empty() && !same_tree(at, work_tree) {
                branch.worktree = at.to_owned();
            }
        }
        list.push(branch);
    }
    list
}

/// Compares two spellings of one directory: cleaned for the separators a client
/// trimmed differently, link-resolved because macOS spells one directory `/var`
/// and `/private/var`, and case-folded because Windows and git disagree (Go
/// `sameTree`).
pub(crate) fn same_tree(a: &str, b: &str) -> bool {
    if a.is_empty() || b.is_empty() {
        return false;
    }
    let (a, b) = (
        crate::path_clean::clean_lexical(std::path::Path::new(a)),
        crate::path_clean::clean_lexical(std::path::Path::new(b)),
    );
    if a == b {
        return true;
    }
    let (Some(ra), Some(rb)) = (real(&a), real(&b)) else {
        return false;
    };
    if ra == rb {
        return true;
    }
    cfg!(windows)
        && ra
            .to_string_lossy()
            .eq_ignore_ascii_case(&rb.to_string_lossy())
}

fn real(path: &std::path::Path) -> Option<std::path::PathBuf> {
    let resolved = std::fs::canonicalize(path).ok()?;
    Some(crate::git::repo::strip_verbatim(&resolved))
}
