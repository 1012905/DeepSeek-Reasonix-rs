//! The `/studio/versions`, `/studio/update-mode` and `/update/*` handlers,
//! mounted onto the hub router when the host declared an install to update.

use axum::Router;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use serde::Deserialize;
use serde::Serialize;

use crate::refuse::{Reason, refuse_response};
use crate::router::{RouterState, write_json};
use crate::updater::mode::{self, ModeError};
use crate::updater::pin::VersionHold;
use crate::updater::{
    CancelError, InstallStartError, NotesError, RestartError, Updater, Withdrawal,
};

/// Coded refusals shared with the frontend's failure copy.
const CODE_INSTALL_RUNNING: &str = "update.install_running";
const CODE_INSTALL_REJECTED: &str = "update.install_rejected";
const CODE_NO_PACKAGE: &str = "update.no_package";
const CODE_NOTHING_TO_CANCEL: &str = "update.nothing_to_cancel";
const CODE_NOTHING_READY: &str = "update.nothing_ready";
/// Work running here ends with the restart, so the move is refused until the
/// shell shows the person how much. Go `codeRestartBusy`, `update.go:144`.
const CODE_RESTART_BUSY: &str = "update.restart_busy";
const CODE_INSTALLER_FAILED: &str = "update.installer_failed";
const CODE_CATALOG_UNREACHABLE: &str = "update.catalog_unreachable";
const CODE_PIN_REJECTED: &str = "studio.pin_rejected";
const CODE_MODE_INVALID: &str = "studio.update_mode_invalid";
const CODE_MODE_SAVE_FAILED: &str = "studio.update_mode_save_failed";
/// The account both writers give when no user config path resolved: one sentence
/// for one condition, so the two refusals cannot drift.
const NO_WRITABLE_CONFIG: &str = "no writable user config resolved for this kernel";
/// Produced by the index read the install resolves through, refused here so a
/// pulled release never starts a download.
const CODE_WITHDRAWN: &str = crate::updater::CODE_WITHDRAWN;
/// The same read failing. Distinct identity, distinct status: one refusal says
/// the publisher took the release back, the other says this machine could not
/// tell, and only the first is a reason to stop trying.
const CODE_WITHDRAWAL_UNCONFIRMED: &str = crate::updater::CODE_WITHDRAWAL_UNCONFIRMED;

/// Mounts the update family onto the hub state. The router merges it only
/// when an updater is wired.
pub(crate) fn updater_routes() -> Router<RouterState> {
    Router::new()
        .route("/studio/versions", get(read_versions))
        .route("/studio/versions/{version}/notes", get(read_notes))
        .route(
            "/studio/pin",
            post(hold_version).fallback(method_not_allowed),
        )
        .route("/studio/update-mode", get(read_mode))
        .route(
            "/studio/update-mode",
            post(save_mode).fallback(method_not_allowed),
        )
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

/// The release to hold this machine on. `version` is required: an empty string
/// is the value that releases the hold, so a body that never named one cannot
/// be read as that choice.
#[derive(Deserialize)]
struct PinBody {
    version: String,
}

#[derive(Deserialize)]
struct CancelBody {
    version: String,
}

/// The mode to record. A body that named none is the empty mode, which the
/// config refuses rather than stores (Go `saveUpdateMode` decodes into a zero
/// value and answers `studio.update_mode_invalid`).
#[derive(Deserialize)]
struct ModeBody {
    #[serde(default)]
    mode: String,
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
    // Read per call, never cached: the hold is what the panel is about, so a
    // stale copy of it would answer the question the panel asks with yesterday's
    // answer.
    write_json(&updater.versions_hub(&state.appearance.held()).await)
}

/// Holds this machine on a release, or releases the hold when the body names an
/// empty one. No check that the release exists or parses runs here — a hold is a
/// statement about a build the person wants, and the catalog may not have it yet.
async fn hold_version(
    State(state): State<RouterState>,
    request: axum::extract::Request,
) -> Response {
    if updater_of(&state).is_none() {
        return missing_updater();
    }
    let body = match crate::refuse::decode_body::<PinBody>(request.into_body()).await {
        Ok(body) => body,
        Err(err) => {
            return refuse_response(
                StatusCode::BAD_REQUEST,
                &Reason::with_detail(CODE_PIN_REJECTED, err.to_string()),
            );
        }
    };
    // The hold's one writer, which is also the one an install moves the hold
    // through: the same config target under the same lock.
    match state.appearance.set_held(&body.version) {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(error) => pin_refusal(&error),
    }
}

/// One code for "the hold did not land", the identity the shell has a sentence
/// for, with the status and the account of whoever refused: a file that needs
/// repairing and a file that would not open are not the same news.
fn pin_refusal(error: &reasonix_config::SaveError) -> Response {
    use reasonix_config::SaveError;
    let (status, detail) = match error {
        SaveError::LoadedFromUnparsed { message, .. } => (StatusCode::CONFLICT, message.clone()),
        SaveError::EmptyPath => (StatusCode::NOT_IMPLEMENTED, NO_WRITABLE_CONFIG.to_owned()),
        other => (StatusCode::INTERNAL_SERVER_ERROR, other.to_string()),
    };
    refuse_response(status, &Reason::with_detail(CODE_PIN_REJECTED, detail))
}

/// The mode answer (`port/version.ts` reads `.mode` as its `UpdateMode`).
#[derive(Serialize)]
struct ModeAnswer {
    mode: &'static str,
}

/// What this machine does about a newer release on its own. The answer is the
/// user's file alone: no catalog read stands between the window and the mode it
/// is about to act on.
async fn read_mode(State(state): State<RouterState>) -> Response {
    if updater_of(&state).is_none() {
        return missing_updater();
    }
    let (path, _) = state.appearance.config_target();
    write_json(&ModeAnswer {
        mode: mode::read(path),
    })
}

/// Records the mode the window chose and answers what the file reads now, so the
/// caller sees the stored value rather than the one it sent. The write holds the
/// same lock every other user-config patch takes, because they patch one file.
async fn save_mode(State(state): State<RouterState>, request: axum::extract::Request) -> Response {
    if updater_of(&state).is_none() {
        return missing_updater();
    }
    let body = match crate::refuse::decode_body::<ModeBody>(request.into_body()).await {
        Ok(body) => body,
        Err(_) => return crate::refuse::bad_body(),
    };
    let (path, binding) = state.appearance.config_target();
    let _guard = state.appearance.write_lock();
    match mode::write(path, binding, &body.mode) {
        Ok(()) => write_json(&ModeAnswer {
            mode: mode::read(path),
        }),
        Err(error) => mode_refusal(&error),
    }
}

/// A mode that did not land answers apart by whose failure it is: the caller's (a
/// mode this build does not offer, so no detail the shell has a place for), the
/// file's (needs repair, named), and this machine's (no target, would not write).
fn mode_refusal(error: &ModeError) -> Response {
    match error {
        ModeError::Invalid(account) => refuse_response(
            StatusCode::BAD_REQUEST,
            &Reason::new(CODE_MODE_INVALID, account.clone()),
        ),
        ModeError::Save(reasonix_config::SaveError::LoadedFromUnparsed { path, message }) => {
            refuse_response(
                StatusCode::CONFLICT,
                &Reason::unparsed_config(path, message),
            )
        }
        ModeError::Save(reasonix_config::SaveError::EmptyPath) => refuse_response(
            StatusCode::NOT_IMPLEMENTED,
            &Reason::with_detail(CODE_MODE_SAVE_FAILED, NO_WRITABLE_CONFIG),
        ),
        ModeError::Save(other) => refuse_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            &Reason::with_detail(CODE_MODE_SAVE_FAILED, other.to_string()),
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
    if let Some(refusal) =
        withdrawal_refusal(&body.version, &updater.withdrawal_gate(&body.version).await)
    {
        return refusal;
    }
    // The move is handed the hold's writer at the request that starts it: the
    // handler owns the appearance runtime, the background pipeline does not.
    match updater.start_install(&body.version, rollback, state.appearance.clone()) {
        Ok(()) => StatusCode::ACCEPTED.into_response(),
        Err(err) => install_refusal(err),
    }
}

/// The answers the index read gives about a named release, as the refusals they
/// are. Only `Clear` lets the move start.
///
/// A confirmed withdrawal is 409: the request names a real release and this machine
/// refuses to be moved onto it, and no retry changes that. An unconfirmed one is
/// 503: nothing was learned about the release, only about this machine's read of the
/// channel, so the move waits for a working read instead of being refused for a
/// publisher's decision nobody heard. Both identities are refused again inside the
/// pipeline, so neither can be raced past.
pub(super) fn withdrawal_refusal(target: &str, gate: &Withdrawal) -> Option<Response> {
    match gate {
        Withdrawal::Clear => None,
        Withdrawal::Withdrawn(gone) => {
            let detail = match gone.reason.trim() {
                "" => format!("release {} was withdrawn", gone.entry.version),
                reason => format!("release {} was withdrawn: {reason}", gone.entry.version),
            };
            Some(refuse_response(
                StatusCode::CONFLICT,
                &Reason::new(CODE_WITHDRAWN, detail),
            ))
        }
        Withdrawal::Unconfirmed(cause) => Some(refuse_response(
            StatusCode::SERVICE_UNAVAILABLE,
            &Reason::with_detail(
                CODE_WITHDRAWAL_UNCONFIRMED,
                format!(
                    "release {target} could not be checked against the published index: {cause}"
                ),
            ),
        )),
    }
}

/// One mapping from a refused start to its envelope: the identity and the status
/// stay with the reason the updater gave, and the account rides as the detail the
/// shell's sentence interpolates.
fn install_refusal(err: InstallStartError) -> Response {
    match err {
        InstallStartError::Running => refuse_response(
            StatusCode::CONFLICT,
            &Reason::new(CODE_INSTALL_RUNNING, "a version change is already running"),
        ),
        InstallStartError::Rejected(detail) => refuse_response(
            StatusCode::BAD_REQUEST,
            &Reason::with_detail(CODE_INSTALL_REJECTED, detail),
        ),
        InstallStartError::NoPackage => refuse_response(
            StatusCode::BAD_REQUEST,
            &Reason::new(CODE_NO_PACKAGE, "no package is published for this platform"),
        ),
        InstallStartError::CatalogUnreachable(detail) => refuse_response(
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
    // The census is the hub's: a restart ends every local pane's work, not only
    // the one that asked, and a remote pane's survives on its own kernel.
    let running_work = crate::processes::hub_running_work(&state.hub);
    match updater.commit_restart(&body.version, body.force.unwrap_or(false), running_work) {
        Ok(()) => StatusCode::ACCEPTED.into_response(),
        Err(RestartError::Busy(n)) => refuse_response(
            StatusCode::CONFLICT,
            &Reason::new(
                CODE_RESTART_BUSY,
                "work is running and would end with the restart",
            )
            .with_param("n", n),
        ),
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

#[cfg(test)]
#[path = "routes_tests.rs"]
mod tests;
