//! The session-tree write routes the desktop window drives (Go
//! `hub_tree.go::pinSession`/`archiveSession`/`syncPins`/`removeSession`/
//! `exportSession`/`moveSession`/`renameSession`, `hub_viewed.go::
//! markSessionViewed`).
//!
//! Confinement is the hub seam's job: it trims, absolutises, checks the
//! transcript name and keeps only a conversation this kernel lists. This
//! module maps the refusal it gets back onto one code each and nothing more.
//!
//! Every flag verb answers 204 with no body — `port/hub.ts` posts them as
//! `post<void>` — so a success carries its meaning in the sidecar the seam
//! wrote, not in a payload. Only the export answers 200, with the
//! `{name, content}` the shell's save dialog is handed.

use std::sync::Arc;

use axum::Router;
use axum::extract::{Request, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use serde::Deserialize;

use reasonix_session::controller::Controller as _;
use reasonix_session::hub::Hub;
use reasonix_session::model::{SessionMoveToRefusal, SessionTreeRefusal};
use reasonix_session::turns::TurnController;
use reasonix_state::sessionstore::session::canonical_session_path;

use crate::refuse::{
    PRESET_WORKSPACE_BOUND, Reason, RefuseError, SESSION_ACTIVE, SESSION_BAD_NAME,
    SESSION_BAD_PATH, SESSION_HELD_BY, SESSION_MOVE_HELD, SESSION_MOVE_HELD_BY, SESSION_MOVE_OPEN,
    SESSION_OUTSIDE_WORKSPACE, SESSION_RUNNING, SESSION_SAME_PROJECT, SESSION_STILL_WRITING,
    SESSION_TITLE_FAILED, SESSION_TITLE_NO_MESSAGE, SESSION_TITLE_NO_TEXT, SESSION_TITLE_REFUSED,
    SESSION_TITLE_SAVE_FAILED, SESSION_TITLE_THOUGHT_ONLY, SESSION_TITLE_TIMEOUT,
    SESSION_TITLE_UNAVAILABLE, SESSION_UNREADABLE, WORKSPACE_UNKNOWN, read_lenient,
    read_lenient_bounded, refuse_response, write_err,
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

/// `POST /tree/sessions/move`: one transcript and the step to place it by.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct MoveBody {
    path: String,
    direction: i64,
}

/// `POST /tree/sessions/move-to`: one transcript and the project folder to
/// re-home it in.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct MoveToBody {
    path: String,
    target: String,
}

/// `POST /tree/sessions/rename`: one transcript and the title to set. A body
/// without `title` is a bad body (Go's `Title *string` reads `input == nil`);
/// an empty one clears the explicit title.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct RenameBody {
    path: String,
    title: Option<String>,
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

/// What the runtime-side erase needs: the hub seam that performs the ordered
/// delete, and the open controller naming the directory a bare session name is
/// joined to (Go `s.ctl().SessionDir()`).
#[derive(Clone)]
pub(crate) struct DeleteTarget {
    pub(crate) hub: Arc<Hub>,
    pub(crate) ctrl: Option<Arc<TurnController>>,
}

/// Go registered `POST /delete-session` on the bare per-`Server` mux
/// (`routes.go:128`), so it rides the runtime's own router like `/sessions`.
pub(crate) fn delete_session_routes(target: DeleteTarget) -> Router {
    Router::new()
        .route(
            "/delete-session",
            post(delete_session).fallback(wrong_method),
        )
        .with_state(target)
}

async fn wrong_method() -> Response {
    crate::refuse::method_not_allowed()
}

/// `POST /delete-session` body: the name `/sessions` reported, not a path.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct DeleteBody {
    name: String,
}

/// Go `deleteSession` (serve.go:810-868): the name is joined to the directory
/// this runtime saves in, which is what keeps one from reaching another folder,
/// and the transcript this pane holds open is refused rather than closed. The
/// erase itself is the mounted `/tree/sessions/remove` seam, so its refusal
/// ladder is that route's. Go's `session.disabled` arm has no counterpart: an
/// empty session directory leaves the joined name relative, and the seam refuses
/// a relative spelling before it unlinks anything.
pub(crate) async fn delete_session(
    State(target): State<DeleteTarget>,
    request: Request,
) -> Response {
    let Some(ctrl) = target.ctrl.clone() else {
        return crate::refuse::http_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "runtime state is not part of this build",
        );
    };
    let body: DeleteBody = match read_lenient(request).await {
        Ok(body) => body,
        Err(response) => return response,
    };
    let name = body.name.trim();
    if name.is_empty() {
        return crate::refuse::missing_field("name");
    }
    if name == "." || name == ".." || name.contains(['/', '\\']) {
        return refuse_response(
            StatusCode::BAD_REQUEST,
            &Reason::new(SESSION_BAD_NAME, "a session name cannot be a path"),
        );
    }
    let transcript = std::path::Path::new(&ctrl.session_dir())
        .join(format!("{name}.jsonl"))
        .to_string_lossy()
        .into_owned();
    let hub = target.hub;
    let open = ctrl.session_path();
    let outcome = tokio::task::spawn_blocking(move || {
        // The seam's own identity, so a transcript a resume stored under another
        // spelling still reads as the open one: a miss here would close this
        // pane and erase the file it is writing.
        if canonical_session_path(&transcript) == canonical_session_path(&open) {
            return Delete::Open;
        }
        Delete::Seam(hub.remove_session(&transcript))
    })
    .await
    .unwrap_or_else(|err| std::panic::resume_unwind(err.into_panic()));
    match outcome {
        Delete::Open => refuse_response(
            StatusCode::CONFLICT,
            &Reason::new(SESSION_ACTIVE, "this session is the one open here"),
        ),
        Delete::Seam(outcome) => tree_refusal(outcome),
    }
}

/// The erase's two outcomes: the transcript this runtime has open, refused in
/// this handler, or whatever the hub seam decided.
enum Delete {
    Open,
    Seam(Result<(), SessionTreeRefusal>),
}

/// Go `moveSession`: the direction is judged before the path, exactly as Go
/// judges `badValue` before `filepath.Abs`.
pub(crate) async fn move_session(State(state): State<RouterState>, request: Request) -> Response {
    let body: MoveBody = match read_lenient(request).await {
        Ok(body) => body,
        Err(response) => return response,
    };
    if body.direction != -1 && body.direction != 1 {
        return crate::refuse::bad_value("direction", &["-1", "1"]);
    }
    let hub = state.hub;
    let outcome = tokio::task::spawn_blocking(move || hub.move_session(&body.path, body.direction))
        .await
        .unwrap_or_else(|err| std::panic::resume_unwind(err.into_panic()));
    tree_refusal(outcome)
}

/// Go `renameSession` (hub_title.go:60): the explicit title wins until
/// cleared, and the answer is always 204 — the next `GET /tree` reads what
/// this wrote. A clear hands the session back to the machine, so the
/// automatic title is regenerated behind the answer (Go
/// `resumeAutomaticTitle`), never in front of it.
pub(crate) async fn rename_session(State(state): State<RouterState>, request: Request) -> Response {
    let body: RenameBody = match read_lenient(request).await {
        Ok(body) => body,
        Err(response) => return response,
    };
    let Some(title) = body.title else {
        return crate::refuse::bad_body();
    };
    let cleared = title.trim().is_empty();
    let hub = state.hub.clone();
    let path = body.path.clone();
    let outcome = tokio::task::spawn_blocking(move || hub.rename_session(&path, &title))
        .await
        .unwrap_or_else(|err| std::panic::resume_unwind(err.into_panic()));
    if let Err(refusal) = outcome {
        return refusal_response(refusal);
    }
    if cleared {
        let hub = state.hub.clone();
        let resumed = tokio::task::spawn_blocking(move || hub.automatic_title_resume(&body.path))
            .await
            .unwrap_or_else(|err| std::panic::resume_unwind(err.into_panic()));
        if let Some(owed) = resumed {
            state
                .title
                .schedule(owed.dir, owed.name, owed.source, owed.modified_nanos);
        }
    }
    StatusCode::NO_CONTENT.into_response()
}

/// The shell's declaration (`port/hub.ts`): the title the model produced.
#[derive(serde::Serialize)]
struct AutoNameResult {
    title: String,
}

/// Go `autoNameSession` (hub_title.go:87-119): name this conversation from its
/// user messages, now, and answer the title. The path is confined by the hub
/// seam before anything is read; the machine owns the model. Nothing is
/// written back here — Go hands the caller the title and the shell decides, so
/// a client that only previews the answer cannot poison the cache.
pub(crate) async fn auto_name_session(
    State(state): State<RouterState>,
    request: Request,
) -> Response {
    let body: ViewedBody = match read_lenient(request).await {
        Ok(body) => body,
        Err(response) => return response,
    };
    let hub = state.hub.clone();
    let path = body.path.clone();
    let source = tokio::task::spawn_blocking(move || hub.auto_name_source(&path))
        .await
        .unwrap_or_else(|err| std::panic::resume_unwind(err.into_panic()));
    let source = match source {
        Ok(source) => source,
        Err(refusal) => return refusal_response(refusal),
    };
    if source.source.is_empty() {
        return refuse_response(
            StatusCode::BAD_REQUEST,
            &Reason::new(SESSION_TITLE_NO_MESSAGE, "the session has no user message"),
        );
    }
    let Some(provider) = state.title.provider() else {
        return refuse_response(
            StatusCode::SERVICE_UNAVAILABLE,
            &Reason::new(SESSION_TITLE_UNAVAILABLE, "no title model is configured"),
        );
    };
    match state
        .title
        .generate(&provider, &source.source, state.title.budget())
        .await
    {
        Ok(title) if !title.is_empty() => crate::router::write_json(&AutoNameResult { title }),
        // Go folds "no title, no error" into the default arm: the model gave an
        // answer the host cannot use, and the caller's action is to pick a
        // title model or name the session itself.
        Ok(_) => refuse_title(&crate::title_generate::TitleFailure::Failed(String::new())),
        Err(failure) => refuse_title(&failure),
    }
}

/// Go `refuseTitle` (hub_title.go:163-185): each kind asks for something
/// different — wait, pick another title model, or look at what the endpoint
/// said — so each carries its own code, and only the endpoint's refusal
/// carries the upstream status and line.
fn refuse_title(failure: &crate::title_generate::TitleFailure) -> Response {
    use crate::title_generate::TitleFailure;
    match failure {
        TitleFailure::Timeout => refuse_response(
            StatusCode::GATEWAY_TIMEOUT,
            &Reason::new(
                SESSION_TITLE_TIMEOUT,
                "the title model did not answer in time",
            ),
        ),
        TitleFailure::NoText => refuse_response(
            StatusCode::BAD_GATEWAY,
            &Reason::new(
                SESSION_TITLE_NO_TEXT,
                "the title model answered with no text",
            ),
        ),
        TitleFailure::Thought => refuse_response(
            StatusCode::BAD_GATEWAY,
            &Reason::new(
                SESSION_TITLE_THOUGHT_ONLY,
                "the title model spent its output budget thinking and gave no title",
            ),
        ),
        TitleFailure::Refused { status, detail } => refuse_response(
            StatusCode::BAD_GATEWAY,
            &Reason::new(
                SESSION_TITLE_REFUSED,
                "the title model's endpoint refused the request",
            )
            .with_param("status", i64::from(*status))
            .with_param("detail", detail.clone()),
        ),
        TitleFailure::Failed(detail) => {
            if !detail.is_empty() {
                tracing::warn!("serve: title generation failed: {detail}");
            }
            refuse_response(
                StatusCode::BAD_GATEWAY,
                &Reason::new(SESSION_TITLE_FAILED, "the model did not generate a title"),
            )
        }
    }
}

/// The shell's declaration (`port/hub.ts`): where the conversation landed,
/// and whether nothing of it stands at the source.
#[derive(serde::Serialize)]
struct MoveToResult {
    path: String,
    #[serde(rename = "originalRemoved")]
    original_removed: bool,
}

/// Go `moveSessionTo`: the only verb of this family that answers 200 with a
/// payload, because the move's outcome is a fact the shell reads rather than
/// a sidecar it re-lists. A refused body field is judged before the path,
/// exactly as Go judges `missingField` before `filepath.Abs`.
pub(crate) async fn move_session_to(
    State(state): State<RouterState>,
    request: Request,
) -> Response {
    let body: MoveToBody = match read_lenient(request).await {
        Ok(body) => body,
        Err(response) => return response,
    };
    if body.target.trim().is_empty() {
        return crate::refuse::missing_field("target");
    }
    let hub = state.hub;
    let outcome =
        tokio::task::spawn_blocking(move || hub.move_session_to(&body.path, &body.target))
            .await
            .unwrap_or_else(|err| std::panic::resume_unwind(err.into_panic()));
    match outcome {
        Ok(moved) => crate::router::write_json(&MoveToResult {
            path: moved.path,
            original_removed: moved.original_removed,
        }),
        Err(refusal) => move_refusal(refusal),
    }
}

/// One refusal variant, one code; the busy arms carry 409 exactly as Go's
/// `busy` does, and the store's own words ride the plain 500 detail.
fn move_refusal(refusal: SessionMoveToRefusal) -> Response {
    match refusal {
        SessionMoveToRefusal::BadPath => refuse_response(
            StatusCode::BAD_REQUEST,
            &Reason::new(SESSION_BAD_PATH, "the session path could not be resolved"),
        ),
        SessionMoveToRefusal::OutsideWorkspace => refuse_response(
            StatusCode::FORBIDDEN,
            &Reason::new(SESSION_OUTSIDE_WORKSPACE, "path outside a known workspace"),
        ),
        SessionMoveToRefusal::WorkspaceUnknown => refuse_response(
            StatusCode::FORBIDDEN,
            &Reason::new(
                WORKSPACE_UNKNOWN,
                "select a known workspace to move the conversation to",
            ),
        ),
        SessionMoveToRefusal::OpenInWindow => refuse_response(
            StatusCode::CONFLICT,
            &Reason::new(
                SESSION_MOVE_OPEN,
                "this conversation is open in a window; close it first",
            ),
        ),
        // Go re-answers the composition seam's own code here; one spelling
        // of it lives in `refuse`.
        SessionMoveToRefusal::WorkspaceBound => refuse_response(
            StatusCode::CONFLICT,
            &Reason::new(
                PRESET_WORKSPACE_BOUND,
                "this conversation's composition is bound to its project; start a new conversation in the target project",
            ),
        ),
        SessionMoveToRefusal::SameProject => refuse_response(
            StatusCode::CONFLICT,
            &Reason::new(
                SESSION_SAME_PROJECT,
                "the conversation is already in that project",
            ),
        ),
        // The holder is the actionable fact, so it rides the params exactly
        // as Go's `sessionHolder` hands `{pid, host}` to `busy`.
        SessionMoveToRefusal::HeldBy { pid, host } => refuse_response(
            StatusCode::CONFLICT,
            &Reason::new(
                SESSION_MOVE_HELD_BY,
                "another process holds this conversation open",
            )
            .with_param("pid", pid)
            .with_param("host", host),
        ),
        SessionMoveToRefusal::Held => refuse_response(
            StatusCode::CONFLICT,
            &Reason::new(
                SESSION_MOVE_HELD,
                "this conversation is still being written to",
            ),
        ),
        SessionMoveToRefusal::Unreadable => refuse_response(
            StatusCode::CONFLICT,
            &Reason::new(
                SESSION_UNREADABLE,
                "this conversation's record is incomplete",
            ),
        ),
        // The store's words stay the detail; the code is what a caller reads.
        SessionMoveToRefusal::Store(detail) => {
            tracing::warn!("serve: session move refused by the store: {detail}");
            write_err(
                StatusCode::INTERNAL_SERVER_ERROR,
                &RefuseError::Plain(detail),
            )
        }
    }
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
        // Go's titleRequest answers its EvalSymlinks miss with a plain 404,
        // no code — the honesty rule keeps it plain here.
        SessionTreeRefusal::Missing(detail) => {
            write_err(StatusCode::NOT_FOUND, &RefuseError::Plain(detail))
        }
        // Go's rename answers this code, not the store's plain 500: the
        // shell reads the code to say the save failed.
        SessionTreeRefusal::TitleSave(detail) => {
            tracing::warn!("serve: title save refused: {detail}");
            refuse_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                &Reason::new(SESSION_TITLE_SAVE_FAILED, "could not save session title"),
            )
        }
    }
}
