//! The repository's local branches, as a branch menu lists them (Go
//! `gitstatus/branches.go`), and the switch to one of them.

use serde::Serialize;

use crate::git::GIT_READ_TIMEOUT;
use crate::git::repo::{GitError, Repo};
use crate::git::status::{Change, parse_porcelain_z};
use crate::git::{Spawned, first_line};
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
            detail: first_line(&out.stderr),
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

/// Why no branch was checked out. The variant is the identity a caller branches
/// on: what the switch printed is only ever a generic refusal's detail, because
/// git localizes its own messages.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SwitchError {
    /// This folder is no repository, so it has no branch to move.
    NotRepository,
    /// The name is nothing git could take for a branch: empty, an option, or
    /// holding a space git would read as a second operand.
    InvalidName { name: String },
    /// No local branch carries that name.
    Unknown(String),
    /// Another linked worktree of this repository holds the branch.
    Busy { worktree: String, name: String },
    /// The tree holds work the switch would overwrite, or leave behind.
    LocalChanges(String),
    /// git refused for a reason only its own words describe.
    Failed(String),
    /// git refused or failed to answer; the typed cause rides along.
    Git(GitError),
}

impl std::fmt::Display for SwitchError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SwitchError::NotRepository => f.write_str("gitstatus: this folder is no repository"),
            SwitchError::InvalidName { name } => {
                write!(f, "gitstatus: {name:?} is not a usable branch name")
            }
            SwitchError::Unknown(name) => {
                write!(f, "gitstatus: no local branch with that name: {name}")
            }
            SwitchError::Busy { worktree, name } => {
                write!(f, "gitstatus: {worktree} holds {name}")
            }
            SwitchError::LocalChanges(detail) => {
                write!(
                    f,
                    "gitstatus: uncommitted changes would be overwritten: {detail}"
                )
            }
            SwitchError::Failed(detail) => {
                write!(f, "gitstatus: git refused to switch branches: {detail}")
            }
            SwitchError::Git(err) => write!(f, "gitstatus: {err}"),
        }
    }
}

impl std::error::Error for SwitchError {}

impl From<GitError> for SwitchError {
    fn from(err: GitError) -> Self {
        SwitchError::Git(err)
    }
}

/// Whether a request names something git could take for a branch: the guard is
/// structural, so a name is never handed to git as an operand that reads as an
/// option, and a name with a space in it never reads as two.
pub fn valid_branch_name(name: &str) -> bool {
    let name = name.trim();
    !name.is_empty() && !name.starts_with('-') && !name.contains([' ', '\t', '\r', '\n', '\0'])
}

/// Checks out the named local branch. A branch another worktree of this
/// repository holds, and any work the target would overwrite, are refused from
/// the facts the tree states outright — before git runs, because git localizes
/// what it prints. Hooks and signing never run, the contract every write here
/// keeps.
pub fn switch_branch(
    repo: &Repo,
    name: &str,
    deadline: Option<Instant>,
) -> Result<(), SwitchError> {
    let deadline = deadline.unwrap_or_else(|| Instant::now() + GIT_READ_TIMEOUT);
    if !repo.valid() {
        return Err(SwitchError::NotRepository);
    }
    let name = name.trim();
    if !valid_branch_name(name) {
        return Err(SwitchError::InvalidName {
            name: name.to_owned(),
        });
    }
    let (locals, _) = branches(repo, Some(deadline))?;
    let Some(target) = locals.iter().find(|branch| branch.name == name) else {
        return Err(SwitchError::Unknown(name.to_owned()));
    };
    // Another worktree holds it: git would refuse, and the fact is already on the
    // list — no need to hear it from stderr.
    if !target.worktree.is_empty() {
        return Err(SwitchError::Busy {
            worktree: target.worktree.clone(),
            name: name.to_owned(),
        });
    }
    // The branch HEAD is on: nothing to move, and git answers this as success.
    if target.current {
        return Ok(());
    }
    let top = repo.top();
    pre_flight(&top, &repo.work_tree, name, deadline)?;
    let out = top.run(
        &["switch", "--no-guess", "--no-overwrite-ignore", "--", name],
        Some(deadline),
    )?;
    if out.ok() {
        return Ok(());
    }
    if out.stopped {
        return Err(SwitchError::Git(answer(&out)));
    }
    Err(SwitchError::Failed(first_line(&out.stderr)))
}

/// git answered and its answer was no, or the deadline stopped it; a stop is not
/// an exit code.
fn answer(out: &Spawned) -> GitError {
    if out.stopped {
        return GitError::Unavailable("stopped by the git read deadline".to_owned());
    }
    GitError::Exit {
        code: out.code,
        detail: first_line(&out.stderr),
    }
}

/// Protects tracked work and the untracked or ignored paths the target would
/// overwrite, file/directory replacements included. Unrelated local paths ride
/// along with the switch.
fn pre_flight(
    top: &Repo,
    work_tree: &str,
    name: &str,
    deadline: Instant,
) -> Result<(), SwitchError> {
    let out = top.run(
        &[
            "status",
            "--porcelain=v1",
            "-z",
            "--untracked-files=all",
            "--ignored=matching",
        ],
        Some(deadline),
    )?;
    if !out.ok() {
        return Err(SwitchError::Git(answer(&out)));
    }
    let changes = parse_porcelain_z(&out.stdout);
    let (local, tracked): (Vec<&Change>, Vec<&Change>) = changes
        .iter()
        .partition(|change| matches!(change.status.as_str(), "??" | "!!"));
    let Some(blocker) = tracked.first() else {
        return walk_local_work(&local, top, work_tree, name, deadline);
    };
    Err(SwitchError::LocalChanges(format!(
        "{} has uncommitted changes; commit or stash first",
        blocker.path
    )))
}

/// The tree holds no tracked work, so only the paths git left behind can stand in
/// the target's way: an untracked file it names, or a directory it would replace.
fn walk_local_work(
    local: &[&Change],
    top: &Repo,
    work_tree: &str,
    name: &str,
    deadline: Instant,
) -> Result<(), SwitchError> {
    if local.is_empty() {
        return Ok(());
    }
    let tree = top.run(
        &[
            "ls-tree",
            "-r",
            "--name-only",
            "-z",
            &format!("refs/heads/{name}"),
            "--",
        ],
        Some(deadline),
    )?;
    if !tree.ok() {
        return Err(SwitchError::Git(answer(&tree)));
    }
    let held = Held::parse(&tree.stdout);
    for change in local {
        let path = change.path.as_str();
        if let Some(collision) = ignored_collision(work_tree, path, &held) {
            return Err(SwitchError::LocalChanges(format!(
                "{collision} is ignored and {name} would overwrite it"
            )));
        }
        let mut name_at = path.trim_end_matches('/');
        loop {
            if held.overwrites(name_at) {
                return Err(SwitchError::LocalChanges(format!(
                    "{path} is untracked or ignored and {name} would overwrite it"
                )));
            }
            let Some(parent) = name_at.rsplit_once('/').map(|(head, _)| head) else {
                break;
            };
            name_at = parent;
        }
    }
    Ok(())
}

/// What the target branch holds: every path it names, and every directory those
/// paths pass through, because a file where the tree has a directory — or the
/// other way round — is a collision git refuses.
struct Held {
    paths: std::collections::HashSet<String>,
    directories: std::collections::HashSet<String>,
}

impl Held {
    fn parse(raw: &[u8]) -> Self {
        let mut held = Self {
            paths: std::collections::HashSet::new(),
            directories: std::collections::HashSet::new(),
        };
        for bytes in raw.split(|b| *b == 0) {
            if bytes.is_empty() {
                continue;
            }
            let path = String::from_utf8_lossy(bytes).into_owned();
            for ancestor in path.match_indices('/').map(|(at, _)| path[..at].to_owned()) {
                held.directories.insert(ancestor);
            }
            held.paths.insert(path);
        }
        held
    }

    /// Whether the target would write over `path`, as a file, a directory, or the
    /// replacement of one by the other.
    fn overwrites(&self, path: &str) -> bool {
        self.paths.contains(path) || self.directories.contains(path)
    }
}

/// For an ignored directory the target holds files under, the local path that
/// stands in the way. Matching ignores collapse whole directories, so only the
/// target's own paths beneath one are inspected: an unrelated ignored sibling
/// never blocks a switch.
fn ignored_collision(root: &str, directory: &str, held: &Held) -> Option<String> {
    if !directory.ends_with('/') || held.paths.contains(directory.trim_end_matches('/')) {
        return None;
    }
    let path = directory.trim_end_matches('/');
    let Ok(info) = std::fs::symlink_metadata(std::path::Path::new(root).join(path)) else {
        return None;
    };
    if !info.is_dir() {
        return Some(path.to_owned());
    }
    for target in &held.paths {
        let Some(below) = target.strip_prefix(directory) else {
            continue;
        };
        let mut walk = path.to_owned();
        for part in below.split('/') {
            walk = format!("{walk}/{part}");
            let Ok(inner) = std::fs::symlink_metadata(std::path::Path::new(root).join(&walk))
            else {
                break;
            };
            if walk == *target || !inner.is_dir() {
                return Some(walk);
            }
        }
    }
    None
}
