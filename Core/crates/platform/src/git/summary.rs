//! The work tree's one-line identity (Go `gitstatus/summary.go`): what a heading
//! or a repository list draws, and — for the one panel that wants it — how far the
//! tree has drifted from HEAD.

use serde::Serialize;

use crate::git::GIT_READ_TIMEOUT;
use crate::git::repo::Repo;
use crate::git::status::{parse_numstat_z, parse_porcelain_z};
use std::path::Path;
use std::time::Instant;

/// Where a work tree is, which branch it is on, and how far it has drifted.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Info {
    pub name: String,
    /// The checked-out branch; the short SHA when HEAD is detached.
    pub branch: String,
    pub detached: bool,
    /// Lines the tree adds and drops against HEAD. Counts git declines to give —
    /// a binary file — stay out of the total rather than becoming a guess.
    pub added: i64,
    pub removed: i64,
    /// Paths git does not know yet.
    pub untracked: i64,
}

/// Reads [`Info`] from the work tree's root, whatever subdirectory the session
/// opened in, with no counts. A caller that only names a repository reads this and
/// leaves the diff to the repository that is open (Go `Identity`); nothing here
/// costs more than the two reads that name a branch.
pub fn identity(repo: &Repo, deadline: Option<Instant>) -> (Info, bool) {
    let deadline = deadline.unwrap_or_else(|| Instant::now() + GIT_READ_TIMEOUT);
    let info = named(repo, deadline);
    // A read the deadline cut short says nothing about the branch, so the name
    // alone is not an answer (Go checks the context after `branchOf`).
    match info {
        Some(info) if Instant::now() < deadline => (info, true),
        _ => (Info::default(), false),
    }
}

/// The same identity with the drift counts filled in (Go `Summary`). `ok` is false
/// for a workspace that is not version controlled and for a read the deadline cut
/// short: half a count is not an answer, and the caller's fallback distinguishes
/// the two cases from a failure it cannot say anything about.
pub fn summary(repo: &Repo, deadline: Option<Instant>) -> (Info, bool) {
    let deadline = deadline.unwrap_or_else(|| Instant::now() + GIT_READ_TIMEOUT);
    let Some(mut info) = named(repo, deadline) else {
        return (Info::default(), false);
    };
    let top = repo.top();
    if let Some(raw) = stdout(&top, &["diff", "--numstat", "-z", "HEAD", "--"], deadline) {
        for counts in parse_numstat_z(raw.as_bytes()).values() {
            info.added += counts.added.unwrap_or(0);
            info.removed += counts.removed.unwrap_or(0);
        }
    }
    if let Some(raw) = stdout(
        &top,
        &["status", "--porcelain=v1", "-z", "--untracked-files=normal"],
        deadline,
    ) {
        info.untracked = parse_porcelain_z(raw.as_bytes())
            .iter()
            .filter(|change| change.status == "??")
            .count() as i64;
    }
    if Instant::now() >= deadline {
        return (Info::default(), false);
    }
    (info, true)
}

/// The name and the branch: the part every caller owes, before any counting.
fn named(repo: &Repo, deadline: Instant) -> Option<Info> {
    if !repo.valid() {
        return None;
    }
    let top = repo.top();
    let (branch, detached) = branch_of(&top, deadline);
    Some(Info {
        name: Path::new(&top.work_tree)
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default(),
        branch,
        detached,
        ..Info::default()
    })
}

/// The branch HEAD names, or the short SHA when it is detached. Two reads because
/// `symbolic-ref` answers nothing for a detached head, and an empty repository
/// has neither answer yet.
fn branch_of(top: &Repo, deadline: Instant) -> (String, bool) {
    if let Some(name) = stdout(top, &["symbolic-ref", "--quiet", "HEAD"], deadline) {
        let name = name.trim().to_owned();
        if !name.is_empty() {
            return (
                name.strip_prefix("refs/heads/").unwrap_or(&name).to_owned(),
                false,
            );
        }
    }
    if let Some(name) = stdout(top, &["rev-parse", "--short", "HEAD"], deadline) {
        let name = name.trim().to_owned();
        if !name.is_empty() {
            return (name, true);
        }
    }
    ("HEAD".to_owned(), true)
}

/// One read's stdout; a refusal, a stopped git, or a repository that could not be
/// asked all answer `None`, which is what the counts above read as "not said".
fn stdout(repo: &Repo, args: &[&str], deadline: Instant) -> Option<String> {
    let out = repo.run(args, Some(deadline)).ok()?;
    if !out.ok() {
        return None;
    }
    Some(String::from_utf8_lossy(&out.stdout).into_owned())
}
