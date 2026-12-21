//! The machine's bounded git invocations (Go `runGit` and its helpers): every
//! call gets the caller's outer deadline capped by the per-command timeout, and
//! a stopped child is an error, never a truncated answer.

use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};

use super::error::WorktreeError;
use crate::git::Repo;

/// One probe command (Go `gitProbeTimeout`).
pub(crate) const GIT_PROBE_TIMEOUT: Duration = Duration::from_secs(15);

/// One checkout-sized command (Go `gitWorktreeAddTimeout`): `worktree add`
/// starts the destination's directory entry before it writes the entry's
/// files, and the `reset` that follows is where the checkout itself happens.
pub(crate) const GIT_WORKTREE_ADD_TIMEOUT: Duration = Duration::from_secs(300);

/// What one invocation produced, both streams kept as trimmed text so a caller
/// can quote git's own words back. A non-zero exit is an answer, not an error;
/// the caller formats it.
pub(crate) struct Run {
    pub stdout: String,
    pub stderr: String,
    pub code: Option<i32>,
    pub stopped: bool,
}

impl Run {
    pub(crate) fn ok(&self) -> bool {
        !self.stopped && self.code == Some(0)
    }
}

/// The failure text Go's `exec.ExitError` or a cancelled context would have
/// carried into the wrapping sentence.
pub(crate) fn exit_detail(out: &Run) -> String {
    if out.stopped {
        "the operation's deadline stopped git".to_owned()
    } else {
        match out.code {
            Some(code) => format!("git exited with status {code}"),
            None => "git exited without a status".to_owned(),
        }
    }
}

/// The per-command timeout (Go `gitTimeout`), read off the subcommand.
pub(crate) fn git_timeout(args: &[String]) -> Duration {
    if args.len() >= 2 && args[0] == "worktree" && args[1] == "add" {
        return GIT_WORKTREE_ADD_TIMEOUT;
    }
    if !args.is_empty() && args[0] == "reset" {
        return GIT_WORKTREE_ADD_TIMEOUT;
    }
    GIT_PROBE_TIMEOUT
}

/// Runs one hardened git command against the repository identity, bounded by
/// the per-command timeout capped by `outer`. `Err` is substrate-level only:
/// the command could not be answered at all. A non-zero exit rides `Run`.
pub(crate) fn run(
    repo: &Repo,
    args: &[&str],
    outer: Option<Instant>,
) -> Result<Run, WorktreeError> {
    let owned: Vec<String> = args.iter().map(|a| (*a).to_owned()).collect();
    let timeout = Instant::now() + git_timeout(&owned);
    let deadline = Some(match outer {
        Some(outer) => outer.min(timeout),
        None => timeout,
    });
    let argv: Vec<&str> = owned.iter().map(String::as_str).collect();
    match repo.run(&argv, deadline) {
        Ok(out) => Ok(Run {
            stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&out.stderr).trim().to_owned(),
            code: out.code,
            stopped: out.stopped,
        }),
        Err(err) => Err(WorktreeError::GitCommand {
            context: "the git command did not answer",
            detail: err.to_string(),
            stderr: String::new(),
        }),
    }
}

/// The failure a call site formats itself: same run, with the call site's own
/// wrapping context (Go's `fmt.Errorf("...: %w%s", err, stderrSuffix(stderr))`).
pub(crate) fn command_error(context: &'static str, out: &Run) -> WorktreeError {
    WorktreeError::GitCommand {
        context,
        detail: exit_detail(out),
        stderr: stderr_suffix(&out.stderr),
    }
}

/// Five random bytes, hex (Go `randomID`): the id inside a branch and a
/// worktree directory name.
pub(crate) fn random_id() -> Result<String, WorktreeError> {
    let mut bytes = [0u8; 5];
    getrandom::fill(&mut bytes).map_err(|err| WorktreeError::RandomId(err.to_string()))?;
    Ok(hex(&bytes))
}

/// The first eight bytes of a sha256, hex (Go's repository key width, so the
/// same repository digests the same under both spellings).
pub(crate) fn digest8(value: &str) -> String {
    let sum = Sha256::digest(value.as_bytes());
    hex(&sum[..8])
}

/// The repository key over a path (Go `workspaceid.digest`): slash-spelled
/// first, so the casing and separators a checkout was opened under do not
/// change the key.
pub(crate) fn digest_slashed(value: &str) -> String {
    let sum = Sha256::digest(value.replace('\\', "/").as_bytes());
    hex(&sum[..8])
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// One Windows-safe directory name (Go `safePathComponent`): control and
/// reserved punctuation become dashes, edge dots and spaces are trimmed, and a
/// reserved device name is prefixed.
pub(crate) fn safe_path_component(name: &str) -> String {
    let name = name.trim();
    let mapped: String = name
        .chars()
        .map(|r| {
            if r < ' ' || "/\\:<>\"|?*".contains(r) {
                '-'
            } else {
                r
            }
        })
        .collect();
    let name = mapped.trim_matches(['.', ' ']).to_owned();
    let reserved = name.split('.').next().unwrap_or("").to_uppercase();
    let ninth = reserved.as_bytes().get(3).copied().unwrap_or(0);
    if reserved == "CON"
        || reserved == "PRN"
        || reserved == "AUX"
        || reserved == "NUL"
        || (reserved.len() == 4
            && (reserved.starts_with("COM") || reserved.starts_with("LPT"))
            && (b'1'..=b'9').contains(&ninth))
    {
        return format!("_{name}");
    }
    name
}

/// The bounded stderr a failure sentence carries (Go `stderrSuffix`), cut on a
/// character boundary because git may print localized multi-byte messages.
pub(crate) fn stderr_suffix(stderr: &str) -> String {
    let stderr = stderr.trim();
    if stderr.is_empty() {
        return String::new();
    }
    const MAX: usize = 500;
    let text = if stderr.len() > MAX {
        let mut cut = MAX;
        while cut > 0 && !stderr.is_char_boundary(cut) {
            cut -= 1;
        }
        format!("{}…", &stderr[..cut])
    } else {
        stderr.to_owned()
    };
    format!(": {text}")
}
