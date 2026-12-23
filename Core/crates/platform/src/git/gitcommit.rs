//! The write side (Go `internal/platform/gitcommit`): index moves, the
//! irreversible move, and the commit recorded from a frozen tree. Every call
//! goes through [`Repo`], so no program the repository names and no hook runs,
//! and signing is off because the signer is such a program. Nothing here
//! pushes or rewrites history.

use std::collections::HashMap;
use std::path::Path;
use std::sync::LazyLock;
use std::time::Instant;

use regex::Regex;
use serde::Serialize;

use reasonix_core::secrets::{redact, redact_credentials, sensitive_file_name};

use super::repo::{GitError, Repo};
use super::run::Spawned;
use super::status::{Change, ReadError, parse_numstat_z, status, take_bytes};
use super::{GIT_READ_TIMEOUT, first_line};

/// Bounds a message; a longer one is refused, never clipped (Go
/// `MaxMessageBytes`).
pub const MAX_MESSAGE_BYTES: usize = 16 * 1024;
/// Caps the diff text retained for a model; the scan itself is unbounded (Go
/// `MaxDiffBytes`).
pub const MAX_SNAPSHOT_DIFF_BYTES: usize = 1 << 20;
const RECENT_SUBJECTS: usize = 8;
const MAX_SCAN_LINE: usize = 64 << 10;
const SCAN_OVERLAP: usize = 4096;

/// Why a write did not happen. The variant is the identity a caller branches
/// on; the text beside it is for a person. `CommitFailed` carries git's bounded
/// line because many causes share that one identity.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WriteError {
    /// The workspace is not under version control.
    NoRepository,
    /// A path git does not list as changed. The name rides when there is one.
    UnknownPath(Option<String>),
    /// A change with nothing to go back to, which discard would delete.
    NotDiscardable,
    /// An index identical to HEAD.
    NothingStaged,
    /// The index no longer matches what was confirmed, or HEAD moved under it.
    StagedChanged,
    /// A staged set that looks like it holds secrets, not yet acknowledged.
    Sensitive { files: Vec<String>, content: bool },
    /// A commit message with nothing in it.
    EmptyMessage,
    /// A message holding a hidden control character: text that would render
    /// differently from what it says.
    MessageInvalid,
    /// A message past [`MAX_MESSAGE_BYTES`].
    MessageTooLong,
    /// A repository with no author identity git can use.
    IdentityMissing,
    /// git refused or failed the commit itself.
    CommitFailed(String),
    /// git refused or failed to answer; the typed cause rides along.
    Git(GitError),
}

impl std::fmt::Display for WriteError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            WriteError::NoRepository => {
                f.write_str("gitcommit: the workspace is not a git repository")
            }
            WriteError::UnknownPath(None) => {
                f.write_str("gitcommit: not a changed file in the workspace")
            }
            WriteError::UnknownPath(Some(path)) => {
                write!(
                    f,
                    "gitcommit: not a changed file in the workspace: {path:?}"
                )
            }
            WriteError::NotDiscardable => f.write_str(
                "gitcommit: only a change to a file the last commit holds can be discarded",
            ),
            WriteError::NothingStaged => f.write_str("gitcommit: nothing is staged"),
            WriteError::StagedChanged => {
                f.write_str("gitcommit: the staged changes differ from the ones confirmed")
            }
            WriteError::Sensitive { .. } => {
                f.write_str("gitcommit: the staged changes look like they contain secrets")
            }
            WriteError::EmptyMessage => f.write_str("gitcommit: the commit message is empty"),
            WriteError::MessageInvalid => {
                f.write_str("gitcommit: the commit message holds a hidden control character")
            }
            WriteError::MessageTooLong => f.write_str("gitcommit: the commit message is too long"),
            WriteError::IdentityMissing => {
                f.write_str("gitcommit: no git author identity is configured")
            }
            WriteError::CommitFailed(detail) => {
                write!(f, "gitcommit: git could not record the commit: {detail}")
            }
            WriteError::Git(err) => write!(f, "gitcommit: {err}"),
        }
    }
}

impl std::error::Error for WriteError {}

impl From<GitError> for WriteError {
    fn from(err: GitError) -> Self {
        WriteError::Git(err)
    }
}

/// One staged path (Go `gitcommit.File`). The counts stay `None` where git did
/// not count, as for a binary file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StagedFile {
    pub path: String,
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub insertions: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deletions: Option<i64>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub sensitive: bool,
}

/// The index as it stood when read, frozen as a tree object: the commit records
/// that tree and no other, so an index that moves on cannot change what was
/// reviewed (Go `gitcommit.Snapshot`). `fingerprint` names HEAD and the tree.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Snapshot {
    pub files: Vec<StagedFile>,
    pub diff: String,
    pub truncated: bool,
    pub content_secrets: bool,
    pub fingerprint: String,
    pub recent: Vec<String>,
    head: String,
    tree: String,
}

impl Snapshot {
    /// The staged paths flagged by name or by a private-key marker.
    pub fn sensitive_files(&self) -> Vec<String> {
        self.files
            .iter()
            .filter(|f| f.sensitive)
            .map(|f| f.path.clone())
            .collect()
    }

    /// Whether the set needs an acknowledgement before it is committed.
    pub fn warned(&self) -> bool {
        self.content_secrets || self.files.iter().any(|f| f.sensitive)
    }
}

/// The commit that was recorded (Go `gitcommit.Result`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CommitOutcome {
    pub hash: String,
    pub subject: String,
}

/// Records the named changes in the index, or every unstaged change when `all`
/// is set; deletions are staged too (Go `gitcommit.Stage`).
pub fn stage(
    repo: &Repo,
    paths: &[String],
    all: bool,
    deadline: Option<Instant>,
) -> Result<(), WriteError> {
    let deadline = bound(deadline);
    let top = repo.top();
    alter(
        &top,
        paths,
        all,
        deadline,
        &|change: &Change| {
            if all && !change.unstaged {
                Vec::new()
            } else {
                vec![change.path.clone()]
            }
        },
        &|_, _| vec!["add", "-A", "--pathspec-from-file=-", "--pathspec-file-nul"],
    )
}

/// Returns the named changes to the work tree, which keeps their content, or
/// every staged change when `all` is set; a rename gives back both of its
/// halves (Go `gitcommit.Unstage`).
pub fn unstage(
    repo: &Repo,
    paths: &[String],
    all: bool,
    deadline: Option<Instant>,
) -> Result<(), WriteError> {
    let deadline = bound(deadline);
    let top = repo.top();
    alter(
        &top,
        paths,
        all,
        deadline,
        &|change: &Change| {
            if !change.staged {
                return Vec::new();
            }
            if change.old_path.is_empty() {
                vec![change.path.clone()]
            } else {
                vec![change.path.clone(), change.old_path.clone()]
            }
        },
        &|repo: &Repo, deadline: Instant| {
            let head = repo
                .run(
                    &["rev-parse", "--verify", "--quiet", "HEAD"],
                    Some(deadline),
                )
                .is_ok_and(|out| out.ok());
            if head {
                vec![
                    "restore",
                    "--staged",
                    "--pathspec-from-file=-",
                    "--pathspec-file-nul",
                ]
            } else {
                // Before the first commit there is no HEAD to restore from: the
                // index is simply emptied of the path.
                vec![
                    "rm",
                    "--cached",
                    "-r",
                    "-q",
                    "--ignore-unmatch",
                    "--pathspec-from-file=-",
                    "--pathspec-file-nul",
                ]
            }
        },
    )
}

/// The single move both index ops make: choose from what git lists, name the
/// chosen paths as literal pathspecs on stdin, run the command (Go
/// `gitcommit.alter`). Only what git itself lists can be staged, so a traversal,
/// an option spelling, or a name that is not a change never reaches one.
fn alter(
    top: &Repo,
    paths: &[String],
    all: bool,
    deadline: Instant,
    specs: &dyn Fn(&Change) -> Vec<String>,
    command: &dyn Fn(&Repo, Instant) -> Vec<&'static str>,
) -> Result<(), WriteError> {
    let (changes, ok) = read_status(top, deadline)?;
    if !ok {
        return Err(WriteError::NoRepository);
    }
    let listed: HashMap<&str, &Change> = changes.iter().map(|c| (c.path.as_str(), c)).collect();
    let mut chosen: Vec<&Change> = Vec::new();
    if all {
        chosen.extend(
            changes
                .iter()
                .filter(|c| !is_directory(&top.work_tree, &c.path)),
        );
    } else {
        if paths.is_empty() {
            return Err(WriteError::UnknownPath(None));
        }
        for p in paths {
            match listed.get(p.as_str()) {
                Some(change) if !is_directory(&top.work_tree, &change.path) => {
                    chosen.push(change);
                }
                _ => return Err(WriteError::UnknownPath(Some(p.clone()))),
            }
        }
    }
    let mut payload: Vec<u8> = Vec::new();
    for change in &chosen {
        for p in specs(change) {
            payload.extend_from_slice(b":(literal)");
            payload.extend_from_slice(p.as_bytes());
            payload.push(0);
        }
    }
    if payload.is_empty() {
        return Ok(());
    }
    let args = command(top, deadline);
    let out = top.run_write(&args, &[], Some(&payload), Some(deadline))?;
    if out.ok() {
        return Ok(());
    }
    Err(WriteError::Git(answer(&out)))
}

/// Puts one file back as the last commit has it, in the index and in the work
/// tree; the change is gone and nothing here keeps a copy (Go
/// `gitcommit.Discard`).
pub fn discard(repo: &Repo, path: &str, deadline: Option<Instant>) -> Result<(), WriteError> {
    let deadline = bound(deadline);
    let top = repo.top();
    let (changes, ok) = read_status(&top, deadline)?;
    if !ok {
        return Err(WriteError::NoRepository);
    }
    let Some(change) = changes.iter().find(|c| c.path == path) else {
        return Err(WriteError::UnknownPath(Some(path.to_owned())));
    };
    if is_directory(&top.work_tree, &change.path) {
        return Err(WriteError::UnknownPath(Some(path.to_owned())));
    }
    if !change.old_path.is_empty() || !only_modify_or_delete(&change.status) {
        return Err(WriteError::NotDiscardable);
    }
    if !top
        .run(
            &["rev-parse", "--verify", "--quiet", "HEAD"],
            Some(deadline),
        )
        .is_ok_and(|out| out.ok())
    {
        return Err(WriteError::NotDiscardable);
    }
    let payload = format!(":(literal){path}\0");
    let out = top.run_write(
        &[
            "restore",
            "--source=HEAD",
            "--staged",
            "--worktree",
            "--pathspec-from-file=-",
            "--pathspec-file-nul",
        ],
        &[],
        Some(payload.as_bytes()),
        Some(deadline),
    )?;
    if out.ok() {
        return Ok(());
    }
    Err(WriteError::Git(answer(&out)))
}

/// A status made of the letters for a changed or removed file and nothing
/// else, in either column (Go `onlyModifyOrDelete`).
fn only_modify_or_delete(status: &str) -> bool {
    status.chars().all(|c| matches!(c, ' ' | 'M' | 'D' | 'T')) && !status.trim().is_empty()
}

/// True for a nested repository or a submodule, the only directories status
/// lists. git would run inside one, under its own configuration, so such a
/// path is never handed to a command (Go `isDirectory`).
fn is_directory(root: &str, rel: &str) -> bool {
    std::fs::symlink_metadata(Path::new(root).join(rel)).is_ok_and(|m| m.is_dir())
}

/// Reads the index against HEAD; a repository with no commits compares against
/// the empty tree, which is what git does for the first commit (Go
/// `gitcommit.Staged`).
pub fn staged(repo: &Repo, deadline: Option<Instant>) -> Result<Snapshot, WriteError> {
    let deadline = bound(deadline);
    if !repo.valid() {
        return Err(WriteError::NoRepository);
    }
    let top = repo.top();
    let head = stdout_of(
        &top,
        &["rev-parse", "-q", "--verify", "HEAD^{commit}"],
        deadline,
    );
    let tree = ask_trimmed(&top, &["write-tree"], &[], None, deadline)?;
    let base = if head.is_empty() {
        ask_trimmed(
            &top,
            &["hash-object", "-t", "tree", "--stdin"],
            &[],
            Some(b""),
            deadline,
        )?
    } else {
        head.clone()
    };
    let raw = ask(
        &top,
        &[
            "diff",
            "--raw",
            "--no-abbrev",
            "--no-renames",
            "-z",
            &base,
            &tree,
        ],
        &[],
        None,
        deadline,
    )?;
    let files = parse_raw(&raw);
    if files.is_empty() {
        return Err(WriteError::NothingStaged);
    }
    let mut snap = Snapshot {
        files,
        diff: String::new(),
        truncated: false,
        content_secrets: false,
        fingerprint: format!("{head}:{tree}"),
        recent: Vec::new(),
        head,
        tree,
    };
    if let Ok(out) = top.run(
        &["diff", "--numstat", "--no-renames", "-z", &base, &snap.tree],
        Some(deadline),
    ) && out.ok()
    {
        let counts = parse_numstat_z(&out.stdout);
        for file in snap.files.iter_mut() {
            if let Some(counts) = counts.get(&file.path) {
                file.insertions = counts.added;
                file.deletions = counts.removed;
            }
        }
    }
    let tree_id = snap.tree.clone();
    scan_diff(&top, &base, &tree_id, &mut snap, deadline)?;
    let (recent, secret) = recent_log(&top, deadline);
    snap.recent = recent;
    snap.content_secrets |= secret;
    Ok(snap)
}

fn read_status(top: &Repo, deadline: Instant) -> Result<(Vec<Change>, bool), WriteError> {
    // status() takes no caller path, so its other arm cannot answer here; the
    // fallback says the same thing a write would.
    match status(top, Some(deadline)) {
        Ok(pair) => Ok(pair),
        Err(ReadError::Git(err)) => Err(WriteError::Git(err)),
        Err(ReadError::PathOutsideTree) => Err(WriteError::NoRepository),
    }
}

fn bound(deadline: Option<Instant>) -> Instant {
    deadline.unwrap_or_else(|| Instant::now() + GIT_READ_TIMEOUT)
}

/// git answered and its answer was no, or the deadline stopped it; a stop is
/// not an exit code.
fn answer(out: &Spawned) -> GitError {
    if out.stopped {
        return GitError::Unavailable("stopped by the git read deadline".to_owned());
    }
    GitError::Exit {
        code: out.code,
        detail: first_line(&out.stderr),
    }
}

/// The trimmed stdout of a command that answered success, or the empty string.
fn stdout_of(repo: &Repo, args: &[&str], deadline: Instant) -> String {
    repo.run(args, Some(deadline))
        .ok()
        .filter(|out| out.ok())
        .map_or_else(String::new, |out| {
            String::from_utf8_lossy(&out.stdout).trim().to_owned()
        })
}

/// A command that must answer success; git's no, or a stop, is the operation's
/// `Git` identity, so nothing downstream guesses at which of the two it was.
fn ask(
    repo: &Repo,
    args: &[&str],
    config: &[&str],
    payload: Option<&[u8]>,
    deadline: Instant,
) -> Result<Vec<u8>, WriteError> {
    let out = repo.run_write(args, config, payload, Some(deadline))?;
    if !out.ok() {
        return Err(WriteError::Git(answer(&out)));
    }
    Ok(out.stdout)
}

fn ask_trimmed(
    repo: &Repo,
    args: &[&str],
    config: &[&str],
    payload: Option<&[u8]>,
    deadline: Instant,
) -> Result<String, WriteError> {
    let out = ask(repo, args, config, payload, deadline)?;
    Ok(String::from_utf8_lossy(&out).trim().to_owned())
}

/// One staged record per `git diff --raw -z` pair (Go `parseRaw`): the status
/// letter of the meta line, and a name flag from the path alone.
fn parse_raw(raw: &[u8]) -> Vec<StagedFile> {
    let fields: Vec<&[u8]> = raw.split(|b| *b == 0).collect();
    let mut out: Vec<StagedFile> = Vec::new();
    let mut i = 0;
    while i + 1 < fields.len() {
        let text = String::from_utf8_lossy(fields[i]).into_owned();
        let meta: Vec<&str> = text.split_whitespace().collect();
        if meta.len() >= 5
            && let Some(status) = meta[4].chars().next()
        {
            let path = String::from_utf8_lossy(fields[i + 1]).into_owned();
            let sensitive = sensitive_file_name(base_name(&path));
            out.push(StagedFile {
                path,
                status: status.to_string(),
                insertions: None,
                deletions: None,
                sensitive,
            });
        }
        i += 2;
    }
    out
}

/// The file name of a slash-separated repository path (Go `path.Base`).
fn base_name(path: &str) -> &str {
    match path.rsplit_once('/') {
        Some((_, name)) => name,
        None => path,
    }
}

fn private_key_marker() -> &'static Regex {
    static PEM: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"-----BEGIN [A-Z0-9 ]*PRIVATE KEY-----").expect("static pattern")
    });
    &PEM
}

/// Streams the frozen diff. Sections follow the file list one to one, so a
/// section is attributed by position: a file named as a secret holder, or whose
/// added lines carry a private-key marker, is flagged and its text dropped
/// before anything is retained (Go `scanDiff`). Past the cap it keeps judging
/// and retains nothing.
fn scan_diff(
    top: &Repo,
    base: &str,
    tree: &str,
    snap: &mut Snapshot,
    deadline: Instant,
) -> Result<(), WriteError> {
    let out = ask(
        top,
        &["diff", "--no-color", "--no-renames", base, tree],
        &[],
        None,
        deadline,
    )?;
    let mut kept = String::new();
    let mut section = String::new();
    let mut idx: i64 = -1;
    let mut in_hunk = false;
    let mut pem = false;
    let lines: Vec<&[u8]> = out.split(|b| *b == b'\n').collect();
    for (n, raw) in lines.iter().enumerate() {
        // A trailing empty piece is the terminator, not a line (Go's last
        // ReadLine yields nothing with io.EOF).
        if raw.is_empty() && n + 1 == lines.len() {
            continue;
        }
        let (line, overlong) = clip_line(raw);
        if line.starts_with("diff --git ") {
            flush_section(snap, &mut kept, &section, idx, pem);
            section.clear();
            idx += 1;
            in_hunk = false;
            pem = false;
        } else if line.starts_with("@@") {
            in_hunk = true;
        }
        if in_hunk && line.starts_with('+') {
            if private_key_marker().is_match(&line) {
                pem = true;
            }
            if overlong || redact(&line) != line {
                snap.content_secrets = true;
            }
        }
        let inside = idx >= 0
            && (idx as usize) < snap.files.len()
            && !snap.files[idx as usize].sensitive
            && !pem;
        if inside && section.len() <= MAX_SNAPSHOT_DIFF_BYTES {
            section.push_str(&line);
            section.push('\n');
        }
    }
    flush_section(snap, &mut kept, &section, idx, pem);
    if idx < 0 || (idx as usize) + 1 != snap.files.len() {
        snap.content_secrets = true;
        kept.clear();
        snap.truncated = true;
    }
    snap.diff = kept;
    Ok(())
}

/// Retains one finished section unless its file was flagged, clipping the
/// whole section rather than a line when the cap is reached (Go `scanDiff`).
fn flush_section(snap: &mut Snapshot, kept: &mut String, section: &str, idx: i64, pem: bool) {
    if idx < 0 || (idx as usize) >= snap.files.len() {
        return;
    }
    let i = idx as usize;
    if pem {
        snap.files[i].sensitive = true;
    }
    if snap.files[i].sensitive {
        return;
    }
    let room = MAX_SNAPSHOT_DIFF_BYTES.saturating_sub(kept.len());
    if section.len() > room {
        kept.push_str(&take_bytes(section, room));
        snap.truncated = true;
    } else {
        kept.push_str(section);
    }
}

/// One diff line without its newline, clipped to [`MAX_SCAN_LINE`], and whether
/// a credential-shaped value sits anywhere past the clip: the tail is judged
/// chunk by chunk, with an overlap so a value on a boundary is whole (Go
/// `readLine`).
fn clip_line(raw: &[u8]) -> (String, bool) {
    if raw.len() <= MAX_SCAN_LINE {
        return (String::from_utf8_lossy(raw).into_owned(), false);
    }
    let head = String::from_utf8_lossy(&raw[..MAX_SCAN_LINE]).into_owned();
    let mut tail = take_tail(&head, SCAN_OVERLAP);
    for chunk in raw[MAX_SCAN_LINE..].chunks(MAX_SCAN_LINE) {
        let probe = format!("{tail}{}", String::from_utf8_lossy(chunk));
        if redact(&probe) != probe {
            return (head, true);
        }
        tail = take_tail(&probe, SCAN_OVERLAP);
    }
    (head, false)
}

/// The last `n` bytes of `text`, moved onto a character boundary.
fn take_tail(text: &str, n: usize) -> String {
    if text.len() <= n {
        return text.to_owned();
    }
    let mut start = text.len() - n;
    while start < text.len() && !text.is_char_boundary(start) {
        start += 1;
    }
    text[start..].to_owned()
}

/// Subjects of the latest commits, newest first, each redacted; the flag says
/// a credential shape was found in them (Go `recentLog`).
fn recent_log(top: &Repo, deadline: Instant) -> (Vec<String>, bool) {
    let Ok(out) = top.run(
        &[
            "log",
            "-n",
            &RECENT_SUBJECTS.to_string(),
            "--format=%s",
            "--no-show-signature",
        ],
        Some(deadline),
    ) else {
        return (Vec::new(), false);
    };
    if !out.ok() {
        return (Vec::new(), false);
    }
    let mut subjects: Vec<String> = Vec::new();
    let mut credential = false;
    for line in String::from_utf8_lossy(&out.stdout).lines() {
        let mut subject = line.trim();
        if subject.is_empty() {
            continue;
        }
        let masked = redact(subject);
        if masked != subject {
            credential = true;
            subject = &masked;
        }
        subjects.push(subject.to_owned());
    }
    (subjects, credential)
}

/// Records exactly the frozen tree as one local commit (Go `gitcommit.Commit`).
/// The fingerprint must be the one [`staged`] reported; a set that looks like
/// it holds secrets is refused unless acknowledged. The commit is written from
/// the tree object and HEAD moves only if it stands where the read saw it, so
/// an index that changes after the check cannot enter it. Hooks and signing
/// never run.
pub fn commit(
    repo: &Repo,
    message: &str,
    fingerprint: &str,
    acknowledged: bool,
    deadline: Option<Instant>,
) -> Result<CommitOutcome, WriteError> {
    commit_checked(repo, message, fingerprint, acknowledged, deadline, None)
}

/// [`commit`] with the seam Go keeps as a package variable (Go `afterCheck`):
/// it runs between the confirmation checks and the write, where a moved HEAD
/// must be caught by the reference update rather than trusted. A parameter,
/// not a static: the write side of a library runs under tests in parallel.
pub(crate) fn commit_checked(
    repo: &Repo,
    message: &str,
    fingerprint: &str,
    acknowledged: bool,
    deadline: Option<Instant>,
    after_check: Option<&dyn Fn()>,
) -> Result<CommitOutcome, WriteError> {
    let deadline = bound(deadline);
    let message = message.replace("\r\n", "\n").trim().to_owned();
    if message.is_empty() {
        return Err(WriteError::EmptyMessage);
    }
    if message.len() > MAX_MESSAGE_BYTES {
        return Err(WriteError::MessageTooLong);
    }
    if has_hidden_controls(&message) {
        return Err(WriteError::MessageInvalid);
    }
    let snap = staged(repo, Some(deadline))?;
    if fingerprint.is_empty() || fingerprint != snap.fingerprint {
        return Err(WriteError::StagedChanged);
    }
    if snap.warned() && !acknowledged {
        return Err(WriteError::Sensitive {
            files: snap.sensitive_files(),
            content: snap.content_secrets,
        });
    }
    let top = repo.top();
    let ident = top.run(&["var", "GIT_AUTHOR_IDENT"], Some(deadline))?;
    if !ident.ok() {
        // Go answers IdentityMissing even when git never ran; only the host
        // knows a stopped or unstarted process says nothing about identity.
        if !ident.stopped {
            return Err(WriteError::IdentityMissing);
        }
        return Err(WriteError::Git(answer(&ident)));
    }
    if top
        .run(
            &["rev-parse", "-q", "--verify", "MERGE_HEAD"],
            Some(deadline),
        )
        .is_ok_and(|out| out.ok())
    {
        return Err(WriteError::CommitFailed(
            "a merge is in progress".to_owned(),
        ));
    }
    if let Some(check) = after_check {
        check();
    }
    let mut args: Vec<&str> = vec!["commit-tree", snap.tree.as_str(), "--no-gpg-sign"];
    let mut old = "0".repeat(snap.tree.len());
    if !snap.head.is_empty() {
        args.extend(["-p", snap.head.as_str()]);
        old = snap.head.clone();
    }
    args.extend(["-F", "-"]);
    let payload = format!("{message}\n");
    let out = top.run_write(
        &args,
        &["commit.gpgsign=false"],
        Some(payload.as_bytes()),
        Some(deadline),
    )?;
    if !out.ok() {
        if out.stopped {
            return Err(WriteError::Git(answer(&out)));
        }
        return Err(WriteError::CommitFailed(redact_credentials(&first_line(
            &out.stderr,
        ))));
    }
    let hash = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    let subject = message.lines().next().unwrap_or_default().trim().to_owned();
    let upd = top.run(
        &[
            "update-ref",
            "-m",
            &format!("commit: {subject}"),
            "HEAD",
            &hash,
            &old,
        ],
        Some(deadline),
    )?;
    if !upd.ok() {
        // Go wraps "HEAD moved while committing" into ErrStagedChanged; a lost
        // compare-and-set is the same fact a caller acts on, and the moved line
        // carries no second decision.
        if upd.stopped {
            return Err(WriteError::Git(answer(&upd)));
        }
        return Err(WriteError::StagedChanged);
    }
    Ok(CommitOutcome { hash, subject })
}

/// The hidden-control predicate (Go `textutil.HasHiddenControls`), ported
/// because the kernel has no shared helper for it: text that renders
/// differently from what it says must not become history.
fn has_hidden_controls(text: &str) -> bool {
    text.chars().any(|r| {
        r != '\n'
            && r != '\t'
            && (r < ' '
                || r == '\u{7f}'
                || ('\u{80}'..='\u{9f}').contains(&r)
                || matches!(
                    r,
                    '\u{61c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'
                ))
    })
}
