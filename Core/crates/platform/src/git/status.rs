//! What a working tree currently differs by (Go `internal/platform/gitstatus`).
//!
//! The difference is the point: a file the agent created and a shell command
//! then removed leaves two tool events behind and no change on disk, and only the
//! tree can say so. Every read asks git through [`crate::git::Repo`], so a
//! repository's own configuration cannot run a program while the host is looking.

use serde::Serialize;

use crate::git::repo::{GitError, Repo};
use crate::git::{DEV_NULL, GIT_READ_TIMEOUT};
use std::path::{Path, PathBuf};
use std::time::Instant;

/// Caps one path's diff. A generated file can differ by megabytes, and a panel
/// holding all of it is not being read — the cap is reported on the answer
/// rather than applied behind the reader's back (Go `MaxDiffBytes`).
pub const MAX_DIFF_BYTES: usize = 512 << 10;

/// Past this size an untracked file's line count is not worth the read and stays
/// unsaid (Go `newFileCountLimit`).
pub(crate) const NEW_FILE_COUNT_LIMIT: u64 = 2 << 20;

/// Why a git read could not answer, in the three answers a caller has to tell
/// apart: the request named something outside the tree, git refused, or git did
/// not answer at all.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReadError {
    /// A caller-supplied path is absolute, traverses out, or reads as an option.
    PathOutsideTree,
    /// git itself refused or failed; the typed cause rides along.
    Git(GitError),
}

impl std::fmt::Display for ReadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ReadError::PathOutsideTree => {
                f.write_str("gitstatus: path is outside the working tree")
            }
            ReadError::Git(err) => write!(f, "gitstatus: {err}"),
        }
    }
}

impl std::error::Error for ReadError {}

impl From<GitError> for ReadError {
    fn from(err: GitError) -> Self {
        ReadError::Git(err)
    }
}

/// One path git reports as differing from HEAD. `status` is the porcelain XY
/// code with surrounding space trimmed: "M", "A", "D", "R", "??".
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Change {
    pub path: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub old_path: String,
    pub status: String,
    /// The index differs from HEAD for this path.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub staged: bool,
    /// The work tree differs from the index, or the path is untracked.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unstaged: bool,
    /// `None` is "git did not say" — a binary file, or one nothing counted —
    /// which is a different fact than being changed by nothing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub insertions: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deletions: Option<i64>,
}

impl Change {
    /// Whether the path is gone from the tree.
    pub fn deleted(&self) -> bool {
        self.status.contains('D')
    }

    /// Whether the path is new — staged or still untracked.
    pub fn added(&self) -> bool {
        self.status.contains('A') || self.status == "??"
    }
}

/// Lists the changes under the directory `repo` was resolved for. `ok` is false
/// for a workspace that is not version controlled — a fallback signal, not a
/// failure — and an error means git was asked and did not answer usefully.
pub fn status(repo: &Repo, deadline: Option<Instant>) -> Result<(Vec<Change>, bool), ReadError> {
    let deadline = deadline.unwrap_or_else(|| Instant::now() + GIT_READ_TIMEOUT);
    if !repo.valid() || repo.dir.trim().is_empty() {
        return Ok((Vec::new(), false));
    }
    // Porcelain paths stay repository-relative even when run from a subdirectory,
    // and Windows spells one directory as both an 8.3 and a long path — so the
    // prefix comes from git rather than from a relative computation.
    let prefix_raw = read(repo, &["rev-parse", "--show-prefix"], deadline)?;
    let prefix = trim_slashes(&prefix_raw);
    let raw = read(
        repo,
        &[
            "status",
            "--porcelain=v1",
            "-z",
            "--untracked-files=all",
            "--",
            ".",
        ],
        deadline,
    )?;
    let mut out: Vec<Change> = Vec::new();
    for mut change in parse_porcelain_z(raw.as_bytes()) {
        change.path = rel_from_prefix(&repo.dir, &prefix, &change.path);
        if change.path.is_empty() {
            continue;
        }
        change.old_path = rel_from_prefix(&repo.dir, &prefix, &change.old_path);
        out.push(change);
    }
    count_lines(repo, &mut out, deadline);
    Ok((out, true))
}

/// Fills in how much each path differs by. Tracked paths come from one numstat;
/// git spells a binary file "-", which stays uncounted. Untracked files have
/// nothing to diff against, so their whole length is the addition. A failed
/// count leaves the numbers unsaid rather than failing the listing.
fn count_lines(repo: &Repo, changes: &mut [Change], deadline: Instant) {
    if let Ok(raw) = read(
        repo,
        &["diff", "--numstat", "-z", "HEAD", "--", "."],
        deadline,
    ) {
        let by_path = parse_numstat_z(raw.as_bytes());
        for change in changes.iter_mut() {
            if let Some(counts) = by_path.get(&change.path) {
                change.insertions = counts.added;
                change.deletions = counts.removed;
            }
        }
    }
    for change in changes.iter_mut() {
        if change.insertions.is_some() || change.deletions.is_some() || change.status != "??" {
            continue;
        }
        let joined = Path::new(&repo.dir).join(Path::new(&change.path));
        if let Some(lines) = new_file_lines(&joined) {
            change.insertions = Some(lines);
            change.deletions = Some(0);
        }
    }
}

/// One path's numstat counts, either of which git may decline to give.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Numstat {
    pub(crate) added: Option<i64>,
    pub(crate) removed: Option<i64>,
}

/// Decodes `git diff --numstat -z` (Go `ParseNumstatZ`). A plain record is the
/// counts and the path. A rename or copy is the counts, a tab, NUL, the old
/// path, NUL and the new path; the counts are filed under the new path, which is
/// the name porcelain status reports. Trimming the record first would eat that
/// tab and make the rename look like a short line.
pub(crate) fn parse_numstat_z(raw: &[u8]) -> std::collections::HashMap<String, Numstat> {
    let mut out = std::collections::HashMap::new();
    let parts: Vec<&[u8]> = raw.split(|b| *b == 0).collect();
    let mut i = 0;
    while i < parts.len() {
        if !parts[i].is_empty() {
            let record = String::from_utf8_lossy(parts[i]).into_owned();
            let fields: Vec<&str> = record.splitn(3, '\t').collect();
            if fields.len() == 3 {
                let mut path = fields[2].to_owned();
                if path.is_empty() {
                    if i + 2 >= parts.len() {
                        break;
                    }
                    i += 2;
                    path = String::from_utf8_lossy(parts[i]).into_owned();
                }
                if !path.is_empty() {
                    out.insert(
                        path,
                        Numstat {
                            added: count_or_nil(fields[0]),
                            removed: count_or_nil(fields[1]),
                        },
                    );
                }
            }
        }
        i += 1;
    }
    out
}

/// Reads one numstat column. "-" is git saying it did not count this one, which
/// is not zero.
fn count_or_nil(field: &str) -> Option<i64> {
    field.trim().parse::<i64>().ok()
}

/// Counts an untracked file's lines, or `None` when the count is not owed: a
/// directory, a file past the size bound, or one holding a NUL, which is not
/// text whose lines anyone is reading.
fn new_file_lines(path: &Path) -> Option<i64> {
    // Go stats through a link, so the size bound applies to the bytes the count
    // would read rather than to the link's own spelling.
    let meta = std::fs::metadata(path).ok()?;
    if meta.is_dir() || meta.len() > NEW_FILE_COUNT_LIMIT {
        return None;
    }
    let body = std::fs::read(path).ok()?;
    if body.contains(&0) {
        return None;
    }
    if body.is_empty() {
        return Some(0);
    }
    Some(body.iter().filter(|b| **b == b'\n').count() as i64 + 1)
}

/// Decodes `git status --porcelain=v1 -z` (Go `ParsePorcelainZ`). Rename and
/// copy entries spend a second NUL-separated field on the source path.
pub fn parse_porcelain_z(raw: &[u8]) -> Vec<Change> {
    let parts: Vec<&[u8]> = raw.split(|b| *b == 0).collect();
    let mut out: Vec<Change> = Vec::new();
    let mut i = 0;
    while i < parts.len() {
        let part = parts[i];
        if part.len() < 4 {
            i += 1;
            continue;
        }
        let status = String::from_utf8_lossy(&part[..2]).into_owned();
        let mut entry = Change {
            path: String::from_utf8_lossy(&part[3..]).into_owned(),
            old_path: String::new(),
            status: status.trim().to_owned(),
            staged: !status.starts_with(' ') && !status.starts_with('?'),
            unstaged: !status.ends_with(' '),
            insertions: None,
            deletions: None,
        };
        if status.contains(['R', 'C']) && i + 1 < parts.len() {
            i += 1;
            entry.old_path = String::from_utf8_lossy(parts[i]).into_owned();
        }
        out.push(entry);
        i += 1;
    }
    out
}

/// Normalises a status path to a slash-separated path inside `base`, or the empty
/// string when it escapes `base` (Go `RelPath`).
pub fn rel_path(base: &str, path: &str) -> String {
    let trimmed = path.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let mut rel = PathBuf::from(trimmed);
    if root_spelled(trimmed) {
        rel = match rel.strip_prefix(base) {
            Ok(rest) => rest.to_path_buf(),
            Err(_) => return String::new(),
        };
    }
    clean_rel(&rel.to_string_lossy()).unwrap_or_default()
}

/// Whether a path is spelled from a filesystem root. Windows reads a leading
/// separator that way whatever follows it, which Rust's `is_absolute` reserves
/// for a rooted drive spelling (Go `filepath.IsAbs`).
fn root_spelled(text: &str) -> bool {
    text.starts_with('/')
        || (cfg!(windows) && text.starts_with('\\'))
        || Path::new(text).is_absolute()
}

/// Cleans an operand the way Go `filepath.Clean` does and refuses it in the same
/// pass: an unresolvable `..` survives the clean, so a result that starts with one
/// — or names the base itself — sits above the tree. `None` is that refusal.
/// The crate's shared cleaner drops a leading `..` instead, which is right for
/// comparing resolved directories and wrong for deciding confinement.
fn clean_rel(text: &str) -> Option<String> {
    const UNIX_SEPS: &[char] = &['/'];
    const WINDOWS_SEPS: &[char] = &['/', '\\'];
    let seps: &[char] = if cfg!(windows) {
        WINDOWS_SEPS
    } else {
        UNIX_SEPS
    };
    let mut parts: Vec<&str> = Vec::new();
    for part in text.split(seps) {
        match part {
            "" | "." => {}
            ".." => {
                if parts.last().is_some_and(|last| *last != "..") {
                    parts.pop();
                } else {
                    parts.push("..");
                }
            }
            other => parts.push(other),
        }
    }
    if parts.is_empty() || parts[0] == ".." {
        return None;
    }
    Some(parts.join("/"))
}

/// Keeps a caller-supplied operand inside the tree and out of the option position.
/// Three things are refused (Go `safeRel`): a leading dash, a root spelling, and a
/// traversal. Nothing else is needed to confine it — every operand goes after
/// `--` and git resolves it against the repository the identity names.
pub fn safe_rel(rel: &str) -> Result<String, ReadError> {
    let trimmed = rel.trim();
    if trimmed.is_empty()
        || trimmed.starts_with('-')
        || root_spelled(trimmed)
        || trimmed.contains('\0')
    {
        return Err(ReadError::PathOutsideTree);
    }
    clean_rel(trimmed).ok_or(ReadError::PathOutsideTree)
}

/// One path's working-tree diff, measured against HEAD so a staged change is
/// included with an unstaged one. Untracked files are diffed against the null
/// device instead: they have nothing in HEAD, and that is the only way git
/// prints them without first writing to the index.
pub fn diff(
    repo: &Repo,
    path: &str,
    deadline: Option<Instant>,
) -> Result<(String, bool), ReadError> {
    let deadline = deadline.unwrap_or_else(|| Instant::now() + GIT_READ_TIMEOUT);
    let rel = safe_rel(path)?;
    let mut text = String::new();
    if repo.valid() {
        text = if tracked(repo, &rel, deadline) {
            match read(repo, &["diff", "--no-color", "HEAD", "--", &rel], deadline) {
                // A repository with no commits has no HEAD to name; everything
                // in it is either staged or untracked.
                Ok(out) => out,
                Err(_) => read(repo, &["diff", "--no-color", "--", &rel], deadline)?,
            }
        } else {
            // --no-index exits 1 when the two sides differ, which is the whole
            // point of asking, so only the answer matters here.
            stdout_of(
                repo,
                &["diff", "--no-color", "--no-index", "--", DEV_NULL, &rel],
                deadline,
            )?
        };
    }
    if text.len() > MAX_DIFF_BYTES {
        return Ok((take_bytes(&text, MAX_DIFF_BYTES), true));
    }
    Ok((text, false))
}

/// Whether git already knows the path. The answer decides which diff can say
/// anything at all, so it is asked rather than inferred from an empty result: an
/// unchanged tracked file and an untracked one both diff to nothing against HEAD.
fn tracked(repo: &Repo, rel: &str, deadline: Instant) -> bool {
    repo_exit_zero(repo, &["ls-files", "--error-unmatch", "--", rel], deadline)
}

/// Runs one read and returns stdout only when git exited zero.
fn read(repo: &Repo, args: &[&str], deadline: Instant) -> Result<String, ReadError> {
    let out = repo.run(args, Some(deadline))?;
    if !out.ok() {
        return Err(ReadError::Git(GitError::Exit {
            code: out.code,
            detail: crate::git::first_line(&out.stderr),
        }));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// [`read`] for the calls whose non-zero exit is the answer, not a failure: only
/// a refusal or a stopped git travels out as an error.
fn stdout_of(repo: &Repo, args: &[&str], deadline: Instant) -> Result<String, ReadError> {
    let out = repo.run(args, Some(deadline))?;
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Whether a read ran to a zero exit; a refusal or a stopped git says no.
fn repo_exit_zero(repo: &Repo, args: &[&str], deadline: Instant) -> bool {
    repo.run(args, Some(deadline)).is_ok_and(|out| out.ok())
}

/// Drops the surrounding whitespace and any trailing slash git added to a prefix.
fn trim_slashes(raw: &str) -> String {
    raw.trim().to_owned()
}

/// Maps a porcelain path, which is repository-relative, onto the folder the
/// repository was opened from (Go `relFromPrefix`).
fn rel_from_prefix(base: &str, prefix: &str, path: &str) -> String {
    let mut path = to_slash_text(path.trim());
    let prefix = to_slash_text(prefix.trim());
    if path.is_empty() {
        return String::new();
    }
    if !prefix.is_empty() {
        path = match path.strip_prefix(&prefix) {
            Some(rest) => rest.to_owned(),
            None => return String::new(),
        };
    }
    rel_path(base, &path)
}

/// A path spelled with the platform's separators, as slash-separated text.
/// A backslash is a separator only where the OS reads it as one (Go `ToSlash`).
fn to_slash_text(text: &str) -> String {
    if cfg!(windows) {
        text.replace('\\', "/")
    } else {
        text.to_owned()
    }
}

/// Cuts a diff to the cap on a character boundary, so the truncated answer the
/// caller sends is still valid text.
pub(crate) fn take_bytes(text: &str, limit: usize) -> String {
    let mut end = limit;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_owned()
}
