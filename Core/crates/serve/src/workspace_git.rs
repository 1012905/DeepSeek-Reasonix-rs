//! The workspace git surface: the reads `GET /changes`, `/changes/diff`,
//! `/git/commit`, `/git/commit/diff`, `/workspace/git`, `/workspace/branches`,
//! and the writes `POST /changes/stage`, `POST /changes/discard`,
//! `GET`+`POST /git/push`, `POST /workspace/branch/switch`, `POST /commit/propose`,
//! `POST /commit`, beside the two listing reads `GET /git/repos`,
//! `GET /workspace/git/log` — Go
//! `serve/changes.go`,
//! `serve/branch.go`, `serve/git_push.go`, `serve/git_commit_detail.go` over the
//! registrations in `serve/commit.go:15-30`. They ride the runtime mux, so both
//! router faces answer.
//!
//! Which repository a request acts on is decided by the session seam
//! [`TurnController::git_repo`], never here: a `repo=` word only ever resolves to
//! a folder this workspace's own discovery listed (HOST-082), so neither a read
//! nor a write can become a probe for whether some other path holds a repository.

use std::path::PathBuf;
use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use reasonix_config::WorkspaceTrust;
use reasonix_config::project_grants::ProjectGrantStore;
use reasonix_platform::git::Repo;
use reasonix_platform::git::branches::{Branch, SwitchError};
use reasonix_platform::git::commits::{CommitError, CommitFile};
use reasonix_platform::git::gitcommit::{CommitOutcome, WriteError};
use reasonix_platform::git::gitpush::{Plan, PushError};
use reasonix_platform::git::status::{Change, ReadError};
use reasonix_platform::git::summary::identity;
use reasonix_session::commitdraft::ProposeError;
use reasonix_session::model::GitReadRefusal;
use reasonix_session::turns::TurnController;
use serde::{Deserialize, Serialize};

use crate::refuse::{
    self, BAD_VALUE, BRANCH_BAD_NAME, BRANCH_BAD_REQUEST, BRANCH_IN_USE, BRANCH_LOCAL_CHANGES,
    BRANCH_NO_REPOSITORY, BRANCH_SWITCH_FAILED, BRANCH_TURN_RUNNING, BRANCH_UNKNOWN,
    COMMIT_BAD_REQUEST, COMMIT_EMPTY_MESSAGE, COMMIT_FAILED, COMMIT_GIT_FAILED,
    COMMIT_IDENTITY_MISSING, COMMIT_MESSAGE_INVALID, COMMIT_MESSAGE_TOO_LONG, COMMIT_NO_REPOSITORY,
    COMMIT_NOTHING_STAGED, COMMIT_SECRETS_STAGED, COMMIT_STAGED_CHANGED, DISCARD_BAD_REQUEST,
    DISCARD_FAILED, DISCARD_NOT_DISCARDABLE, DISCARD_TURN_RUNNING, DISCARD_UNKNOWN_PATH,
    GIT_HISTORY_FAILED, GIT_REPOS_FAILED, PUSH_AUTH_REQUIRED, PUSH_BAD_REQUEST, PUSH_DETACHED_HEAD,
    PUSH_FAILED, PUSH_GIT_FAILED, PUSH_NO_UPSTREAM, PUSH_NOTHING_TO_PUSH, PUSH_PLAN_CHANGED,
    PUSH_PROTOCOL_NOT_ALLOWED, PUSH_REJECTED, PUSH_WORKSPACE_UNTRUSTED, Reason, STAGE_BAD_REQUEST,
    STAGE_FAILED, STAGE_UNKNOWN_PATH,
};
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
/// Go `changes.go:90`: the only query bound this surface parses itself.
const LIMIT_RANGE: &str = "limit must be a positive number";
/// Go `git_push.go:54`: the trust refusal has no producer sentence to carry.
const WORKSPACE_UNTRUSTED: &str = "this workspace is not trusted, so nothing is pushed from it";
/// Go `commit.go:64/:125`, `git_push.go:35`, `branch.go:47`: a body that did not
/// decode names the family it was meant for.
const STAGE_BODY: &str = "the request body is not a JSON stage request";
const DISCARD_BODY: &str = "the request body is not a JSON discard request";
const PUSH_BODY: &str = "the request body is not a JSON push request";
const BRANCH_BODY: &str = "the request body is not a JSON branch switch";
/// Go `commit.go:48`, whose cap `commit.go:47` is twice the message bound: a body
/// that cannot hold a legal message has nothing to run and never reaches git.
const COMMIT_BODY: &str = "the request body is not a JSON commit";
const COMMIT_BODY_BYTES: usize = 2 * reasonix_platform::git::gitcommit::MAX_MESSAGE_BYTES;
/// Go `commit.go:135`, `branch.go:76`: the running turn may hold this exact file.
const DISCARD_RUNNING: &str = "a turn is running; it may be writing this file";
const BRANCH_RUNNING: &str = "a turn is running; the branch cannot move under it";
/// Go's `s.ctl()` would panic on a nil session API, so there is no oracle sentence
/// here: this is the plain 500 a failed git read already answers with.
const NO_CONTROLLER: &str = "this runtime bound no controller";

/// What this runtime's git routes answer for: the workspace folder, the
/// controller that resolves a repository name against it, and the home holding
/// the trust record a push refuses to read past.
#[derive(Clone)]
pub(crate) struct GitTarget {
    pub(crate) root: String,
    pub(crate) home: PathBuf,
    pub(crate) ctrl: Option<Arc<TurnController>>,
}

/// The registrations of `commit.go:15-30` this surface mounts. A read answers the
/// wrong verb with the frozen 405 envelope, and so does each write, which is why
/// every one of them carries a `.fallback`.
pub(crate) fn git_routes(target: GitTarget) -> Router {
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
        .route("/changes/stage", post(stage_changes).fallback(wrong_method))
        .route(
            "/changes/discard",
            post(discard_change).fallback(wrong_method),
        )
        .route(
            "/git/push",
            get(push_preview).post(push_branch).fallback(wrong_method),
        )
        .route("/git/repos", get(git_repos).fallback(wrong_method))
        .route(
            "/workspace/git/log",
            get(git_history).fallback(wrong_method),
        )
        .route(
            "/workspace/branch/switch",
            post(workspace_switch_branch).fallback(wrong_method),
        )
        .route(
            "/commit/propose",
            post(commit_propose).fallback(wrong_method),
        )
        .route("/commit", post(commit_staged).fallback(wrong_method))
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
    /// The repository listing itself could not be produced.
    ReposFailed(String),
    /// Go `writeErr(500, err)`: no code, the plain-text shape.
    Failed(String),
}

type Outcome<T> = Result<T, Cause>;

/// Go `changes.go:155-176` (`repoNamed`), over the session seam rather than a
/// second resolver: an unlisted name is refused before anything opens, and a
/// controller that names no repository takes the folder itself as the fallback.
fn resolve(target: &GitTarget, dir: &str) -> Outcome<Repo> {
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
        Cause::ReposFailed(detail) => {
            refused(StatusCode::INTERNAL_SERVER_ERROR, GIT_REPOS_FAILED, detail)
        }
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
async fn changes(State(target): State<GitTarget>, Query(query): Query<RepoQuery>) -> Response {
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
async fn change_diff(State(target): State<GitTarget>, Query(query): Query<DiffQuery>) -> Response {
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
    State(target): State<GitTarget>,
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
    State(target): State<GitTarget>,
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
    State(target): State<GitTarget>,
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
    State(target): State<GitTarget>,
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

/// Go `control.StageRequest` (`commit.go:69-74`): `all` outranks `paths`, and
/// `unstage` is the same registration moving them back out of the index.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct StageBody {
    repo: String,
    paths: Vec<String>,
    all: bool,
    unstage: bool,
}

/// Go `control.CommitRequest` (`commit.go:53-59`): the confirmed message and the
/// fingerprint of the set it was confirmed against, which the writer re-reads.
#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct CommitBody {
    repo: String,
    message: String,
    fingerprint: String,
    acknowledge_secrets: bool,
}

/// Go `control.DiscardRequest` (`discard.go:10-14`): one path, never a list.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct DiscardBody {
    repo: String,
    path: String,
}

/// Go `control.PushRequest` (`git_push.go:17-21`): the plan the preview handed
/// back is what the send confirms.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct PushBody {
    repo: String,
    plan: Plan,
}

/// Go `branch.go:44-46` — a name only, because the switch moves the workspace's
/// own repository and never a `repo=` one.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct SwitchBody {
    name: String,
}

/// Go `changes.go:83`: the limit is a query word this route reads itself, so a
/// value that is not a positive number is refused before any command runs.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct HistoryQuery {
    repo: String,
    limit: String,
}

/// Go `gitHistoryView` (`changes.go:77-81`), mirrored by `port/workspace.ts:55`.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct HistoryView {
    repo: bool,
    commits: Vec<reasonix_platform::git::history::Commit>,
    truncated: bool,
}

/// Go `gitRepoRow` and `gitReposView` (`changes.go:177-190`), mirrored by
/// `port/workspace.ts:216-231`: the folder below the workspace, the identity, and
/// no counts, because a heading is all the pane draws from a row.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct RepoRow {
    dir: String,
    name: String,
    branch: String,
    detached: bool,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct ReposView {
    repos: Vec<RepoRow>,
    truncated: bool,
}

/// Go `changes.go:91`: the default page, and the only place a number here is
/// invented rather than read from the request.
const HISTORY_LIMIT: usize = 100;

/// A refusal this surface states outright, the way Go writes the sentence into
/// `refuse`: the code is what the shell phrases, the text is the log's.
fn fixed(status: StatusCode, code: &'static str, sentence: &str) -> Response {
    refuse::refuse_response(status, &Reason::new(code, sentence))
}

/// A refusal whose text is the producer's own account (Go's `err.Error()`), which
/// the shell reads as `params.detail` beside the code it phrases.
fn refused(status: StatusCode, code: &'static str, detail: impl std::fmt::Display) -> Response {
    refuse::refuse_response(status, &Reason::with_detail(code, detail.to_string()))
}

/// Go `discard.go:26-31` and `workspace_branch.go:44-48`: a change that is gone
/// afterwards is refused while a turn runs, because the turn may be writing it. A
/// runtime with no controller has nothing else that could be running.
fn gated(
    target: &GitTarget,
    code: &'static str,
    sentence: &str,
    operation: impl FnOnce() -> Response,
) -> Response {
    match target.ctrl.as_ref() {
        Some(ctrl) => ctrl
            .while_idle(operation)
            .unwrap_or_else(|_| fixed(StatusCode::CONFLICT, code, sentence)),
        None => operation(),
    }
}

/// Go `git_push.go:27/:40` asks the trust record before it resolves the
/// repository, so an untrusted folder pushes nothing whatever it holds.
fn untrusted(target: &GitTarget) -> bool {
    ProjectGrantStore::new(&target.home).workspace_trust(&target.root) != WorkspaceTrust::Trusted
}

/// A write runs git too, so it stays off the async workers; a task that ended
/// answers the way a failed write does rather than hanging the pane.
fn wrote(joined: Result<Response, tokio::task::JoinError>) -> Response {
    joined.unwrap_or_else(|err| refusal(Cause::Failed(format!("git write task ended: {err}"))))
}

/// Go `commit.go:68-79`: the index's refusals. Only what git lists can be staged,
/// so a name that left the listing is the caller's bad request and anything else
/// is git failing.
fn stage_refusal(err: WriteError) -> Response {
    match &err {
        WriteError::NoRepository => refused(StatusCode::CONFLICT, COMMIT_NO_REPOSITORY, &err),
        WriteError::UnknownPath(_) => refused(StatusCode::BAD_REQUEST, STAGE_UNKNOWN_PATH, &err),
        other => refused(StatusCode::INTERNAL_SERVER_ERROR, STAGE_FAILED, other),
    }
}

/// Go `commit.go:129-144`: what discard could not put back carries its own code,
/// because the caller has to look at the tree instead of retrying.
fn discard_refusal(err: WriteError) -> Response {
    match &err {
        WriteError::NoRepository => refused(StatusCode::CONFLICT, COMMIT_NO_REPOSITORY, &err),
        WriteError::UnknownPath(_) => refused(StatusCode::BAD_REQUEST, DISCARD_UNKNOWN_PATH, &err),
        WriteError::NotDiscardable => refused(StatusCode::CONFLICT, DISCARD_NOT_DISCARDABLE, &err),
        other => refused(StatusCode::INTERNAL_SERVER_ERROR, DISCARD_FAILED, other),
    }
}

/// Go `refuseCommit` (`commit.go:85-115`), limited to the arms a read that writes
/// nothing reaches: the writer-only codes have no producer here, and the handler
/// passes no cancel token, so `Cancelled` cannot occur either.
fn propose_refusal(err: ProposeError) -> Response {
    match &err {
        ProposeError::Repo(GitReadRefusal::NotListed) => refusal(Cause::RepoUnknown),
        ProposeError::Staged(WriteError::NoRepository) => {
            refused(StatusCode::CONFLICT, COMMIT_NO_REPOSITORY, &err)
        }
        ProposeError::Staged(WriteError::NothingStaged) => {
            refused(StatusCode::CONFLICT, COMMIT_NOTHING_STAGED, &err)
        }
        other => refused(StatusCode::INTERNAL_SERVER_ERROR, COMMIT_GIT_FAILED, other),
    }
}

/// Go `git_push.go:49-77`: why nothing was sent, named by what failed rather than
/// by reading what git printed.
fn push_refusal(err: PushError) -> Response {
    match &err {
        PushError::NotRepository => refused(StatusCode::CONFLICT, COMMIT_NO_REPOSITORY, &err),
        PushError::DetachedHead => fixed(
            StatusCode::CONFLICT,
            PUSH_DETACHED_HEAD,
            "HEAD is not on a branch",
        ),
        PushError::NoUpstream => fixed(
            StatusCode::CONFLICT,
            PUSH_NO_UPSTREAM,
            "this branch has no upstream to push to",
        ),
        PushError::NothingToPush => fixed(
            StatusCode::CONFLICT,
            PUSH_NOTHING_TO_PUSH,
            "the upstream already has every commit",
        ),
        PushError::ProtocolNotAllowed => fixed(
            StatusCode::FORBIDDEN,
            PUSH_PROTOCOL_NOT_ALLOWED,
            "the remote's protocol is not one a push may use",
        ),
        PushError::PlanChanged => fixed(
            StatusCode::CONFLICT,
            PUSH_PLAN_CHANGED,
            "the repository changed since the push was previewed",
        ),
        PushError::Rejected => fixed(
            StatusCode::CONFLICT,
            PUSH_REJECTED,
            "the remote has commits this branch does not",
        ),
        PushError::AuthRequired => fixed(
            StatusCode::CONFLICT,
            PUSH_AUTH_REQUIRED,
            "the remote needs authentication",
        ),
        PushError::Failed(_) => refused(StatusCode::BAD_GATEWAY, PUSH_FAILED, &err),
        PushError::Git(_) => refused(StatusCode::INTERNAL_SERVER_ERROR, PUSH_GIT_FAILED, &err),
    }
}

/// Go `branch.go:62-84` (`refuseBranch`). Two of Go's arms have no counterpart:
/// `branch.workspace_busy` and `branch.jobs_running` come from a cross-process
/// write claim and a job registry this kernel's switch does not hold, so nothing
/// here can say the workspace is otherwise occupied.
fn branch_refusal(err: SwitchError) -> Response {
    match &err {
        SwitchError::NotRepository => refused(StatusCode::CONFLICT, BRANCH_NO_REPOSITORY, &err),
        // Go's bad-name arm is the one refusal carrying a param: the caller has to
        // show the name it was refused rather than a paraphrase of it.
        SwitchError::InvalidName { name } => refuse::refuse_response(
            StatusCode::BAD_REQUEST,
            &Reason::with_detail(BRANCH_BAD_NAME, err.to_string())
                .with_param("name", name.as_str()),
        ),
        SwitchError::Unknown(_) => refused(StatusCode::CONFLICT, BRANCH_UNKNOWN, &err),
        SwitchError::LocalChanges(_) => refused(StatusCode::CONFLICT, BRANCH_LOCAL_CHANGES, &err),
        SwitchError::Busy { .. } => refused(StatusCode::CONFLICT, BRANCH_IN_USE, &err),
        other => refused(
            StatusCode::INTERNAL_SERVER_ERROR,
            BRANCH_SWITCH_FAILED,
            other,
        ),
    }
}

// Go `s.commitPropose` (`commit.go:35-43`): the repository is the query, the body
// is never read, and nothing in the repository changes. A runtime that bound no
// controller has no reader for the index, which is the plain 500 a failed read is.
async fn commit_propose(
    State(target): State<GitTarget>,
    Query(query): Query<RepoQuery>,
) -> Response {
    let Some(ctrl) = target.ctrl.as_ref() else {
        return refusal(Cause::Failed(NO_CONTROLLER.to_owned()));
    };
    match ctrl.propose_commit(&query.repo, None).await {
        Ok(proposal) => write_json(&proposal),
        Err(err) => propose_refusal(err),
    }
}

// Go `s.commitStaged` (`commit.go:45-58`): the message and fingerprint come from
// a set the person confirmed, and the writer re-reads the index before it moves.
async fn commit_staged(State(target): State<GitTarget>, body: Body) -> Response {
    let Ok(raw) = axum::body::to_bytes(body, COMMIT_BODY_BYTES).await else {
        return fixed(StatusCode::BAD_REQUEST, COMMIT_BAD_REQUEST, COMMIT_BODY);
    };
    let Ok(req) = refuse::decode_json::<CommitBody>(&raw) else {
        return fixed(StatusCode::BAD_REQUEST, COMMIT_BAD_REQUEST, COMMIT_BODY);
    };
    wrote(
        tokio::task::spawn_blocking(move || {
            let repo = match resolve(&target, &req.repo) {
                Ok(repo) => repo,
                Err(cause) => return refusal(cause),
            };
            let outcome: CommitOutcome = match reasonix_platform::git::gitcommit::commit(
                &repo,
                &req.message,
                &req.fingerprint,
                req.acknowledge_secrets,
                None,
            ) {
                Ok(outcome) => outcome,
                Err(err) => return commit_refusal(err),
            };
            write_json(&outcome)
        })
        .await,
    )
}

/// Go `refuseCommit` (`commit.go:85-115`): one arm per `gitcommit::WriteError`
/// variant. `UnknownPath` and `NotDiscardable` have no producer here — the writer
/// takes no paths — and the cancel arm is absent because no deadline is passed.
fn commit_refusal(err: WriteError) -> Response {
    match &err {
        WriteError::NoRepository => refused(StatusCode::CONFLICT, COMMIT_NO_REPOSITORY, &err),
        WriteError::NothingStaged => refused(StatusCode::CONFLICT, COMMIT_NOTHING_STAGED, &err),
        WriteError::StagedChanged => refused(StatusCode::CONFLICT, COMMIT_STAGED_CHANGED, &err),
        WriteError::Sensitive { files, content } => refuse::refuse_response(
            StatusCode::CONFLICT,
            &Reason::with_detail(COMMIT_SECRETS_STAGED, err.to_string())
                .with_param("files", files.clone())
                .with_param("content", *content),
        ),
        WriteError::EmptyMessage => refused(StatusCode::BAD_REQUEST, COMMIT_EMPTY_MESSAGE, &err),
        WriteError::MessageInvalid => {
            refused(StatusCode::BAD_REQUEST, COMMIT_MESSAGE_INVALID, &err)
        }
        WriteError::MessageTooLong => refuse::refuse_response(
            StatusCode::PAYLOAD_TOO_LARGE,
            &Reason::with_detail(COMMIT_MESSAGE_TOO_LONG, err.to_string()).with_param(
                "max_bytes",
                reasonix_platform::git::gitcommit::MAX_MESSAGE_BYTES,
            ),
        ),
        WriteError::IdentityMissing => refused(StatusCode::CONFLICT, COMMIT_IDENTITY_MISSING, &err),
        WriteError::CommitFailed(_) => {
            refused(StatusCode::INTERNAL_SERVER_ERROR, COMMIT_FAILED, &err)
        }
        other => refused(StatusCode::INTERNAL_SERVER_ERROR, COMMIT_GIT_FAILED, other),
    }
}

// Go `s.stageChanges` (`commit.go:61-83`): the index moves and 204 is the whole
// answer, so the pane re-reads the listing rather than a body.
async fn stage_changes(State(target): State<GitTarget>, body: Body) -> Response {
    let Ok(req) = refuse::decode_body::<StageBody>(body).await else {
        return fixed(StatusCode::BAD_REQUEST, STAGE_BAD_REQUEST, STAGE_BODY);
    };
    wrote(
        tokio::task::spawn_blocking(move || {
            let repo = match resolve(&target, &req.repo) {
                Ok(repo) => repo,
                Err(cause) => return refusal(cause),
            };
            let index = if req.unstage {
                reasonix_platform::git::gitcommit::unstage(&repo, &req.paths, req.all, None)
            } else {
                reasonix_platform::git::gitcommit::stage(&repo, &req.paths, req.all, None)
            };
            match index {
                Ok(()) => StatusCode::NO_CONTENT.into_response(),
                Err(err) => stage_refusal(err),
            }
        })
        .await,
    )
}

// Go `s.discardChange` (`commit.go:119-148`): the repository is resolved before
// the turn gate, so an unlisted name never reaches the gate.
async fn discard_change(State(target): State<GitTarget>, body: Body) -> Response {
    let Ok(req) = refuse::decode_body::<DiscardBody>(body).await else {
        return fixed(StatusCode::BAD_REQUEST, DISCARD_BAD_REQUEST, DISCARD_BODY);
    };
    wrote(
        tokio::task::spawn_blocking(move || {
            let repo = match resolve(&target, &req.repo) {
                Ok(repo) => repo,
                Err(cause) => return refusal(cause),
            };
            gated(&target, DISCARD_TURN_RUNNING, DISCARD_RUNNING, || {
                match reasonix_platform::git::gitcommit::discard(&repo, &req.path, None) {
                    Ok(()) => StatusCode::NO_CONTENT.into_response(),
                    Err(err) => discard_refusal(err),
                }
            })
        })
        .await,
    )
}

// Go `s.pushPreview` (`git_push.go:16-26`): the plan reaches no remote and writes
// nothing the repository keeps.
async fn push_preview(State(target): State<GitTarget>, Query(query): Query<RepoQuery>) -> Response {
    wrote(
        tokio::task::spawn_blocking(move || {
            if untrusted(&target) {
                return fixed(
                    StatusCode::FORBIDDEN,
                    PUSH_WORKSPACE_UNTRUSTED,
                    WORKSPACE_UNTRUSTED,
                );
            }
            let repo = match resolve(&target, &query.repo) {
                Ok(repo) => repo,
                Err(cause) => return refusal(cause),
            };
            match reasonix_platform::git::gitpush::preview(&repo, None) {
                Ok(plan) => write_json(&plan),
                Err(err) => push_refusal(err),
            }
        })
        .await,
    )
}

// Go `s.push` (`git_push.go:29-44`): the confirmed plan, or nothing goes.
async fn push_branch(State(target): State<GitTarget>, body: Body) -> Response {
    let Ok(req) = refuse::decode_body::<PushBody>(body).await else {
        return fixed(StatusCode::BAD_REQUEST, PUSH_BAD_REQUEST, PUSH_BODY);
    };
    wrote(
        tokio::task::spawn_blocking(move || {
            if untrusted(&target) {
                return fixed(
                    StatusCode::FORBIDDEN,
                    PUSH_WORKSPACE_UNTRUSTED,
                    WORKSPACE_UNTRUSTED,
                );
            }
            let repo = match resolve(&target, &req.repo) {
                Ok(repo) => repo,
                Err(cause) => return refusal(cause),
            };
            match reasonix_platform::git::gitpush::push(&repo, &req.plan, None) {
                Ok(outcome) => write_json(&outcome),
                Err(err) => push_refusal(err),
            }
        })
        .await,
    )
}

// Go `s.gitRepos` (`changes.go:196-219`): the workspace's own repository first,
/// the repositories found below it otherwise, and an empty listing is an empty
/// list rather than a null the pane has to guard.
async fn git_repos(State(target): State<GitTarget>) -> Response {
    wrote(
        tokio::task::spawn_blocking(move || {
            let listing = match listed(&target) {
                Ok(listing) => listing,
                Err(cause) => return refusal(cause),
            };
            let repos = listing
                .repos
                .iter()
                .map(|found| {
                    let (info, _) = identity(&found.repo, None);
                    RepoRow {
                        dir: found.dir.clone(),
                        name: info.name,
                        branch: info.branch,
                        detached: info.detached,
                    }
                })
                .collect();
            write_json(&ReposView {
                repos,
                truncated: listing.truncated,
            })
        })
        .await,
    )
}

/// The listing a repository name resolves against (Go `Controller.GitRepos`): the
/// session's own discovery when there is a controller, the folder's otherwise.
fn listed(target: &GitTarget) -> Outcome<reasonix_platform::git::repos::Listing> {
    match target.ctrl.as_ref() {
        Some(ctrl) => ctrl
            .git_repos()
            .map_err(|err| Cause::ReposFailed(err.to_string())),
        None => reasonix_platform::git::repos::discover(std::path::Path::new(&target.root), None)
            .map_err(|err| Cause::ReposFailed(err.to_string())),
    }
}

// Go `s.gitHistory` (`changes.go:85-108`): the newest commits of every branch,
/// bounded, and a folder that is no repository answers an empty page.
async fn git_history(
    State(target): State<GitTarget>,
    Query(query): Query<HistoryQuery>,
) -> Response {
    let Ok(limit) = bounded(&query.limit) else {
        return fixed(StatusCode::BAD_REQUEST, BAD_VALUE, LIMIT_RANGE);
    };
    wrote(
        tokio::task::spawn_blocking(move || {
            let repo = match resolve(&target, &query.repo) {
                Ok(repo) => repo,
                Err(cause) => return refusal(cause),
            };
            match reasonix_platform::git::history::history(&repo, limit, None) {
                Ok((page, is_repo)) => write_json(&HistoryView {
                    repo: is_repo,
                    commits: page.commits,
                    truncated: page.truncated,
                }),
                Err(err) => refused(StatusCode::INTERNAL_SERVER_ERROR, GIT_HISTORY_FAILED, err),
            }
        })
        .await,
    )
}

/// Go `changes.go:87-93`: an absent limit is the default page, and a number that
/// is not a positive one is refused before anything runs.
fn bounded(raw: &str) -> Result<usize, ()> {
    if raw.is_empty() {
        return Ok(HISTORY_LIMIT);
    }
    match raw.parse::<usize>() {
        Ok(limit) if limit > 0 => Ok(limit),
        _ => Err(()),
    }
}

// Go `s.workspaceSwitchBranch` (`branch.go:39-60`): the switch answers the work
// tree's identity as it now stands, so the pane that asked needs no second read.
async fn workspace_switch_branch(State(target): State<GitTarget>, body: Body) -> Response {
    let Ok(req) = refuse::decode_body::<SwitchBody>(body).await else {
        return fixed(StatusCode::BAD_REQUEST, BRANCH_BAD_REQUEST, BRANCH_BODY);
    };
    wrote(
        tokio::task::spawn_blocking(move || {
            let repo = match resolve(&target, "") {
                Ok(repo) => repo,
                Err(cause) => return refusal(cause),
            };
            gated(&target, BRANCH_TURN_RUNNING, BRANCH_RUNNING, || {
                match reasonix_platform::git::branches::switch_branch(&repo, &req.name, None) {
                    Ok(()) => identity_view(&repo),
                    Err(err) => branch_refusal(err),
                }
            })
        })
        .await,
    )
}

/// The identity Go's `workspaceGitView` writes after a checkout that moved (Go
/// `branch.go:53-58`), counts and all: `absent` has no cause once the switch ran.
fn identity_view(repo: &Repo) -> Response {
    let (info, is_repo) = reasonix_platform::git::summary::summary(repo, None);
    write_json(&WorkspaceGitView {
        repo: is_repo,
        name: info.name,
        branch: info.branch,
        detached: info.detached,
        added: info.added,
        removed: info.removed,
        untracked: info.untracked,
        absent: String::new(),
        detail: String::new(),
    })
}
