//! What a push would do and where (Go `internal/platform/gitpush`): the plan a
//! person confirms, the destination read by structure rather than by spelling,
//! and the one move that sends it. Nothing here forces, and a push names exactly
//! one ref of exactly one remote.
//!
//! The push runs from a throwaway repository whose objects are the real one's, so
//! the repository's own configuration — its hooks, its transports, its credential
//! helpers — never rides along with what is sent.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use super::repo::{GitError, Repo};
use super::run::Spawned;
use super::{GIT_READ_TIMEOUT, args, first_line, run_git};

/// Bounds one push: a remote that accepts the connection and never answers must
/// not hold the panel (Go `pushTimeout`).
pub const PUSH_TIMEOUT: Duration = Duration::from_secs(120);
/// Bounds what git said, which is a detail for a person and never a decision.
const MAX_DETAIL: usize = 400;

/// The transports a push may use, in both the spellings git and the check need
/// (Go `allowedProtocols`, `allowedSchemes`).
const ALLOWED_PROTOCOLS: &str = "https:ssh:git";
const ALLOWED_SCHEMES: &[&str] = &["https", "ssh", "git"];

/// Where a remote URL leads, read by structure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Destination {
    /// `https`, `ssh` or `git`.
    pub scheme: String,
    pub host: String,
    /// The URL without a password or token a person may have put in it.
    pub display: String,
}

/// What pushing the current branch would send, read from the repository's
/// recorded state alone: it reaches no remote and writes nothing the repository
/// keeps.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
/// Absent words are the zero value, not a decode failure: Go's `json.Decode` into
/// this struct is lenient, and a caller may confirm a plan it holds only in part.
#[serde(rename_all = "camelCase", default)]
pub struct Plan {
    pub remote: String,
    pub branch: String,
    /// The branch the push updates on the remote.
    pub upstream_branch: String,
    pub scheme: String,
    pub host: String,
    /// The remote as it will be reached, after the person's own url rewrites and
    /// without any password in it.
    pub url: String,
    /// The commit the branch is at; it is exactly what is sent.
    pub head: String,
    /// Commits the remote's branches do not have.
    pub ahead: i64,
    /// Commits the last known remote state has and this branch does not; only as
    /// fresh as the last fetch.
    pub behind: i64,
}

impl Plan {
    /// Whether two plans send the same commit to the same place. The counts are
    /// left out: they move with every fetch and decide nothing about the push.
    pub fn same_as(&self, other: &Plan) -> bool {
        self.remote == other.remote
            && self.branch == other.branch
            && self.upstream_branch == other.upstream_branch
            && self.url == other.url
            && self.head == other.head
    }
}

/// The push that was made. `new` is true when the branch did not exist on the
/// remote before.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PushOutcome {
    pub plan: Plan,
    pub new: bool,
}

/// Why nothing was sent. The variant is the identity a caller branches on; the
/// text beside [`PushError::Failed`] is git's own line, for a person and never
/// something a classifier reads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PushError {
    /// This folder is no repository, so no branch of it can be sent.
    NotRepository,
    /// HEAD names no branch: there is nothing to name in a plan.
    DetachedHead,
    /// The branch has no remote branch recorded for it.
    NoUpstream,
    /// The upstream already has every commit.
    NothingToPush,
    /// The remote's transport is not one a push may use.
    ProtocolNotAllowed,
    /// The repository no longer matches what was confirmed.
    PlanChanged,
    /// The remote refused the update because it is not a fast-forward.
    Rejected,
    /// The transport asked for a credential none of the helpers supplied.
    AuthRequired,
    /// The push failed for a reason only git's own words describe.
    Failed(String),
    /// git refused or failed to answer; the typed cause rides along.
    Git(GitError),
}

impl std::fmt::Display for PushError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PushError::NotRepository => f.write_str("gitpush: this folder is no repository"),
            PushError::DetachedHead => f.write_str("gitpush: HEAD is not on a branch"),
            PushError::NoUpstream => f.write_str("gitpush: the branch has no upstream"),
            PushError::NothingToPush => {
                f.write_str("gitpush: the upstream already has every commit")
            }
            PushError::ProtocolNotAllowed => {
                f.write_str("gitpush: the remote's protocol is not allowed")
            }
            PushError::PlanChanged => {
                f.write_str("gitpush: the repository changed since the push was previewed")
            }
            PushError::Rejected => f.write_str("gitpush: the remote rejected the update"),
            PushError::AuthRequired => f.write_str("gitpush: the remote needs authentication"),
            PushError::Failed(detail) => write!(f, "gitpush: the push failed: {detail}"),
            PushError::Git(err) => write!(f, "gitpush: {err}"),
        }
    }
}

impl std::error::Error for PushError {}

impl From<GitError> for PushError {
    fn from(err: GitError) -> Self {
        PushError::Git(err)
    }
}

/// Reads a remote URL by structure. A URL with a scheme is parsed as one; the scp
/// spelling (`host:path`, no scheme) is ssh; anything else — a local path or a
/// helper transport included — is [`PushError::ProtocolNotAllowed`]. A password
/// in the URL is dropped from what a person is shown, and a leading dash is never
/// a destination.
pub fn classify(raw: &str) -> Result<Destination, PushError> {
    let raw = raw.trim();
    if raw.is_empty() || raw.starts_with('-') || raw.contains(['\0', '\r', '\n']) {
        return Err(PushError::ProtocolNotAllowed);
    }
    if let Some((scheme, rest)) = raw.split_once("://") {
        let scheme = scheme.to_lowercase();
        if !ALLOWED_SCHEMES.contains(&scheme.as_str()) {
            return Err(PushError::ProtocolNotAllowed);
        }
        let (authority, tail) = split_authority(rest);
        // What an authority may not hold is what Go's `url.Parse` refuses, and a
        // backslash is one spelling of a separator.
        if authority.is_empty() || authority.contains([' ', '\t', '\r', '\\']) {
            return Err(PushError::ProtocolNotAllowed);
        }
        let (user, authority_host) = split_userinfo(authority);
        let host = host_name(authority_host).ok_or(PushError::ProtocolNotAllowed)?;
        let shown = match user {
            Some(name) => format!("{scheme}://{name}@{authority_host}{tail}"),
            None => format!("{scheme}://{authority_host}{tail}"),
        };
        return Ok(Destination {
            scheme,
            host,
            display: shown,
        });
    }
    if let Some(host) = scp_host(raw) {
        return Ok(Destination {
            scheme: "ssh".to_owned(),
            host,
            display: raw.to_owned(),
        });
    }
    Err(PushError::ProtocolNotAllowed)
}

/// The authority of `scheme://authority/path`, which ends at the first of `/`,
/// `?` or `#` (Go `url.URL.Host` and the rest of `String`).
fn split_authority(rest: &str) -> (&str, &str) {
    match rest.find(['/', '?', '#']) {
        Some(at) => rest.split_at(at),
        None => (rest, ""),
    }
}

/// Splits `[user:password@]host` on the last `@`, keeping only the user's name so
/// no credential is shown (Go `url.User(u.Username())`).
fn split_userinfo(authority: &str) -> (Option<&str>, &str) {
    match authority.rsplit_once('@') {
        Some((user, host)) => (Some(user.split(':').next().unwrap_or(user)), host),
        None => (None, authority),
    }
}

/// The host a URL names, without its port and without the brackets an address in
/// them is only a spelling of (Go `url.URL.Hostname`).
fn host_name(authority: &str) -> Option<String> {
    if authority.is_empty() || authority.chars().any(char::is_whitespace) {
        return None;
    }
    if let Some(rest) = authority.strip_prefix('[') {
        let (address, after) = rest.split_once(']')?;
        if !after.is_empty() && !after.starts_with(':') {
            return None;
        }
        return (!address.is_empty()).then(|| address.to_owned());
    }
    let host = authority
        .rsplit_once(':')
        .map_or(authority, |(host, _)| host);
    (!host.is_empty()).then(|| host.to_owned())
}

/// The host of `[user@]host:path`. The colon must come before any slash, or the
/// text is a path, and a helper spelling `name::rest` is no address at all.
fn scp_host(raw: &str) -> Option<String> {
    let colon = raw.find(':')?;
    if colon == 0 {
        return None;
    }
    if let Some(slash) = raw.find('/')
        && slash < colon
    {
        return None;
    }
    if raw[colon..].starts_with("::") {
        return None;
    }
    let mut host = raw[..colon].rsplit('@').next().unwrap_or("");
    host = host.trim_matches(['[', ']']);
    if host.is_empty()
        || host.contains([' ', '\t', '\\'])
        || (host.chars().count() == 1
            && host.chars().next().is_some_and(|c| c.is_ascii_alphabetic()))
    {
        return None;
    }
    Some(host.to_owned())
}

/// Says what pushing the repository's current branch would send and where.
pub fn preview(repo: &Repo, deadline: Option<Instant>) -> Result<Plan, PushError> {
    Ok(previewed(repo, deadline)?.0)
}

/// [`preview`] with the remote's raw configured URL, which the push needs and a
/// person reading the plan does not.
fn previewed(repo: &Repo, deadline: Option<Instant>) -> Result<(Plan, String), PushError> {
    let deadline = bound(deadline);
    if !repo.valid() {
        return Err(PushError::NotRepository);
    }
    let top = repo.top();
    let branch = branch_of(&top, deadline)?;
    let remote = config_value(&top, &format!("branch.{branch}.remote"), deadline);
    let merge = config_value(&top, &format!("branch.{branch}.merge"), deadline);
    let upstream = merge.strip_prefix("refs/heads/").unwrap_or_default();
    if remote.is_empty() || remote == "." || merge.is_empty() || upstream.is_empty() {
        return Err(PushError::NoUpstream);
    }
    let raw = match config_value(&top, &format!("remote.{remote}.pushurl"), deadline) {
        url if !url.is_empty() => url,
        _ => config_value(&top, &format!("remote.{remote}.url"), deadline),
    };
    if raw.is_empty() {
        return Err(PushError::NoUpstream);
    }
    let head = trimmed(
        &top,
        &[
            "rev-parse",
            "--verify",
            "--quiet",
            &format!("refs/heads/{branch}"),
        ],
        deadline,
    );
    if head.is_empty() {
        return Err(PushError::DetachedHead);
    }
    let destination = classify(&effective_url(&top, &raw, deadline)?)?;
    let mut plan = Plan {
        remote: remote.clone(),
        branch: branch.clone(),
        upstream_branch: upstream.to_owned(),
        scheme: destination.scheme,
        host: destination.host,
        url: destination.display,
        head: head.clone(),
        ahead: 0,
        behind: 0,
    };
    let branch_ref = format!("refs/heads/{branch}");
    plan.ahead = counted(
        &top,
        &[
            "rev-list",
            "--count",
            &branch_ref,
            "--not",
            &format!("--remotes={remote}"),
        ],
        deadline,
    );
    let tracking = format!("refs/remotes/{remote}/{upstream}");
    if asked(
        &top,
        &["rev-parse", "--verify", "--quiet", &tracking],
        deadline,
    ) {
        plan.behind = counted(
            &top,
            &["rev-list", "--count", &tracking, "--not", &branch_ref],
            deadline,
        );
    }
    Ok((plan, raw))
}

/// The branch HEAD names. `symbolic-ref --quiet` answers a detached HEAD with
/// exit status 1 and says nothing; any other failure is git not working, which is
/// not a detached head.
fn branch_of(top: &Repo, deadline: Instant) -> Result<String, PushError> {
    let out = top.run(
        &["symbolic-ref", "--quiet", "--short", "HEAD"],
        Some(deadline),
    )?;
    if out.ok() {
        let branch = text(&out.stdout);
        if !branch.is_empty() {
            return Ok(branch);
        }
    } else if !out.stopped && out.code == Some(1) {
        return Err(PushError::DetachedHead);
    }
    Err(PushError::Git(answer(&out)))
}

/// The remote after the person's own `url.<base>.insteadOf` and `pushInsteadOf`
/// rules, read from a throwaway repository so a rewrite the repository itself
/// recorded is neither applied nor shown.
fn effective_url(top: &Repo, raw: &str, deadline: Instant) -> Result<String, PushError> {
    let scratch = Scratch::new(top, deadline)?;
    let out = scratch
        .repo
        .run(&["ls-remote", "--get-url", "--", raw], Some(deadline))?;
    if !out.ok() {
        return Err(PushError::Failed(format!(
            "resolve remote: {}",
            detail(&out.stderr)
        )));
    }
    Ok(text(&out.stdout))
}

/// Sends the confirmed plan's branch to its upstream. It re-reads the plan and
/// refuses, with [`PushError::PlanChanged`], anything that differs from what was
/// confirmed. It never forces, and it names exactly one ref.
pub fn push(
    repo: &Repo,
    confirmed: &Plan,
    deadline: Option<Instant>,
) -> Result<PushOutcome, PushError> {
    let (plan, raw) = previewed(repo, deadline)?;
    if !plan.same_as(confirmed) {
        return Err(PushError::PlanChanged);
    }
    if plan.ahead == 0 {
        return Err(PushError::NothingToPush);
    }
    let deadline = Instant::now() + PUSH_TIMEOUT;
    let scratch = Scratch::new(&repo.top(), deadline)?;
    let staged = scratch.repo.run(
        &["update-ref", "refs/heads/push", &plan.head],
        Some(deadline),
    )?;
    if !staged.ok() {
        return Err(PushError::Failed(detail(&combined(&staged))));
    }
    let askpass = AskPass::write(&scratch.dir)?;
    let upstream = format!("refs/heads/{}", plan.upstream_branch);
    let out = scratch.repo.run_write_env(
        &[
            "push",
            "--porcelain",
            "--",
            &raw,
            &format!("refs/heads/push:{upstream}"),
        ],
        &[],
        &askpass.env(),
        None,
        Some(deadline),
    )?;
    let status = ref_status(&out.stdout, &upstream);
    if !out.ok() {
        if out.stopped {
            return Err(PushError::Git(answer(&out)));
        }
        if status == b'!' {
            return Err(PushError::Rejected);
        }
        if askpass.asked() {
            return Err(PushError::AuthRequired);
        }
        return Err(PushError::Failed(detail(&out.stderr)));
    }
    // The real repository learns where the remote's branch now stands, as a push
    // run inside it would have recorded it.
    let _ = repo.top().run(
        &[
            "update-ref",
            &format!("refs/remotes/{}/{}", plan.remote, plan.upstream_branch),
            &plan.head,
        ],
        Some(deadline),
    );
    Ok(PushOutcome {
        plan,
        new: status == b'*',
    })
}

/// The one-character flag git's porcelain line gives a ref: `' '` a fast-forward,
/// `'*'` a new ref, `'='` up to date, `'!'` rejected. Zero means no line at all.
pub fn ref_status(porcelain: &[u8], reference: &str) -> u8 {
    for line in porcelain.split(|b| *b == b'\n') {
        let fields: Vec<&[u8]> = line.split(|b| *b == b'\t').collect();
        if fields.len() < 2 || fields[0].len() != 1 {
            continue;
        }
        let refspec = String::from_utf8_lossy(fields[1]);
        if let Some((_, destination)) = refspec.split_once(':')
            && destination == reference
        {
            return fields[0][0];
        }
    }
    0
}

/// A repository with no configuration of its own whose objects are the real
/// repository's. A push from it sends the same commits and nothing of the
/// repository's `.git/config` comes along.
struct Scratch {
    repo: Repo,
    dir: PathBuf,
}

impl Scratch {
    fn new(real: &Repo, deadline: Instant) -> Result<Self, PushError> {
        let dir = match fresh_dir() {
            Ok(dir) => dir,
            Err(err) => return Err(PushError::Failed(err.to_string())),
        };
        match build(real, &dir, deadline) {
            Ok(repo) => Ok(Self { repo, dir }),
            Err(err) => {
                let _ = std::fs::remove_dir_all(&dir);
                Err(err)
            }
        }
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn build(real: &Repo, dir: &Path, deadline: Instant) -> Result<Repo, PushError> {
    let dir_text = dir.to_string_lossy().into_owned();
    let argv = args(
        "",
        &[],
        &[
            "init".to_owned(),
            "-q".to_owned(),
            "--".to_owned(),
            dir_text.clone(),
        ],
    );
    let out = run_git("", &argv, &[], Some(deadline)).map_err(GitError::from)?;
    if !out.ok() {
        return Err(PushError::Failed(format!(
            "scratch repository: {}",
            detail(&combined(&out))
        )));
    }
    let alternates = dir.join(".git").join("objects").join("info");
    std::fs::create_dir_all(&alternates).map_err(|err| PushError::Failed(err.to_string()))?;
    let objects = Path::new(&real.common_dir).join("objects");
    std::fs::write(
        alternates.join("alternates"),
        format!("{}\n", objects.to_string_lossy()),
    )
    .map_err(|err| PushError::Failed(err.to_string()))?;
    Ok(Repo::open(dir, Some(deadline))?)
}

/// A private directory under the OS's temp root: the name comes from 64 random
/// bits, so the path is one nothing else could have drawn, and `Pushed` never
/// writes into the caller's workspace (Go's `os.MkdirTemp`).
fn fresh_dir() -> std::io::Result<PathBuf> {
    let mut bytes = [0u8; 8];
    getrandom::fill(&mut bytes).map_err(|err| std::io::Error::other(err.to_string()))?;
    let mut suffix = String::with_capacity(16);
    for byte in bytes {
        suffix.push_str(&format!("{byte:02x}"));
    }
    let dir = std::env::temp_dir().join(format!("reasonix-push-{suffix}"));
    std::fs::create_dir(&dir)?;
    Ok(dir)
}

/// The program git and ssh call to ask for a credential. This one answers nothing
/// and leaves a mark behind, which is how a push that stopped for want of a
/// credential is told from one that failed for another reason.
struct AskPass {
    program: PathBuf,
    mark: PathBuf,
}

impl AskPass {
    fn write(dir: &Path) -> Result<Self, PushError> {
        let (body, name) = if cfg!(windows) {
            (
                "@echo off\r\ntype nul > \"%REASONIX_ASKPASS_MARK%\"\r\nexit /b 1\r\n",
                "askpass.cmd",
            )
        } else {
            (
                "#!/bin/sh\n: > \"$REASONIX_ASKPASS_MARK\"\nexit 1\n",
                "askpass.sh",
            )
        };
        let program = dir.join(name);
        std::fs::write(&program, body).map_err(|err| PushError::Failed(err.to_string()))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o700));
        }
        Ok(Self {
            program,
            mark: dir.join("asked"),
        })
    }

    fn env(&self) -> Vec<String> {
        let program = self.program.to_string_lossy().into_owned();
        vec![
            format!("GIT_ALLOW_PROTOCOL={ALLOWED_PROTOCOLS}"),
            format!("GIT_ASKPASS={program}"),
            format!("SSH_ASKPASS={program}"),
            "SSH_ASKPASS_REQUIRE=force".to_owned(),
            format!("REASONIX_ASKPASS_MARK={}", self.mark.to_string_lossy()),
        ]
    }

    fn asked(&self) -> bool {
        self.mark.exists()
    }
}

fn bound(deadline: Option<Instant>) -> Instant {
    deadline.unwrap_or_else(|| Instant::now() + GIT_READ_TIMEOUT)
}

/// One command's trimmed stdout, or the empty string when git did not answer.
fn text(out: &[u8]) -> String {
    String::from_utf8_lossy(out).trim().to_owned()
}

fn stdout_of(top: &Repo, args: &[&str], deadline: Instant) -> String {
    top.run(args, Some(deadline))
        .ok()
        .filter(|out| out.ok())
        .map_or_else(String::new, |out| text(&out.stdout))
}

fn trimmed(top: &Repo, args: &[&str], deadline: Instant) -> String {
    stdout_of(top, args, deadline)
}

/// One configuration key as the repository records it, with no rewriting.
fn config_value(top: &Repo, key: &str, deadline: Instant) -> String {
    trimmed(top, &["config", "--get", "--", key], deadline)
}

/// Whether a count was answered at all; a repository that would not say leaves
/// the figure at zero, which is what an uncounted push means.
fn counted(top: &Repo, args: &[&str], deadline: Instant) -> i64 {
    stdout_of(top, args, deadline)
        .parse::<i64>()
        .unwrap_or_default()
}

fn asked(top: &Repo, args: &[&str], deadline: Instant) -> bool {
    top.run(args, Some(deadline)).is_ok_and(|out| out.ok())
}

/// git answered and its answer was no, or the deadline stopped it; a stop is not
/// an exit code.
fn answer(out: &Spawned) -> GitError {
    if out.stopped {
        return GitError::Unavailable("stopped by the git deadline".to_owned());
    }
    GitError::Exit {
        code: out.code,
        detail: first_line(&out.stderr),
    }
}

/// What git printed, bounded: the tail is where a transport puts the reason.
fn detail(raw: &[u8]) -> String {
    let text = String::from_utf8_lossy(raw);
    let trimmed = text.trim();
    let bytes = trimmed.as_bytes();
    if bytes.len() <= MAX_DETAIL {
        return trimmed.to_owned();
    }
    let mut start = bytes.len() - MAX_DETAIL;
    while start < bytes.len() && !trimmed.is_char_boundary(start) {
        start += 1;
    }
    trimmed[start..].to_owned()
}

/// Both streams git wrote, as one combined answer.
fn combined(out: &Spawned) -> Vec<u8> {
    let mut both = out.stdout.clone();
    both.extend_from_slice(&out.stderr);
    both
}
