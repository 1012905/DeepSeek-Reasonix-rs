//! The commit graph's newest page (Go `gitstatus/history.go`): what a history
//! panel lists across every ref, read so that nothing is written and no hook,
//! textconv or external diff driver runs.

use serde::{Deserialize, Serialize};

use crate::git::GIT_READ_TIMEOUT;
use crate::git::repo::{GitError, Repo};
use crate::git::run::Spawned;
use std::time::Instant;

/// Bounds a page however much a caller asks for (Go `maxHistory`).
pub const MAX_HISTORY: usize = 300;
/// Bounds one author-written field, which is text the commit author chose.
const MAX_SUBJECT: usize = 160;

/// One commit of the graph. `parents` names the commits it descends from, which
/// is all a reader needs to draw the lanes.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Commit {
    pub id: String,
    #[serde(default)]
    pub parents: Vec<String>,
    pub author: String,
    /// The author time, unix seconds.
    pub at: i64,
    /// The branches and tags that point here, as git decorates them.
    #[serde(default)]
    pub refs: Vec<String>,
    pub subject: String,
}

/// The newest commits of every branch, newest first, and whether the history
/// goes on past them.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HistoryPage {
    pub commits: Vec<Commit>,
    pub truncated: bool,
}

/// The page a request gets: at least one commit, never past [`MAX_HISTORY`].
pub fn bounded_limit(requested: usize) -> usize {
    requested.clamp(1, MAX_HISTORY)
}

/// Reads the history at most `limit` commits deep. `ok` is false for a workspace
/// that is not version controlled; a repository with no commit yet is an empty
/// page, not a failure.
pub fn history(
    repo: &Repo,
    limit: usize,
    deadline: Option<Instant>,
) -> Result<(HistoryPage, bool), GitError> {
    let deadline = deadline.unwrap_or_else(|| Instant::now() + GIT_READ_TIMEOUT);
    if !repo.valid() {
        return Ok((HistoryPage::default(), false));
    }
    let limit = bounded_limit(limit);
    let top = repo.top();
    // One more than asked: its presence is what "truncated" means.
    let depth = (limit + 1).to_string();
    let out = top.run(
        &[
            "log",
            "--all",
            "--date-order",
            "--no-color",
            "-n",
            &depth,
            "--format=%H%x00%P%x00%an%x00%at%x00%D%x00%s",
            "--",
        ],
        Some(deadline),
    )?;
    if out.ok() {
        return Ok((parse_log(&out.stdout, limit), true));
    }
    // A repository with no commit has no log to read; that is a quiet page, told
    // from a failing git by there being no HEAD to resolve.
    let unborn = !top
        .run(
            &["rev-parse", "--verify", "--quiet", "HEAD"],
            Some(deadline),
        )
        .is_ok_and(|head| head.ok());
    if unborn {
        return Ok((HistoryPage::default(), true));
    }
    Err(answer(&out))
}

/// Decodes a `git log` payload written with the record format above: one record
/// per line, its six fields NUL-separated, the last holding the rest. A record
/// past `limit` is the fact that the history goes on, not a commit of the page.
pub fn parse_log(raw: &[u8], limit: usize) -> HistoryPage {
    let mut page = HistoryPage {
        commits: Vec::new(),
        truncated: false,
    };
    for line in raw.split(|b| *b == b'\n') {
        let fields: Vec<&[u8]> = line.splitn(6, |b| *b == 0).collect();
        if fields.len() < 6 || fields[0].is_empty() {
            continue;
        }
        let text = |field: &[u8]| String::from_utf8_lossy(field).into_owned();
        page.commits.push(Commit {
            id: text(fields[0]),
            parents: text(fields[1])
                .split_whitespace()
                .map(str::to_owned)
                .collect(),
            author: clean(&text(fields[2])),
            at: text(fields[3]).parse::<i64>().unwrap_or_default(),
            refs: ref_names(&text(fields[4])),
            subject: clean(&text(fields[5])),
        });
    }
    if page.commits.len() > limit {
        page.commits.truncate(limit);
        page.truncated = true;
    }
    page
}

/// Splits git's decoration (`HEAD -> main, tag: v1, origin/main`).
fn ref_names(decoration: &str) -> Vec<String> {
    decoration
        .split(',')
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(clean)
        .collect()
}

/// Makes a commit author's text safe to hand on: control characters are dropped
/// and the rune length bounded, the ellipsis counted inside it (Go `clean`).
fn clean(text: &str) -> String {
    let kept: String = text.chars().filter(|c| !c.is_control()).collect();
    let count = kept.chars().count();
    if count <= MAX_SUBJECT {
        return kept;
    }
    let mut out: String = kept.chars().take(MAX_SUBJECT - 1).collect();
    out.push('…');
    out
}

/// git answered and its answer was no, or the deadline stopped it; a stop is not
/// an exit code.
fn answer(out: &Spawned) -> GitError {
    if out.stopped {
        return GitError::Unavailable("stopped by the git read deadline".to_owned());
    }
    GitError::Exit {
        code: out.code,
        detail: crate::git::first_line(&out.stderr),
    }
}
