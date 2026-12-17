//! The six session-tree write routes the desktop window drives (Go
//! `hub_tree.go::pinSession`/`archiveSession`/`syncPins`/`removeSession`/
//! `exportSession`, `hub_viewed.go::markSessionViewed`).
//!
//! Confinement is the hub seam's job: it trims, absolutises, checks the
//! transcript name and keeps only a conversation this kernel lists. This
//! module maps the refusal it gets back onto one code each and nothing more.
//!
//! Every flag verb answers 204 with no body — `port/hub.ts` posts them as
//! `post<void>` — so a success carries its meaning in the sidecar the seam
//! wrote, not in a payload. Only the export answers 200, with the
//! `{name, content}` the shell's save dialog is handed.

use axum::extract::{Request, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde::Deserialize;

use reasonix_session::model::SessionTreeRefusal;

use crate::refuse::{
    Reason, RefuseError, SESSION_BAD_PATH, SESSION_HELD_BY, SESSION_OUTSIDE_WORKSPACE,
    SESSION_RUNNING, SESSION_STILL_WRITING, read_lenient, read_lenient_bounded, refuse_response,
    write_err,
};
use crate::router::RouterState;

/// Go bounds the pin replay at 1 MiB (`http.MaxBytesReader`, hub_tree.go:241),
/// wider than the common cap because a long-held window lists every pin.
const PINS_BODY_LIMIT: usize = 1 << 20;

/// `POST /tree/sessions/pin` and `/archive` share the shape: one transcript
/// and the flag to set it to.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct FlagBody {
    path: String,
    pinned: bool,
    archived: bool,
}

/// `POST /tree/sessions/viewed` and `/export`: one transcript, no flag.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct ViewedBody {
    path: String,
}

/// `POST /tree/sessions/pins`.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct PinsBody {
    paths: Vec<String>,
}

/// Go `pinSession`.
pub(crate) async fn pin_session(State(state): State<RouterState>, request: Request) -> Response {
    let body: FlagBody = match read_lenient(request).await {
        Ok(body) => body,
        Err(response) => return response,
    };
    let hub = state.hub;
    let outcome = tokio::task::spawn_blocking(move || hub.pin_session(&body.path, body.pinned))
        .await
        .unwrap_or_else(|err| std::panic::resume_unwind(err.into_panic()));
    tree_refusal(outcome)
}

/// Go `markSessionViewed`.
pub(crate) async fn mark_session_viewed(
    State(state): State<RouterState>,
    request: Request,
) -> Response {
    let body: ViewedBody = match read_lenient(request).await {
        Ok(body) => body,
        Err(response) => return response,
    };
    let hub = state.hub;
    let outcome = tokio::task::spawn_blocking(move || hub.mark_session_viewed(&body.path))
        .await
        .unwrap_or_else(|err| std::panic::resume_unwind(err.into_panic()));
    tree_refusal(outcome)
}

/// Go `archiveSession`.
pub(crate) async fn archive_session(
    State(state): State<RouterState>,
    request: Request,
) -> Response {
    let body: FlagBody = match read_lenient(request).await {
        Ok(body) => body,
        Err(response) => return response,
    };
    let hub = state.hub;
    let outcome =
        tokio::task::spawn_blocking(move || hub.archive_session(&body.path, body.archived))
            .await
            .unwrap_or_else(|err| std::panic::resume_unwind(err.into_panic()));
    tree_refusal(outcome)
}

/// Go `syncPins`: an unlisted path is dropped rather than refused, so the
/// answer is always 204 and the count the seam logged is for the operator.
pub(crate) async fn sync_pins(State(state): State<RouterState>, request: Request) -> Response {
    let body: PinsBody = match read_lenient_bounded(request, PINS_BODY_LIMIT).await {
        Ok(body) => body,
        Err(response) => return response,
    };
    let hub = state.hub;
    let taken = tokio::task::spawn_blocking(move || hub.sync_pins(&body.paths))
        .await
        .unwrap_or_else(|err| std::panic::resume_unwind(err.into_panic()));
    if taken == 0 {
        tracing::debug!("serve: pin sync listed nothing to pin");
    }
    StatusCode::NO_CONTENT.into_response()
}

/// Go `exportSession`: the only verb of the family that answers a payload.
pub(crate) async fn export_session(State(state): State<RouterState>, request: Request) -> Response {
    let body: ViewedBody = match read_lenient(request).await {
        Ok(body) => body,
        Err(response) => return response,
    };
    let hub = state.hub;
    let outcome = tokio::task::spawn_blocking(move || hub.export_session(&body.path))
        .await
        .unwrap_or_else(|err| std::panic::resume_unwind(err.into_panic()));
    match outcome {
        Ok(exported) => crate::router::write_json(&ExportedPayload {
            name: exported.name,
            content: exported.content,
        }),
        Err(refusal) => refusal_response(refusal),
    }
}

/// Go `removeSession`: one transcript and the recovery copies covered by it go
/// to the seam, which answers before it erases anything when a pane is running
/// or another process holds the lineage.
pub(crate) async fn remove_session(State(state): State<RouterState>, request: Request) -> Response {
    let body: ViewedBody = match read_lenient(request).await {
        Ok(body) => body,
        Err(response) => return response,
    };
    let hub = state.hub;
    let outcome = tokio::task::spawn_blocking(move || hub.remove_session(&body.path))
        .await
        .unwrap_or_else(|err| std::panic::resume_unwind(err.into_panic()));
    tree_refusal(outcome)
}

/// The shell's declaration (`port/hub.ts`): one name and one content string.
#[derive(serde::Serialize)]
struct ExportedPayload {
    name: String,
    content: String,
}

/// One refusal variant, one code. Go sends `params {n}` with the running
/// refusal; the shell's sentence has no placeholder, so nothing rides here.
fn tree_refusal(outcome: Result<(), SessionTreeRefusal>) -> Response {
    match outcome {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(refusal) => refusal_response(refusal),
    }
}

fn refusal_response(refusal: SessionTreeRefusal) -> Response {
    match refusal {
        SessionTreeRefusal::BadPath => refuse_response(
            StatusCode::BAD_REQUEST,
            &Reason::new(SESSION_BAD_PATH, "the session path could not be resolved"),
        ),
        SessionTreeRefusal::OutsideWorkspace => refuse_response(
            StatusCode::FORBIDDEN,
            &Reason::new(SESSION_OUTSIDE_WORKSPACE, "path outside a known workspace"),
        ),
        // Go sends this as the same code as the one above, with its own
        // sentence; the variant is what keeps the two causes apart here.
        SessionTreeRefusal::NotRegular => refuse_response(
            StatusCode::FORBIDDEN,
            &Reason::new(
                SESSION_OUTSIDE_WORKSPACE,
                "session export requires a regular transcript",
            ),
        ),
        SessionTreeRefusal::Running { .. } => refuse_response(
            StatusCode::CONFLICT,
            &Reason::new(
                SESSION_RUNNING,
                "this conversation is running; stop it first",
            ),
        ),
        // The holder is the only actionable fact: this window has no pane of
        // another process to close, so its sentence interpolates pid and host.
        SessionTreeRefusal::InUseBy { pid, host } => refuse_response(
            StatusCode::CONFLICT,
            &Reason::new(
                SESSION_HELD_BY,
                "another process holds this conversation open",
            )
            .with_param("pid", pid)
            .with_param("host", host),
        ),
        SessionTreeRefusal::InUse => refuse_response(
            StatusCode::CONFLICT,
            &Reason::new(
                SESSION_STILL_WRITING,
                "this conversation is still being written to",
            ),
        ),
        // The store's words stay the detail; the code is what a caller reads.
        SessionTreeRefusal::Store(detail) => write_err(
            StatusCode::INTERNAL_SERVER_ERROR,
            &RefuseError::Plain(detail),
        ),
    }
}
