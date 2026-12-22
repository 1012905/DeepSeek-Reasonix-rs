//! Workspace roots (`GET /workspace/roots`, `POST /workspace/roots`,
//! `POST /workspace/roots/remove`, Go serve/workspace_roots.go over
//! control/workspace_roots.go).
//!
//! The trio is mounted from [`crate::router::runtime_routes`] beside the trust
//! routes: each route reads its own runtime's workspace root, so a pane's
//! prefix can never decide another runtime's folders. The widening POST is
//! grant-gated (`crate::host_grants`, `providerEdit`) before it reaches the
//! handler; withdrawing narrows and stays open.
//!
//! This build has no in-place rebuild machine (HOST-086's persist-only
//! ruling): the vetted root is persisted and the answer is rendered from the
//! saved grant, so the next read can never contradict the save. `pending`
//! stays absent because nothing is rebuilt; the rebuild machine is the ledger
//! row's open half.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::Router;
use axum::extract::{Request, State};
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::{get, post};
use reasonix_config::RootEnv;
use reasonix_config::project_grants::{ProjectGrantStore, ProjectGrantsError};
use reasonix_config::root_load::{LoadForRootOptions, load_for_root};
use reasonix_config::workspace_roots::{self, WorkspaceRootError};
use reasonix_config::{same_path, vetted_extra_roots};
use reasonix_session::turns::TurnController;
use serde::{Deserialize, Serialize};

use crate::refuse::{self, Reason};
use crate::router::write_json;

const PATH_REQUIRED: &str = "path is required";
pub(crate) const BUSY_MSG: &str = "finish the current work before changing the workspace folders";
pub(crate) const REBUILD_UNAVAILABLE_MSG: &str = "no current model to rebuild";
pub(crate) const UNAVAILABLE_READ: &str = "workspace folders could not be read";
pub(crate) const UNAVAILABLE_UPDATE: &str = "workspace folders could not be updated";
pub(crate) const REFUSED_MSG: &str = "this folder cannot be added";

/// Go `http.MaxBytesReader(w, r.Body, 8<<10)` (workspace_roots.go:100).
const ROOTS_BODY_LIMIT: usize = 8 << 10;

/// Where one mounted route looks: the grant record's home, the runtime's
/// workspace folder, and the turn loop whose active work the edit waits for.
#[derive(Clone)]
pub(crate) struct RootsTarget {
    pub(crate) home: PathBuf,
    pub(crate) root: String,
    pub(crate) ctrl: Option<Arc<TurnController>>,
}

pub(crate) fn roots_routes(
    home: PathBuf,
    root: String,
    ctrl: Option<Arc<TurnController>>,
) -> Router {
    Router::new()
        .route(
            "/workspace/roots",
            get(read_roots).post(add_root).fallback(wrong_method),
        )
        .route(
            "/workspace/roots/remove",
            post(remove_root).fallback(wrong_method),
        )
        .with_state(RootsTarget { home, root, ctrl })
}

async fn wrong_method() -> Response {
    refuse::method_not_allowed()
}

/// The wire face of `workspaceRootsView` (serve/workspace_roots.go:17-24): the
/// primary folder, the granted extras, and the panes that could not take the
/// change now.
#[derive(Debug, Serialize)]
pub(crate) struct WorkspaceRootsView {
    primary: String,
    extra: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pending: Option<u32>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct RootsBody {
    path: String,
}

async fn read_roots(State(target): State<RootsTarget>) -> Response {
    if target.root.trim().is_empty() {
        return write_json(&view(target.root, Vec::new()));
    }
    let store = ProjectGrantStore::new(&target.home);
    let root = target.root.clone();
    match tokio::task::spawn_blocking(move || store.grant(&root)).await {
        Ok(Ok(grant)) => write_json(&view(target.root, absolute_entries(&grant.allow_write))),
        Ok(Err(err)) => {
            tracing::warn!("serve: workspace roots read failed: {err}");
            unavailable_read()
        }
        Err(err) => {
            tracing::warn!("serve: workspace roots read task ended: {err}");
            unavailable_read()
        }
    }
}

async fn add_root(State(target): State<RootsTarget>, request: Request) -> Response {
    edit_roots(target, request, true).await
}

async fn remove_root(State(target): State<RootsTarget>, request: Request) -> Response {
    edit_roots(target, request, false).await
}

/// Go `editWorkspaceRoots` (workspace_roots.go:96-133): decode, the busy and
/// rebuild guards, then the vet-and-persist apply. The widening POST's 403 is
/// the grant gate's, not this handler's.
async fn edit_roots(target: RootsTarget, request: Request, widen: bool) -> Response {
    let body: RootsBody = match refuse::read_lenient_bounded(request, ROOTS_BODY_LIMIT).await {
        Ok(body) => body,
        Err(response) => return response,
    };
    if body.path.trim().is_empty() {
        return path_required();
    }
    let busy = target
        .ctrl
        .as_ref()
        .map(|ctrl| ctrl.running() || ctrl.pending_prompt())
        .unwrap_or(false);
    if busy {
        return busy_response();
    }
    let model = target
        .ctrl
        .as_ref()
        .map(|ctrl| ctrl.model_ref())
        .unwrap_or_default();
    if model.trim().is_empty() {
        return rebuild_unavailable();
    }
    let outcome = tokio::task::spawn_blocking(move || apply_edit(&target, &body.path, widen)).await;
    match outcome {
        Ok(Ok(view)) => write_json(&view),
        Ok(Err(EditFailure::Refusal(err))) => refused(err),
        Ok(Err(EditFailure::Unavailable)) => unavailable_update(),
        Ok(Err(EditFailure::Other(msg))) => {
            tracing::warn!("serve: workspace roots edit failed: {msg}");
            write_failed(&msg)
        }
        Err(err) => {
            tracing::warn!("serve: workspace roots edit task ended: {err}");
            write_failed(UNAVAILABLE_UPDATE)
        }
    }
}

/// The control layer's half (control/workspace_roots.go AddWorkspaceRoot /
/// RemoveWorkspaceRoot) against this build's grant store. The answer is
/// rendered from the grant as saved.
fn apply_edit(
    target: &RootsTarget,
    path: &str,
    widen: bool,
) -> Result<WorkspaceRootsView, EditFailure> {
    let primary = target.root.trim().to_owned();
    let store = ProjectGrantStore::new(&target.home);
    if widen {
        if primary.is_empty() {
            return Err(EditFailure::Unavailable);
        }
        let grant = store.grant(&primary).map_err(classify)?;
        let binding = RootEnv::process();
        let config = load_for_root(
            &binding,
            Path::new(&primary),
            LoadForRootOptions {
                with_project: true,
                migrate_on_disk: false,
            },
        );
        let loaded = vetted_extra_roots(&config, &binding, &primary, &grant.allow_write);
        let resolved =
            workspace_roots::vet_extra_root(&config, &binding, &primary, path, &loaded.vetted)
                .map_err(EditFailure::Refusal)?;
        store
            .update(&primary, |mut grant| {
                if !grant.allow_write.contains(&resolved) {
                    grant.allow_write.push(resolved);
                }
                grant
            })
            .map_err(classify)?;
    } else {
        if primary.is_empty() || path.trim().is_empty() {
            return Err(EditFailure::Unavailable);
        }
        let resolved = resolved_or_self(path);
        store
            .update(&primary, |mut grant| {
                grant.allow_write.retain(|saved| {
                    !same_path(Path::new(saved), Path::new(path))
                        && !same_path(Path::new(saved), Path::new(&resolved))
                });
                grant
            })
            .map_err(classify)?;
    }
    let grant = store.grant(&primary).map_err(classify)?;
    Ok(view(primary, absolute_entries(&grant.allow_write)))
}

enum EditFailure {
    Refusal(WorkspaceRootError),
    Unavailable,
    Other(String),
}

fn classify(err: ProjectGrantsError) -> EditFailure {
    if err.is_unavailable() {
        EditFailure::Unavailable
    } else {
        EditFailure::Other(err.to_string())
    }
}

/// Go `resolvedOrSelf` (control/workspace_roots.go:107-112).
fn resolved_or_self(path: &str) -> String {
    match std::fs::canonicalize(path) {
        Ok(real) => real.to_string_lossy().into_owned(),
        Err(_) => reasonix_config::paths::clean_path(Path::new(path))
            .to_string_lossy()
            .into_owned(),
    }
}

/// Go `WorkspaceRoots` keeps only the absolute entries (control
/// workspace_roots.go:40-44).
pub(crate) fn absolute_entries(allow_write: &[String]) -> Vec<String> {
    allow_write
        .iter()
        .filter(|entry| Path::new(entry).is_absolute())
        .cloned()
        .collect()
}

fn view(primary: String, extra: Vec<String>) -> WorkspaceRootsView {
    WorkspaceRootsView {
        primary,
        extra,
        pending: None,
    }
}

fn path_required() -> Response {
    refuse::refuse_response(
        StatusCode::BAD_REQUEST,
        &Reason::new(refuse::WORKSPACE_ROOTS_PATH_REQUIRED, PATH_REQUIRED),
    )
}

fn busy_response() -> Response {
    refuse::refuse_response(
        StatusCode::CONFLICT,
        &Reason::new(refuse::WORKSPACE_ROOTS_BUSY, BUSY_MSG),
    )
}

fn rebuild_unavailable() -> Response {
    refuse::refuse_response(
        StatusCode::CONFLICT,
        &Reason::new(
            refuse::WORKSPACE_ROOTS_REBUILD_UNAVAILABLE,
            REBUILD_UNAVAILABLE_MSG,
        ),
    )
}

fn refused(err: WorkspaceRootError) -> Response {
    refuse::refuse_response(
        StatusCode::BAD_REQUEST,
        &Reason::new(err.code.as_str(), REFUSED_MSG),
    )
}

fn unavailable_read() -> Response {
    refuse::refuse_response(
        StatusCode::CONFLICT,
        &Reason::new(refuse::PROJECT_GRANTS_UNAVAILABLE, UNAVAILABLE_READ),
    )
}

fn unavailable_update() -> Response {
    refuse::refuse_response(
        StatusCode::CONFLICT,
        &Reason::new(refuse::PROJECT_GRANTS_UNAVAILABLE, UNAVAILABLE_UPDATE),
    )
}

fn write_failed(message: &str) -> Response {
    refuse::http_error(StatusCode::INTERNAL_SERVER_ERROR, message)
}
