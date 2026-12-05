//! The `/studio/versions` and `/update/*` handlers, mounted onto the hub
//! router when the host declared an install to update.

use axum::Router;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use serde::Deserialize;

use crate::refuse::{Reason, refuse_response};
use crate::router::{RouterState, write_json};
use crate::updater::{CancelError, InstallStartError, NotesError, RestartError, Updater};

/// Coded refusals shared with the frontend's failure copy.
const CODE_INSTALL_RUNNING: &str = "update.install_running";
const CODE_INSTALL_REJECTED: &str = "update.install_rejected";
const CODE_NO_PACKAGE: &str = "update.no_package";
const CODE_NOTHING_TO_CANCEL: &str = "update.nothing_to_cancel";
const CODE_NOTHING_READY: &str = "update.nothing_ready";
const CODE_INSTALLER_FAILED: &str = "update.installer_failed";
const CODE_CATALOG_UNREACHABLE: &str = "update.catalog_unreachable";

/// Mounts the update family onto the hub state. The router merges it only
/// when an updater is wired.
pub(crate) fn updater_routes() -> Router<RouterState> {
    Router::new()
        .route("/studio/versions", get(read_versions))
        .route("/studio/versions/{version}/notes", get(read_notes))
        .route(
            "/update/install",
            post(start_install).fallback(method_not_allowed),
        )
        .route("/update/install", get(read_progress))
        .route("/update/cancel", post(cancel_install))
        .route("/update/restart", post(commit_restart))
        .route("/update/health", post(health))
}

fn updater_of(state: &RouterState) -> Option<std::sync::Arc<Updater>> {
    state.updater.clone()
}

fn missing_updater() -> Response {
    refuse_response(
        StatusCode::NOT_FOUND,
        &Reason::new("studio.no_install", "this build has no install to update"),
    )
}

#[derive(Deserialize)]
struct InstallBody {
    version: String,
    #[serde(default)]
    rollback: Option<bool>,
}

#[derive(Deserialize)]
struct CancelBody {
    version: String,
}

#[derive(Deserialize)]
struct RestartBody {
    version: String,
    #[serde(default)]
    force: Option<bool>,
}

async fn read_versions(State(state): State<RouterState>) -> Response {
    let Some(updater) = updater_of(&state) else {
        return missing_updater();
    };
    match updater.versions_hub().await {
        Ok(hub) => write_json(&hub),
        Err(err) => refuse_response(
            StatusCode::BAD_GATEWAY,
            &Reason::new(CODE_CATALOG_UNREACHABLE, err.to_string()),
        ),
    }
}

async fn read_notes(State(state): State<RouterState>, Path(version): Path<String>) -> Response {
    let Some(updater) = updater_of(&state) else {
        return missing_updater();
    };
    match updater.read_notes(&version, false).await {
        Ok(notes) => write_json(&notes),
        Err(NotesError::BadVersion) => refuse_response(
            StatusCode::BAD_REQUEST,
            &Reason::new(
                "studio.notes_bad_version",
                "that is not a published version",
            ),
        ),
        Err(NotesError::Absent) => refuse_response(
            StatusCode::NOT_FOUND,
            &Reason::new("studio.notes_absent", "this version has no published notes"),
        ),
        Err(NotesError::Unreachable(err)) => refuse_response(
            StatusCode::BAD_GATEWAY,
            &Reason::new("studio.notes_unreachable", err.to_string()),
        ),
    }
}

async fn start_install(
    State(state): State<RouterState>,
    request: axum::extract::Request,
) -> Response {
    let Some(updater) = updater_of(&state) else {
        return missing_updater();
    };
    let body = match crate::refuse::decode_body::<InstallBody>(request.into_body()).await {
        Ok(body) => body,
        Err(_) => return crate::refuse::bad_body(),
    };
    let rollback = body.rollback.unwrap_or(false);
    match updater.start_install(&body.version, rollback) {
        Ok(()) => StatusCode::ACCEPTED.into_response(),
        Err(InstallStartError::Running) => refuse_response(
            StatusCode::CONFLICT,
            &Reason::new(CODE_INSTALL_RUNNING, "a version change is already running"),
        ),
        Err(InstallStartError::Rejected(detail)) => refuse_response(
            StatusCode::BAD_REQUEST,
            &Reason::new(CODE_INSTALL_REJECTED, detail),
        ),
        Err(InstallStartError::NoPackage) => refuse_response(
            StatusCode::BAD_REQUEST,
            &Reason::new(CODE_NO_PACKAGE, "no package is published for this platform"),
        ),
        Err(InstallStartError::CatalogUnreachable(detail)) => refuse_response(
            StatusCode::BAD_GATEWAY,
            &Reason::new(CODE_CATALOG_UNREACHABLE, detail),
        ),
    }
}

async fn read_progress(State(state): State<RouterState>) -> Response {
    let Some(updater) = updater_of(&state) else {
        return missing_updater();
    };
    write_json(&updater.progress())
}

async fn cancel_install(
    State(state): State<RouterState>,
    request: axum::extract::Request,
) -> Response {
    let Some(updater) = updater_of(&state) else {
        return missing_updater();
    };
    let body = match crate::refuse::decode_body::<CancelBody>(request.into_body()).await {
        Ok(body) => body,
        Err(_) => return crate::refuse::bad_body(),
    };
    match updater.cancel_install(&body.version) {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(CancelError::NothingToCancel) => refuse_response(
            StatusCode::CONFLICT,
            &Reason::new(
                CODE_NOTHING_TO_CANCEL,
                "no download is running for that version",
            ),
        ),
    }
}

async fn commit_restart(
    State(state): State<RouterState>,
    request: axum::extract::Request,
) -> Response {
    let Some(updater) = updater_of(&state) else {
        return missing_updater();
    };
    let body = match crate::refuse::decode_body::<RestartBody>(request.into_body()).await {
        Ok(body) => body,
        Err(_) => return crate::refuse::bad_body(),
    };
    match updater.commit_restart(&body.version, body.force.unwrap_or(false)) {
        Ok(()) => StatusCode::ACCEPTED.into_response(),
        Err(RestartError::NothingReady) => refuse_response(
            StatusCode::CONFLICT,
            &Reason::new(
                CODE_NOTHING_READY,
                "no downloaded version is waiting to restart into",
            ),
        ),
        Err(RestartError::InstallerFailed(detail)) => refuse_response(
            StatusCode::BAD_REQUEST,
            &Reason::new(CODE_INSTALLER_FAILED, detail),
        ),
    }
}

async fn health(State(state): State<RouterState>) -> Response {
    let Some(updater) = updater_of(&state) else {
        return missing_updater();
    };
    write_json(&updater.health())
}

async fn method_not_allowed() -> Response {
    crate::refuse::method_not_allowed()
}
