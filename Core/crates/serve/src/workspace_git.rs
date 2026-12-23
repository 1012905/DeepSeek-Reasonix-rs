//! The workspace git reads: `GET /changes`, `/changes/diff`, `/git/commit`,
//! `/git/commit/diff`, `/workspace/git`, `/workspace/branches` — Go
//! `serve/changes.go` and `serve/git_commit_detail.go` over the registrations in
//! `serve/commit.go:20-25`. They ride the runtime mux, so both router faces
//! answer, and none of them writes.
//!
//! Which repository a read answers for is decided by the session seam
//! [`TurnController::git_repo`], never here: a `repo=` word only ever resolves to
//! a folder this workspace's own discovery listed (HOST-082), so the read cannot
//! become a probe for whether some other path holds a repository.

use std::sync::Arc;

use axum::Router;
use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::get;
use reasonix_platform::git::Repo;
use reasonix_platform::git::branches::Branch;
use reasonix_platform::git::commits::{CommitError, CommitFile};
use reasonix_platform::git::status::{Change, ReadError};
use reasonix_session::model::GitReadRefusal;
use reasonix_session::turns::TurnController;
use serde::{Deserialize, Serialize};

use crate::refuse::{self, Reason};
use crate::router::write_json;

/// Go `changes.go:161-163`'s sentence, which the shell also renders from the
/// code (`i18n/kernel.ts:118`).
const REPO_UNKNOWN: &str = "that repository is not part of this workspace";
/// Go `changes.go:114`.
const PATH_OUTSIDE: &str = "that path is not inside the working tree";
/// Go `git_commit_detail.go:65`.
const BAD_COMMIT: &str = "that is not a commit id";
/// Go `git_commit_detail.go:68`.
const NO_SUCH_COMMIT: &str = "this repository has no such commit";

/// What this runtime's git reads answer for: the workspace folder and the
/// controller that resolves a repository name against it.
#[derive(Clone)]
pub(crate) struct GitReadTarget {
    pub(crate) root: String,
    pub(crate) ctrl: Option<Arc<TurnController>>,
}

/// The registrations of `commit.go:20-25` this slice mounts; every one is a GET
/// and answers the wrong verb with the frozen 405 envelope.
pub(crate) fn git_read_routes(target: GitReadTarget) -> Router {
    Router::new()
        .route("/changes", get(changes).fallback(wrong_method))
        .route("/changes/diff", get(change_diff).fallback(wrong_method))
        .route("/git/commit", get(commit_files).fallback(wrong_method))
        .route("/git/commit/diff", get(commit_diff).fallback(wrong_method))
        .route("/workspace/git", get(workspace_git).fallback(wrong_method))
        .route(
            "/workspace/branches",
            get(workspace_branches).fallback(wrong_method),
        )
        .with_state(target)
}

async fn wrong_method() -> Response {
    refuse::method_not_allowed()
}

/// Go `s.requestRepo` (`changes.go:151-153`): absent is the workspace's own.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct RepoQuery {
    repo: String,
}

/// The working-tree diff read, whose path the caller supplies.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct DiffQuery {
    repo: String,
    path: String,
}

/// One commit's listing, named by its id.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct CommitQuery {
    repo: String,
    id: String,
}

/// One path within one commit.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct CommitDiffQuery {
    repo: String,
    id: String,
    path: String,
}

/// Go `s.changes`' inline struct (`changes.go:31-34`); `repo:false` is a
/// fallback signal, not a failure, and the shell's mirror is `port/workspace.ts:17`.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct ChangesView {
    repo: bool,
    changes: Vec<Change>,
}

/// Go `changeDiff`'s inline struct (`changes.go:122-126`), mirrored by
/// `port/workspace.ts:80`.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct ChangeDiffView {
    path: String,
    diff: String,
    truncated: bool,
}

/// Go `workspaceGitView` (`changes.go:42-53`), mirrored by `port/workspace.ts:27`.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct WorkspaceGitView {
    repo: bool,
    name: String,
    branch: String,
    detached: bool,
    added: i64,
    removed: i64,
    untracked: i64,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    absent: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    detail: String,
}

/// Go `workspaceBranchesView` (`branch.go:14-17`), mirrored by
/// `port/workspace.ts:71`.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct BranchesView {
    repo: bool,
    branches: Vec<Branch>,
}

/// Go `commitFilesView` (`git_commit_detail.go:12-16`), mirrored by
/// `port/workspace.ts:248`.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct CommitFilesView {
    repo: bool,
    files: Vec<CommitFile>,
    truncated: bool,
}

/// Why a read refused, in the identities Go's sites answer with. Each arm is one
/// status and one dotted code; nothing here is classified off a sentence.
enum Cause {
    /// The `repo=` name is not one this workspace lists.
    RepoUnknown,
    /// A caller-supplied path named something outside the tree.
    PathOutsideTree(String),
    /// The id is not 7 to 64 hex digits.
    BadCommit,
    /// A well-formed id naming no commit of this repository.
    NoSuchCommit(String),
    /// One path's diff failed (Go `changes.diff_failed`).
    DiffFailed(String),
    /// A commit read failed for a reason the id does not explain.
    CommitReadFailed(String),
    /// Go `writeErr(500, err)`: no code, the plain-text shape.
    Failed(String),
}

type Outcome<T> = Result<T, Cause>;

/// Go `changes.go:155-176` (`repoNamed`), over the session seam rather than a
/// second resolver: an unlisted name is refused before anything opens, and a
/// controller that names no repository takes the folder itself as the fallback.
fn resolve(target: &GitReadTarget, dir: &str) -> Outcome<Repo> {
    let Some(ctrl) = target.ctrl.as_ref() else {
        if dir.is_empty() {
            return Ok(Repo {
                dir: target.root.clone(),
                ..Repo::default()
            });
        }
        return Err(Cause::RepoUnknown);
    };
    ctrl.git_repo(dir).map_err(|refusal| match refusal {
        GitReadRefusal::NotListed => Cause::RepoUnknown,
        GitReadRefusal::Unrooted => Cause::Failed(refusal.to_string()),
    })
}

/// Go `changes.go:26-30`: a working-tree listing failure has no code of its own,
/// only a path that left the tree does.
fn status_cause(err: ReadError, path: &str) -> Cause {
    match err {
        ReadError::PathOutsideTree => Cause::PathOutsideTree(path.to_owned()),
        ReadError::Git(err) => Cause::Failed(err.to_string()),
    }
}

/// The diff reads answer a git failure with `changes.diff_failed`, not `writeErr`.
fn diff_cause(err: ReadError, path: &str) -> Cause {
    match err {
        ReadError::PathOutsideTree => Cause::PathOutsideTree(path.to_owned()),
        ReadError::Git(err) => Cause::DiffFailed(err.to_string()),
    }
}

/// Go `refuseCommitRead` (`git_commit_detail.go:57-69`), plus the path arm the
/// two commit sites each state before reaching it.
fn commit_cause(err: CommitError, id: &str, path: &str) -> Cause {
    match err {
        CommitError::BadCommit => Cause::BadCommit,
        CommitError::NoSuchCommit => Cause::NoSuchCommit(id.to_owned()),
        CommitError::PathOutsideTree => Cause::PathOutsideTree(path.to_owned()),
        CommitError::Git(err) => Cause::CommitReadFailed(err.to_string()),
    }
}

fn refusal(cause: Cause) -> Response {
    match cause {
        Cause::RepoUnknown => refuse::refuse_response(
            StatusCode::NOT_FOUND,
            &Reason::new(refuse::GIT_REPO_UNKNOWN, REPO_UNKNOWN),
        ),
        Cause::PathOutsideTree(path) => refuse::refuse_response(
            StatusCode::BAD_REQUEST,
            &Reason::new(refuse::CHANGES_PATH_OUTSIDE_TREE, PATH_OUTSIDE).with_param("path", path),
        ),
        Cause::BadCommit => refuse::refuse_response(
            StatusCode::BAD_REQUEST,
            &Reason::new(refuse::GIT_COMMIT_BAD_ID, BAD_COMMIT),
        ),
        Cause::NoSuchCommit(id) => refuse::refuse_response(
            StatusCode::NOT_FOUND,
            &Reason::new(refuse::GIT_COMMIT_UNKNOWN, NO_SUCH_COMMIT).with_param("id", id),
        ),
        Cause::DiffFailed(detail) => refuse::refuse_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            &Reason::with_detail(refuse::CHANGES_DIFF_FAILED, detail),
        ),
        Cause::CommitReadFailed(detail) => refuse::refuse_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            &Reason::with_detail(refuse::GIT_COMMIT_READ_FAILED, detail),
        ),
        Cause::Failed(detail) => refuse::write_err(
            StatusCode::INTERNAL_SERVER_ERROR,
            &refuse::RefuseError::Plain(detail),
        ),
    }
}

/// Every read runs git, so it stays off the async workers (the split
/// `workspace_source.rs:100` makes for the same reason), and a task that ended
/// answers the way a failed read does rather than hanging the pane.
fn answered<T: Serialize>(joined: Result<Outcome<T>, tokio::task::JoinError>) -> Response {
    match joined {
        Ok(Ok(view)) => write_json(&view),
        Ok(Err(cause)) => refusal(cause),
        Err(err) => refusal(Cause::Failed(format!("git read task ended: {err}"))),
    }
}

// Go `s.changes` (`changes.go:23-37`).
async fn changes(State(target): State<GitReadTarget>, Query(query): Query<RepoQuery>) -> Response {
    answered(
        tokio::task::spawn_blocking(move || {
            let repo = resolve(&target, &query.repo)?;
            let (listed, is_repo) = reasonix_platform::git::status::status(&repo, None)
                .map_err(|err| status_cause(err, ""))?;
            Ok(ChangesView {
                repo: is_repo,
                changes: listed,
            })
        })
        .await,
    )
}

// Go `s.changeDiff` (`changes.go:110-127`).
async fn change_diff(
    State(target): State<GitReadTarget>,
    Query(query): Query<DiffQuery>,
) -> Response {
    answered(
        tokio::task::spawn_blocking(move || {
            let repo = resolve(&target, &query.repo)?;
            let (diff, truncated) = reasonix_platform::git::status::diff(&repo, &query.path, None)
                .map_err(|err| diff_cause(err, &query.path))?;
            Ok(ChangeDiffView {
                path: query.path,
                diff,
                truncated,
            })
        })
        .await,
    )
}

// Go `s.workspaceGit` (`changes.go:57-71`).
async fn workspace_git(
    State(target): State<GitReadTarget>,
    Query(query): Query<RepoQuery>,
) -> Response {
    answered(
        tokio::task::spawn_blocking(move || {
            let repo = resolve(&target, &query.repo)?;
            let (info, ok) = reasonix_platform::git::summary::summary(&repo, None);
            let (absent, detail) = if ok {
                (String::new(), String::new())
            } else {
                (
                    repo.absent
                        .map_or(String::new(), |why| why.as_str().to_owned()),
                    repo.absent_detail.clone(),
                )
            };
            Ok(WorkspaceGitView {
                repo: ok,
                name: info.name,
                branch: info.branch,
                detached: info.detached,
                added: info.added,
                removed: info.removed,
                untracked: info.untracked,
                absent,
                detail,
            })
        })
        .await,
    )
}

// Go `s.workspaceBranches` (`branch.go:23-34`).
async fn workspace_branches(
    State(target): State<GitReadTarget>,
    Query(query): Query<RepoQuery>,
) -> Response {
    answered(
        tokio::task::spawn_blocking(move || {
            let repo = resolve(&target, &query.repo)?;
            let (listed, is_repo) = reasonix_platform::git::branches::branches(&repo, None)
                .map_err(|err| Cause::Failed(err.to_string()))?;
            Ok(BranchesView {
                repo: is_repo,
                branches: listed,
            })
        })
        .await,
    )
}

// Go `s.commitFiles` (`git_commit_detail.go:26-34`).
async fn commit_files(
    State(target): State<GitReadTarget>,
    Query(query): Query<CommitQuery>,
) -> Response {
    answered(
        tokio::task::spawn_blocking(move || {
            let repo = resolve(&target, &query.repo)?;
            let (files, truncated, is_repo) =
                reasonix_platform::git::commits::commit_files(&repo, &query.id, None)
                    .map_err(|err| commit_cause(err, &query.id, ""))?;
            Ok(CommitFilesView {
                repo: is_repo,
                files,
                truncated,
            })
        })
        .await,
    )
}

// Go `s.commitDiff` (`git_commit_detail.go:39-55`).
async fn commit_diff(
    State(target): State<GitReadTarget>,
    Query(query): Query<CommitDiffQuery>,
) -> Response {
    answered(
        tokio::task::spawn_blocking(move || {
            let repo = resolve(&target, &query.repo)?;
            let (diff, truncated) =
                reasonix_platform::git::commits::commit_diff(&repo, &query.id, &query.path, None)
                    .map_err(|err| commit_cause(err, &query.id, &query.path))?;
            Ok(ChangeDiffView {
                path: query.path,
                diff,
                truncated,
            })
        })
        .await,
    )
}
