//! What one commit changed (Go `gitstatus/commitdetail.go`): the listed files
//! and one path's diff, read without writing anything, so no hook, textconv or
//! external diff driver runs.

use serde::Serialize;

use crate::git::repo::{GitError, Repo};
use crate::git::status::{
    MAX_DIFF_BYTES, Numstat, ReadError, parse_numstat_z, safe_rel, take_bytes,
};
use crate::git::{DEV_NULL, GIT_READ_TIMEOUT};
use std::time::Instant;

/// Bounds the files listed for one commit (Go `MaxCommitFiles`).
pub const MAX_COMMIT_FILES: usize = 500;

/// One path a commit changed. `old_path` is set for a rename or copy. Absent
/// counts print nothing: git did not count a binary file, which is not zero.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CommitFile {
    pub path: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub old_path: String,
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub insertions: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deletions: Option<i64>,
}

/// Why a commit id could not be read: text that is not an id at all, a well-formed
/// id naming nothing in this repository, or git itself failing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CommitError {
    /// Not 7 to 64 hex digits — a bad request, and also what keeps a caller's text
    /// from ever being read as an option.
    BadCommit,
    /// A well-formed id that names no commit of this repository.
    NoSuchCommit,
    /// git was asked and did not answer usefully.
    Git(GitError),
    /// A caller-supplied path named something outside the tree.
    PathOutsideTree,
}

impl std::fmt::Display for CommitError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CommitError::BadCommit => f.write_str("gitstatus: not a commit id"),
            CommitError::NoSuchCommit => f.write_str("gitstatus: no such commit"),
            CommitError::PathOutsideTree => {
                f.write_str("gitstatus: path is outside the working tree")
            }
            CommitError::Git(err) => write!(f, "gitstatus: resolve commit: {err}"),
        }
    }
}

impl std::error::Error for CommitError {}

impl From<GitError> for CommitError {
    fn from(err: GitError) -> Self {
        CommitError::Git(err)
    }
}

impl From<ReadError> for CommitError {
    fn from(err: ReadError) -> Self {
        match err {
            ReadError::PathOutsideTree => CommitError::PathOutsideTree,
            ReadError::Git(err) => CommitError::Git(err),
        }
    }
}

/// Lists what one commit changed against its first parent, or against the empty
/// tree for a root commit. `ok` is false for a workspace that is not version
/// controlled; a `true` with an error means the repository was readable and the
/// commit was not.
pub fn commit_files(
    repo: &Repo,
    id: &str,
    deadline: Option<Instant>,
) -> Result<(Vec<CommitFile>, bool, bool), CommitError> {
    let deadline = deadline.unwrap_or_else(|| Instant::now() + GIT_READ_TIMEOUT);
    if !repo.valid() {
        return Ok((Vec::new(), false, false));
    }
    let top = repo.top();
    let base = commit_base(repo, id, deadline)?;
    let raw = read(
        &top,
        &[
            "diff",
            "--no-color",
            "-M",
            "-z",
            "--name-status",
            &base,
            id,
            "--",
        ],
        deadline,
    )?;
    let counts = read(
        &top,
        &[
            "diff",
            "--no-color",
            "-M",
            "-z",
            "--numstat",
            &base,
            id,
            "--",
        ],
        deadline,
    )
    .unwrap_or_default();
    let stat = parse_numstat_z(counts.as_bytes());
    let (files, truncated) = parse_name_status_z(raw.as_bytes(), &stat);
    Ok((files, truncated, true))
}

/// Decodes `git diff --name-status -z` beside its numstat counts (Go
/// `CommitFiles`' loop): a rename or copy record spends two fields on its paths,
/// and a list cut at the ceiling says so instead of reading as the whole truth.
pub(crate) fn parse_name_status_z(
    raw: &[u8],
    stat: &std::collections::HashMap<String, Numstat>,
) -> (Vec<CommitFile>, bool) {
    let mut files: Vec<CommitFile> = Vec::new();
    let mut truncated = false;
    let parts = split_nul(raw);
    let mut i = 0;
    while i < parts.len() {
        // The status letter is one byte; a record that does not start with one is
        // not a record this decoder can read.
        let Some(first) = parts[i].as_bytes().first().copied() else {
            i += 1;
            continue;
        };
        let mut file = CommitFile {
            path: String::new(),
            old_path: String::new(),
            status: (first as char).to_string(),
            insertions: None,
            deletions: None,
        };
        match first {
            b'R' | b'C' => {
                if i + 2 >= parts.len() {
                    return (files, truncated);
                }
                file.old_path = parts[i + 1].clone();
                file.path = parts[i + 2].clone();
                i += 2;
            }
            _ => {
                if i + 1 >= parts.len() {
                    return (files, truncated);
                }
                file.path = parts[i + 1].clone();
                i += 1;
            }
        }
        if let Some(counts) = stat.get(&file.path) {
            file.insertions = counts.added;
            file.deletions = counts.removed;
        }
        if files.len() >= MAX_COMMIT_FILES {
            truncated = true;
            break;
        }
        files.push(file);
        i += 1;
    }
    (files, truncated)
}

/// One path's diff within one commit, against the same base [`commit_files`]
/// uses, capped at [`MAX_DIFF_BYTES`].
pub fn commit_diff(
    repo: &Repo,
    id: &str,
    path: &str,
    deadline: Option<Instant>,
) -> Result<(String, bool), CommitError> {
    let deadline = deadline.unwrap_or_else(|| Instant::now() + GIT_READ_TIMEOUT);
    let top = repo.top();
    let rel = safe_rel(path)?;
    let base = commit_base(repo, id, deadline)?;
    let raw = read(
        &top,
        &["diff", "--no-color", "-M", &base, id, "--", &rel],
        deadline,
    )?;
    if raw.len() > MAX_DIFF_BYTES {
        return Ok((take_bytes(&raw, MAX_DIFF_BYTES), true));
    }
    Ok((raw, false))
}

/// What a commit is measured against: its first parent, or the empty tree when it
/// has none. The id is checked to be a commit before anything runs with it (Go
/// `commitBase`), so a caller's text never reaches git unchecked.
pub fn commit_base(repo: &Repo, id: &str, deadline: Instant) -> Result<String, CommitError> {
    if !valid_commit_id(id) {
        return Err(CommitError::BadCommit);
    }
    let top = repo.top();
    let verify = format!("{id}^{{commit}}");
    let out = top.run(
        &["rev-parse", "--verify", "--quiet", &verify],
        Some(deadline),
    )?;
    if !out.ok() {
        // With --quiet git answers an id that names no commit with exit status 1
        // and nothing else; any other failure is git not working, which says
        // nothing about the commit.
        if out.code == Some(1) && !out.stopped {
            return Err(CommitError::NoSuchCommit);
        }
        return Err(CommitError::Git(crate::git::repo::open_failure(
            &out, &top.dir,
        )));
    }
    let parent = format!("{id}^1");
    if let Ok(base) = read(
        &top,
        &["rev-parse", "--verify", "--quiet", &parent],
        deadline,
    ) {
        return Ok(base.trim().to_owned());
    }
    Ok(read(
        &top,
        &["hash-object", "-t", "tree", "--", DEV_NULL],
        deadline,
    )?
    .trim()
    .to_owned())
}

/// Whether `id` is 7 to 64 hex digits — the shape Go's regexp admits, checked
/// structurally so no pattern engine stands between a request and an operand.
pub fn valid_commit_id(id: &str) -> bool {
    let bytes = id.as_bytes();
    (7..=64).contains(&bytes.len()) && bytes.iter().all(u8::is_ascii_hexdigit)
}

/// Reads one command's stdout, refusing a non-zero exit.
fn read(repo: &Repo, args: &[&str], deadline: Instant) -> Result<String, CommitError> {
    let out = repo.run(args, Some(deadline))?;
    if !out.ok() {
        return Err(CommitError::Git(GitError::Exit {
            code: out.code,
            detail: crate::git::first_line(&out.stderr),
        }));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Splits a `-z` payload into its fields, keeping empty ones, which is how a
/// rename record's blank path reaches the reader.
pub(crate) fn split_nul(raw: &[u8]) -> Vec<String> {
    raw.split(|b| *b == 0)
        .map(|field| String::from_utf8_lossy(field).into_owned())
        .collect()
}
