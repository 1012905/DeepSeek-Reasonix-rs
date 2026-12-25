//! The resolved repository identity (Go `gitcmd/repo.go`): a folder opened once,
//! named by its git dir, common dir and work tree on every later command, so
//! files the workspace gains afterwards cannot change which repository — or whose
//! configuration — git reads.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::git::RepositoryDrivers;
use crate::git::args::screen;
use crate::git::drivers::driver_overrides;
use crate::git::env::first_line;
use crate::git::run::{SpawnError, Spawned, run_git, run_git_stdin};

/// Bounds one git read. Go bounds these by the request context; nothing here
/// carries a cancellation across the blocking worker, so a read that never ends
/// is bounded by a stated deadline instead — and a stopped git is
/// [`GitError::Unavailable`], never a refusal.
pub const GIT_READ_TIMEOUT: Duration = Duration::from_secs(10);

/// Why a folder that carries a version-control marker has no repository
/// identity (Go `Absence`): git answered and refused, or git did not answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Absence {
    Refused,
    Unavailable,
}

impl Absence {
    /// The wire spelling (Go `AbsenceRefused` / `AbsenceUnavailable`).
    pub fn as_str(self) -> &'static str {
        match self {
            Absence::Refused => "refused",
            Absence::Unavailable => "unavailable",
        }
    }
}

/// What the host knows about why a git invocation did not deliver an answer.
/// The variant is the identity a caller branches on; the text beside it is a
/// detail for a person, never something classification reads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GitError {
    /// An argument names an option that makes git run a program the caller did
    /// not name. Nothing ran.
    OptionRefused(String),
    /// The repository's driver configuration could not be listed or
    /// neutralized, so the invocation was not started.
    RepositoryDrivers(String),
    /// This folder is not inside a git work tree, or the identity was never
    /// resolved.
    NotRepository,
    /// git refused to open the folder. `detail` is git's own bounded line.
    Refused { dir: String, detail: String },
    /// git exited non-zero: `code` is its status, `detail` its first line.
    Exit { code: Option<i32>, detail: String },
    /// Nothing answered: the deadline stopped git, or git never started.
    Unavailable(String),
}

impl std::fmt::Display for GitError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            GitError::OptionRefused(opt) => {
                write!(f, "option runs a program and is refused: {opt}")
            }
            GitError::RepositoryDrivers(detail) => {
                write!(
                    f,
                    "repository-defined git drivers cannot be neutralized: {detail}"
                )
            }
            GitError::NotRepository => f.write_str("not inside a git work tree"),
            GitError::Refused { dir, detail } => {
                write!(f, "not inside a git work tree: {dir}: {detail}")
            }
            GitError::Exit { code, detail } => {
                write!(f, "git exited {code:?}{}", tail(detail))
            }
            GitError::Unavailable(detail) => write!(f, "git did not answer: {detail}"),
        }
    }
}

impl std::error::Error for GitError {}

fn tail(detail: &str) -> String {
    if detail.is_empty() {
        String::new()
    } else {
        format!(": {detail}")
    }
}

impl From<RepositoryDrivers> for GitError {
    fn from(err: RepositoryDrivers) -> Self {
        GitError::RepositoryDrivers(err.0)
    }
}

impl From<SpawnError> for GitError {
    fn from(err: SpawnError) -> Self {
        GitError::Unavailable(err.0)
    }
}

/// A repository identity resolved once, when a workspace was opened (Go
/// `gitcmd.Repo`). An all-empty `Repo` is the "no repository" value every read
/// answers `ok:false` for.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Repo {
    /// Where commands run; relative pathspecs start here.
    pub dir: String,
    pub git_dir: String,
    pub common_dir: String,
    pub work_tree: String,
    /// Why a marked folder has no identity; empty for a repository, and for a
    /// folder with no marker at all.
    pub absent: Option<Absence>,
    /// What git said, for a person to read. It never decides anything.
    pub absent_detail: String,
    /// The marker the folder carried when the open failed, so one later retry
    /// can confirm it is still the same one.
    pub marker_path: String,
    pub marker_dir: bool,
}

impl Repo {
    /// Resolves the repository whose work tree contains `dir`. A directory
    /// outside any work tree, bare repositories included, is
    /// [`GitError::NotRepository`] or [`GitError::Refused`].
    pub fn open(dir: &Path, deadline: Option<Instant>) -> Result<Repo, GitError> {
        let abs = absolute(dir).ok_or(GitError::NotRepository)?;
        let abs_text = abs.to_string_lossy().into_owned();
        let abs_str = abs_text.as_str();
        let out = run_raw(
            abs_str,
            &[
                "rev-parse",
                "--absolute-git-dir",
                "--git-common-dir",
                "--show-toplevel",
            ],
            deadline,
        )?;
        if !out.ok() {
            return Err(open_failure(&out, abs_str));
        }
        let lines: Vec<&str> = std::str::from_utf8(&out.stdout)
            .unwrap_or_default()
            .trim_end_matches(['\r', '\n'])
            .split('\n')
            .collect();
        if lines.len() != 3 {
            return Err(GitError::NotRepository);
        }
        // Git before 2.31 has no --path-format, so the spelling is normalised
        // here rather than asked for.
        let resolved: Vec<String> = lines
            .iter()
            .map(|line| resolve_against(&abs, line.trim_end_matches('\r')))
            .collect();
        let repo = Repo {
            dir: abs_str.to_owned(),
            git_dir: resolved[0].clone(),
            common_dir: resolved[1].clone(),
            work_tree: resolved[2].clone(),
            ..Repo::default()
        };
        if let Err(reason) = repo.self_consistent() {
            return Err(GitError::Refused {
                dir: repo.dir.clone(),
                detail: reason,
            });
        }
        Ok(repo)
    }

    /// Whether this names a resolved repository.
    pub fn valid(&self) -> bool {
        !self.git_dir.is_empty() && !self.common_dir.is_empty() && !self.work_tree.is_empty()
    }

    /// The same repository with commands running from the work tree's root.
    pub fn top(&self) -> Repo {
        let mut repo = self.clone();
        repo.dir = repo.work_tree.clone();
        repo
    }

    /// Checks a recorded identity against the files as they stand: the same test
    /// [`Repo::open`] applies, so a stored identity names only its own checkout.
    pub fn verify(&self) -> Result<(), GitError> {
        if !self.valid() {
            return Err(GitError::NotRepository);
        }
        self.self_consistent().map_err(|reason| GitError::Refused {
            dir: self.dir.clone(),
            detail: reason,
        })
    }

    /// Runs one hardened git command against this identity: the operand screen,
    /// the baseline pins, the repository's own driver overrides, the pinned
    /// repository environment. A refusal means nothing ran.
    ///
    /// The exit code rides the returned [`Spawned`] rather than the `Err` arm,
    /// because "git said no" is an answer and only the producer knows whether a
    /// deadline expired rather than a socket closed.
    pub fn run(&self, args: &[&str], deadline: Option<Instant>) -> Result<Spawned, GitError> {
        let argv: Vec<String> = args.iter().map(|a| (*a).to_owned()).collect();
        self.run_owned(&argv, deadline)
    }

    /// [`Repo::run`] over an owned argument list.
    pub fn run_owned(
        &self,
        args: &[String],
        deadline: Option<Instant>,
    ) -> Result<Spawned, GitError> {
        self.run_hardened(args, &[], &[], None, deadline)
    }

    /// [`Repo::run_owned`] with caller `-c` config layered before the driver
    /// overrides (git's last value wins, so the neutralizations still outrank a
    /// request) and a payload for git to read on stdin (Go `CommandWithConfig`
    /// plus `cmd.Stdin`). This is the one path a write command takes.
    pub(crate) fn run_write(
        &self,
        args: &[&str],
        extra_config: &[&str],
        stdin: Option<&[u8]>,
        deadline: Option<Instant>,
    ) -> Result<Spawned, GitError> {
        let owned: Vec<String> = args.iter().map(|a| (*a).to_owned()).collect();
        let config: Vec<String> = extra_config.iter().map(|c| (*c).to_owned()).collect();
        self.run_hardened(&owned, &config, &[], stdin, deadline)
    }

    /// [`Self::run_write`] with child-environment entries after the repository
    /// pins: the push transport names its credential helper there, and nowhere else
    /// may a caller add to the pinned environment (Go `cmd.Env`).
    pub(crate) fn run_write_env(
        &self,
        args: &[&str],
        extra_config: &[&str],
        extra_env: &[String],
        stdin: Option<&[u8]>,
        deadline: Option<Instant>,
    ) -> Result<Spawned, GitError> {
        let owned: Vec<String> = args.iter().map(|a| (*a).to_owned()).collect();
        let config: Vec<String> = extra_config.iter().map(|c| (*c).to_owned()).collect();
        self.run_hardened(&owned, &config, extra_env, stdin, deadline)
    }

    fn run_hardened(
        &self,
        args: &[String],
        extra_config: &[String],
        extra_env: &[String],
        stdin: Option<&[u8]>,
        deadline: Option<Instant>,
    ) -> Result<Spawned, GitError> {
        if !self.valid() {
            // Unresolved: the read is not a failure, it is the absence of a
            // repository, and nothing is started.
            screen(args).map_err(|err| GitError::OptionRefused(err.0))?;
            return Err(GitError::NotRepository);
        }
        let screened = screen(args).map_err(|err| GitError::OptionRefused(err.0))?;
        let mut config: Vec<String> = extra_config.to_vec();
        config.extend(driver_overrides(
            &self.dir,
            &self.env(),
            &screened,
            deadline,
        )?);
        let argv = crate::git::args::args(&self.dir, &config, &screened);
        let mut env = self.env();
        env.extend_from_slice(extra_env);
        Ok(run_git_stdin(&self.dir, &argv, &env, stdin, deadline)?)
    }

    /// The environment that pins the repository: `GIT_COMMON_DIR` outranks a
    /// commondir file, and an explicit `GIT_DIR` is never swapped for a nested or
    /// implicit-bare one.
    fn env(&self) -> Vec<String> {
        vec![
            format!("GIT_DIR={}", self.git_dir),
            format!("GIT_COMMON_DIR={}", self.common_dir),
            format!("GIT_WORK_TREE={}", self.work_tree),
        ]
    }

    /// Accepts only a git dir that belongs to the work tree holding `dir`: the
    /// work tree's own `.git`, or a linked worktree's admin dir under the common
    /// dir whose gitdir file names that work tree's `.git`.
    fn self_consistent(&self) -> Result<(), String> {
        if !within(&self.work_tree, &self.dir) {
            return Err("work tree does not contain the directory".to_owned());
        }
        let dot_git = Path::new(&self.work_tree).join(".git");
        let dot_git = dot_git.to_string_lossy().into_owned();
        if same_file(&self.git_dir, &dot_git) {
            if !same_file(&self.common_dir, &self.git_dir) {
                return Err("git dir shares another repository's common dir".to_owned());
            }
            return Ok(());
        }
        let worktrees = Path::new(&self.common_dir).join("worktrees");
        if !same_file(parent(&self.git_dir).as_str(), &worktrees.to_string_lossy()) {
            return Err("git dir belongs to another checkout".to_owned());
        }
        let gitdir_file = Path::new(&self.git_dir).join("gitdir");
        let Ok(raw) = std::fs::read(&gitdir_file) else {
            return Err(format!("read {}", gitdir_file.to_string_lossy()));
        };
        let back = String::from_utf8_lossy(&raw).trim().to_owned();
        if back.is_empty() {
            return Err("linked worktree admin dir names another checkout".to_owned());
        }
        let mut p = PathBuf::from(&back);
        if !p.is_absolute() {
            p = Path::new(&self.git_dir).join(p);
        }
        if !same_file(&p.to_string_lossy(), &dot_git) {
            return Err("linked worktree admin dir names another checkout".to_owned());
        }
        Ok(())
    }
}

/// Why a folder that carries a version-control marker has no repository
/// identity, in the two words the frontend sends (Go `AbsenceOf`): git answered
/// and refused, or git did not answer. A refusal that is merely "not a
/// repository" carries no detail.
pub fn absence_of(err: &GitError) -> (Option<Absence>, String) {
    match err {
        GitError::Refused { detail, .. } => (Some(Absence::Refused), detail.clone()),
        GitError::NotRepository => (Some(Absence::Refused), String::new()),
        GitError::Unavailable(detail) => (Some(Absence::Unavailable), detail.clone()),
        // Go's default arm: an answer that is neither of the two above says
        // nothing about the folder, so the folder is not proven absent.
        GitError::OptionRefused(_) | GitError::RepositoryDrivers(_) | GitError::Exit { .. } => {
            (Some(Absence::Unavailable), String::new())
        }
    }
}

/// Whether git answered, and what its answer was about. A git stopped by the
/// deadline says nothing about the folder, so the answer is the deadline's.
pub(crate) fn open_failure(out: &Spawned, dir: &str) -> GitError {
    if out.stopped {
        return GitError::Unavailable("stopped by the git read deadline".to_owned());
    }
    GitError::Refused {
        dir: dir.to_owned(),
        detail: first_line(&out.stderr),
    }
}

/// Runs one command against no resolved identity — the shape `Open` needs before
/// it has an identity to pin.
fn run_raw(dir: &str, args: &[&str], deadline: Option<Instant>) -> Result<Spawned, GitError> {
    let argv: Vec<String> = args.iter().map(|a| (*a).to_owned()).collect();
    let argv = crate::git::args::args(dir, &[], &argv);
    Ok(run_git(dir, &argv, &[], deadline)?)
}

/// Go `filepath.Abs`: join onto the working directory, then clean lexically.
pub fn absolute(dir: &Path) -> Option<PathBuf> {
    if dir.as_os_str().is_empty() {
        return None;
    }
    let joined = std::path::absolute(dir).ok()?;
    Some(crate::path_clean::clean_lexical(&joined))
}

/// Normalises one path git printed: relative to the folder asked about, links
/// resolved, cleaned (Go `Open`'s `resolve`).
fn resolve_against(base: &Path, raw: &str) -> String {
    let mut path = PathBuf::from(raw);
    if !path.is_absolute() {
        path = base.join(path);
    }
    let path = clean(&path);
    let real = std::fs::canonicalize(&path).map(|r| clean(&strip_verbatim(&r)));
    match real {
        Ok(real) => real.to_string_lossy().into_owned(),
        Err(_) => path.to_string_lossy().into_owned(),
    }
}

fn clean(path: &Path) -> PathBuf {
    crate::path_clean::clean_lexical(path)
}

/// Windows' `\\?\` device prefix is an artifact of the Win32 call, not part of
/// the path git prints or a person reads.
pub(crate) fn strip_verbatim(path: &Path) -> PathBuf {
    let text = path.to_string_lossy();
    if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        return PathBuf::from(format!(r"\\{rest}"));
    }
    if let Some(rest) = text.strip_prefix(r"\\?\") {
        return PathBuf::from(rest);
    }
    path.to_path_buf()
}

/// Whether `dir` is `root` or lies under it, links resolved (Go `within`).
fn within(root: &str, dir: &str) -> bool {
    if root.is_empty() || dir.is_empty() {
        return false;
    }
    let Some(real_root) = real_path(root) else {
        return false;
    };
    let Some(real_dir) = real_path(dir) else {
        return false;
    };
    let Ok(rel) = real_dir.strip_prefix(&real_root) else {
        return false;
    };
    let text = rel.to_string_lossy();
    text.is_empty() || (text != ".." && !text.starts_with("../") && !text.starts_with("..\\"))
}

pub fn real_path(path: &str) -> Option<PathBuf> {
    let cleaned = clean(Path::new(path));
    std::fs::canonicalize(&cleaned)
        .map(|real| clean(&strip_verbatim(&real)))
        .ok()
}

/// One directory's parent as text, keeping the empty spelling stable.
fn parent(path: &str) -> String {
    Path::new(path)
        .parent()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// Whether two spellings name one directory (Go `sameFile`): both must exist,
/// and an identity the OS reports for them must match.
#[cfg(unix)]
fn same_file(a: &str, b: &str) -> bool {
    use std::os::unix::fs::MetadataExt;
    let (Ok(left), Ok(right)) = (std::fs::metadata(a), std::fs::metadata(b)) else {
        return false;
    };
    (left.dev(), left.ino()) == (right.dev(), right.ino())
}

/// Windows' `std` reports no file identity, so the resolved spelling — which the
/// filesystem normalises for case, links and 8.3 aliases — stands in for it.
#[cfg(not(unix))]
fn same_file(a: &str, b: &str) -> bool {
    let (Some(left), Some(right)) = (real_path(a), real_path(b)) else {
        return false;
    };
    left.to_string_lossy()
        .eq_ignore_ascii_case(&right.to_string_lossy())
}
