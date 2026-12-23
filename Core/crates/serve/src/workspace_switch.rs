//! Repointing a runtime at another folder (`POST /workspace`, Go
//! `workspace.go:70-142` plus the `switchWorkspaceCommit` half at :172-231).
//!
//! The conversation is deliberately not carried: the transcript, the memory
//! index and the skill set belong to the project that produced them, so the
//! outgoing one is persisted to its own directory before the slot is repointed.
//! `isolate` asks for the move to start inside a fresh Git worktree instead of
//! the folder named — the same machine the preparation trio drives, so the
//! commit half here is shared with `workspace_prepare.rs`.
//!
//! The whole check-then-act runs under the pane's bind lock (Go
//! `Server.bindMu`), off the async workers, because it walks git and loads
//! config. A move published by a preparation runs the same commit through that
//! operation's publish gate instead, which is where a cancel loses the race
//! exactly once.

use std::sync::Arc;

use axum::Router;
use axum::extract::{Request, State};
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::post;
use reasonix_config::RootEnv;
use reasonix_platform::worktree::{CreateResult, WorktreeError};
use reasonix_session::controller::Controller;
use reasonix_session::hub::Hub;
use reasonix_session::model::RuntimeId;
use reasonix_session::turns::TurnController;
use serde::Serialize;

use crate::host_grants::HostGrants;
use crate::refuse::{self, Reason};
use crate::router::write_json;
use crate::workspace_list::{
    WorkspaceListContext, WorkspaceListError, add_remembered_workspace, resolve_dir,
};
use crate::workspace_prepare::{PublishGate, Worktrees};
use crate::workspace_source::{WorktreeSelection, active_runtime_work, empty_conversation};

/// Go `busyErr("busy.change_workspace", …)`'s sentence, one spelling for the
/// request arm and the preparation's commit.
pub(crate) const BUSY_MSG: &str =
    "cannot change the workspace while active work or background jobs are running";

/// What one mounted route looks at: the runtime being repointed, the pane's
/// lock, and the roots the managed worktree and the project list resolve
/// through.
#[derive(Clone)]
pub(crate) struct SwitchTarget {
    pub(crate) hub: Arc<Hub>,
    pub(crate) runtime: String,
    pub(crate) root: String,
    pub(crate) grants: HostGrants,
    pub(crate) binding: RootEnv,
    pub(crate) workspaces: WorkspaceListContext,
    pub(crate) worktrees: Arc<Worktrees>,
}

/// The state the commit half needs, taken out of the route target so a
/// preparation's background run can commit through the same path. The binding is
/// deliberately absent: the replacement runtime is built by the hub's own
/// machine, which carries the one binding that launch resolved.
pub(crate) struct SwitchContext {
    pub(crate) hub: Arc<Hub>,
    pub(crate) runtime: String,
    pub(crate) workspaces: WorkspaceListContext,
}

pub(crate) fn switch_routes(target: SwitchTarget) -> Router {
    Router::new()
        .route("/workspace", post(switch_workspace).fallback(wrong_method))
        .with_state(target)
}

async fn wrong_method() -> Response {
    refuse::method_not_allowed()
}

/// Go `workspace`'s request body: the folder to move to, and the isolation
/// request that names the branch to start from.
#[derive(Debug, Default, serde::Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct SwitchBody {
    path: String,
    isolate: bool,
    worktree: Option<WorktreeSelection>,
}

async fn switch_workspace(State(target): State<SwitchTarget>, request: Request) -> Response {
    if !target.grants.at(&request).workspace_switch {
        return grant_refused();
    }
    // Go decodes this body unbounded; the shared 64KiB read is this kernel's
    // shape for every body, and a switch carries one path and two flags.
    let body: SwitchBody = match refuse::read_lenient(request).await {
        Ok(body) => body,
        Err(response) => return response,
    };
    let outcome = tokio::task::spawn_blocking(move || apply(target, body)).await;
    match outcome {
        Ok(response) => response,
        Err(err) => {
            tracing::warn!("serve: workspace switch task ended: {err}");
            refuse::http_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "the workspace could not be changed",
            )
        }
    }
}

/// Go `workspace`'s ladder, every step under the pane's bind lock: busy, the
/// stale isolation request, the create with its rollback, then the commit.
fn apply(target: SwitchTarget, body: SwitchBody) -> Response {
    let pane = target.worktrees.pane(&target.runtime);
    let _bind = pane.bind.lock().unwrap_or_else(|err| err.into_inner());
    let ctrl = target
        .hub
        .turn_controller(RuntimeId(target.runtime.clone()));
    if active_runtime_work(ctrl.as_ref()) {
        return busy();
    }
    if let Some(selection) = &body.worktree {
        let current = ctrl
            .as_ref()
            .map(|ctrl| ctrl.workspace_root())
            .unwrap_or_default();
        // An isolation request that no longer describes this session — no
        // branch, another folder, a conversation already written — is a stale
        // intent, and obeying it would move a runtime nobody asked to isolate.
        if !body.isolate
            || selection.r#ref.trim().is_empty()
            || selection.source_root != current
            || !empty_conversation(ctrl.as_ref())
        {
            return stale();
        }
    }
    let mut dir = body.path.trim().to_owned();
    let mut created: Option<CreateResult> = None;
    if body.isolate {
        let managed = managed_root(&target.binding);
        let repo = repo_for(ctrl.as_ref(), &target.root);
        let ref_ = body
            .worktree
            .as_ref()
            .map(|selection| selection.r#ref.clone())
            .unwrap_or_default();
        // Go bounds the create by the request context, which stops when the
        // client hangs up; this machine takes an outer deadline instead, so a
        // disconnect lets the create finish and publish. Each git call still
        // carries its own cap (HOST-095 records the difference).
        match reasonix_platform::worktree::create_from(&repo, &managed, &ref_, None) {
            Ok(result) => {
                dir = result.workspace_root.clone();
                created = Some(result);
            }
            Err(WorktreeError::SourceUnknown(_)) => return source_missing(),
            Err(err) => {
                return refuse::write_err(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    &refuse::RefuseError::Plain(err.to_string()),
                );
            }
        }
        // Go carries the draft attachments the selection names at this point.
        // This kernel has no draft-attachment store to carry from: the
        // attachments family is unmounted and nothing writes the project's
        // attachment folder, so the field is read, replayed, and not copied.
    }
    let context = SwitchContext {
        hub: target.hub.clone(),
        runtime: target.runtime.clone(),
        workspaces: target.workspaces.clone(),
    };
    let dir = match resolve_dir(&dir) {
        Ok(dir) => dir,
        Err(response) => return release(&target, created, response),
    };
    match commit(&context, &dir, &PublishGate::Direct) {
        Ok(()) => write_json(&Switched {
            workspace_root: dir,
        }),
        Err(failure) => release(&target, created, failure.response()),
    }
}

/// Go's deferred `DiscardUnpublished(WithoutCancel(ctx), …)` for a switch that
/// never published: the worktree a request made and did not hand over is
/// removed, and a rollback that itself fails only logs, because the directory
/// is retained rather than risk deleting what a person put in it.
fn release(target: &SwitchTarget, created: Option<CreateResult>, response: Response) -> Response {
    let Some(result) = created else {
        return response;
    };
    let repo = repo_for(
        target
            .hub
            .turn_controller(RuntimeId(target.runtime.clone()))
            .as_ref(),
        &result.source_root,
    );
    if let Err(err) = reasonix_platform::worktree::discard_unpublished(
        &repo,
        &managed_root(&target.binding),
        &result,
        None,
    ) {
        tracing::warn!(
            "serve: retain unpublished worktree after rollback failure: {} ({err})",
            result.workspace_root
        );
    }
    response
}

/// Go `switchWorkspaceCommit`: rebuild the runtime on `dir` and publish it. The
/// outgoing conversation keeps serving until the replacement is fully built, so
/// a failure leaves the session untouched.
pub(crate) fn commit(
    context: &SwitchContext,
    dir: &str,
    gate: &PublishGate,
) -> Result<(), SwitchFailure> {
    let ctrl = context
        .hub
        .turn_controller(RuntimeId(context.runtime.clone()));
    if active_runtime_work(ctrl.as_ref()) {
        return Err(SwitchFailure::Busy);
    }
    // Go checks the context at the head of the publish block; the gate owns that
    // check here because a preparation's stop is decided under its own lock, and
    // this kernel's request path binds nothing to the connection.
    gate.run(|| {
        add_remembered_workspace(&context.workspaces, dir).map_err(SwitchFailure::List)?;
        context
            .hub
            .switch_runtime_root(&context.runtime, dir)
            .map_err(|err| SwitchFailure::Build(format!("open {dir}: {err}")))?;
        Ok(())
    })?;
    // Go moves the title cache and rebinds the session lease after publishing.
    // This build's title machine keys rows by (directory, name) rather than by
    // one cache per server, so the move carries itself, and there is no on-disk
    // session lease to rebind: repointing the slot releases the outgoing
    // transcript and claims the incoming one, as `close_runtime` documents.
    Ok(())
}

/// How the operation driving a switch stops the publish, when it can (Go's
/// `commit func(func() error) error`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Stop {
    /// Go's `context.Canceled`: someone asked this outcome to stop.
    Cancelled,
    /// Go's `context.DeadlineExceeded`: the operation ran past its window.
    Expired,
}

impl Stop {
    /// Go's own sentences are its context sentinel texts; these are this
    /// kernel's, carried on a status `detail` nobody matches against.
    pub(crate) fn sentence(self) -> &'static str {
        match self {
            Stop::Cancelled => "the preparation was cancelled",
            Stop::Expired => "the preparation ran past its ten-minute window",
        }
    }
}

/// Where a commit stopped, with the answer it earns.
pub(crate) enum SwitchFailure {
    /// Active work appeared between the request and the publish.
    Busy,
    /// The remembered-project list refused the new folder.
    List(WorkspaceListError),
    /// The replacement runtime could not be built (Go's `open %s: %w`).
    Build(String),
    /// The operation driving the publish stopped first. A gate that runs the
    /// block directly cannot produce this: only a preparation can be cancelled.
    Stopped(Stop),
}

impl SwitchFailure {
    pub(crate) fn response(self) -> Response {
        match self {
            SwitchFailure::Busy => busy(),
            SwitchFailure::Stopped(stop) => refuse::write_err(
                StatusCode::CONFLICT,
                &refuse::RefuseError::Plain(stop.sentence().to_owned()),
            ),
            SwitchFailure::List(err) => match err.refusal() {
                Some((status, reason)) => refuse::refuse_response(status, &reason),
                None => refuse::write_err(
                    StatusCode::CONFLICT,
                    &refuse::RefuseError::Plain(err.to_string()),
                ),
            },
            SwitchFailure::Build(message) => {
                refuse::write_err(StatusCode::CONFLICT, &refuse::RefuseError::Plain(message))
            }
        }
    }

    /// The same stop as an operation's detail sentence: a preparation reports
    /// its outcome through its status, not through an HTTP envelope.
    pub(crate) fn detail(&self) -> String {
        match self {
            SwitchFailure::Busy => BUSY_MSG.to_owned(),
            SwitchFailure::Stopped(stop) => stop.sentence().to_owned(),
            SwitchFailure::List(err) => err.to_string(),
            SwitchFailure::Build(message) => message.clone(),
        }
    }
}

/// Go `workspaceRepo(ctl())`: the repository the session was opened on, falling
/// back to the folder itself, which a probe answers as unavailable.
pub(crate) fn repo_for(
    ctrl: Option<&Arc<TurnController>>,
    root: &str,
) -> reasonix_platform::git::Repo {
    ctrl.and_then(|ctrl| ctrl.git_repo("").ok())
        .unwrap_or_else(|| reasonix_platform::git::Repo {
            dir: root.to_owned(),
            ..Default::default()
        })
}

/// `config.DeliveryWorktreeDir()` through this build's binding.
pub(crate) fn managed_root(binding: &RootEnv) -> String {
    binding
        .delivery_worktree_dir()
        .to_string_lossy()
        .into_owned()
}

#[derive(Serialize)]
struct Switched {
    #[serde(rename = "workspaceRoot")]
    workspace_root: String,
}

fn grant_refused() -> Response {
    refuse::refuse_response(
        StatusCode::FORBIDDEN,
        &Reason::new(
            refuse::WORKSPACE_CHANGING_DISABLED,
            "this server may not change its workspace",
        ),
    )
}

fn busy() -> Response {
    refuse::refuse_response(
        StatusCode::CONFLICT,
        &Reason::new(refuse::BUSY_CHANGE_WORKSPACE, BUSY_MSG),
    )
}

fn stale() -> Response {
    refuse::refuse_response(
        StatusCode::CONFLICT,
        &Reason::new(
            refuse::WORKTREE_STALE,
            "start a new session in the source workspace before creating a worktree",
        ),
    )
}

fn source_missing() -> Response {
    refuse::refuse_response(
        StatusCode::CONFLICT,
        &Reason::new(
            refuse::WORKTREE_SOURCE_MISSING,
            "the source branch is no longer available; choose another branch",
        ),
    )
}
