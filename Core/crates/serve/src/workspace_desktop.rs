//! The pane's two machine-facing opens: `POST /workspace/editor` (Go
//! `serve/editor.go`) and `POST /workspace/open-document` (Go
//! `serve/open_document.go`). Both act on the kernel's own desktop, so both ride
//! the `LocalDesktop` surface — the 403 an ungranted caller gets is not here, it
//! rides `GRANT_ROUTES`.
//!
//! Neither takes a folder from the request: the editor opens the runtime's own
//! workspace, and a document is confined to that workspace plus the granted
//! folders the file surface already reads. Which file may open at all is
//! `reasonix_platform::opendoc`'s answer; this restates only the code each of its
//! causes is worth on the wire.

use axum::Router;
use axum::extract::{Request, State};
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::post;
use reasonix_platform::editor::{self, EditorError};
use reasonix_platform::opendoc::{self, OpenError};
use serde::{Deserialize, Serialize};

use crate::refuse::{self, Reason, refuse_response};
use crate::router::write_json;
use crate::workspace_files::{FilesTarget, spawn_extras};

/// Go `http.MaxBytesReader(w, r.Body, 1<<16)` (`open_document.go:45`).
const DOCUMENT_BODY_LIMIT: usize = 1 << 16;

/// What the pane may put a window on this machine for: its own file surface, and
/// the user config whose `[desktop] editor` names the program to start.
#[derive(Clone)]
pub(crate) struct DesktopTarget {
    pub(crate) files: FilesTarget,
    pub(crate) config_path: std::path::PathBuf,
}

/// The registrations of `editor.go:27` and `open_document.go:37` (Go
/// routes.go:122-123), both on the pane's own mux.
pub(crate) fn desktop_routes(target: DesktopTarget) -> Router {
    Router::new()
        .route(
            "/workspace/editor",
            post(open_in_editor).fallback(wrong_method),
        )
        .route(
            "/workspace/open-document",
            post(open_document).fallback(wrong_method),
        )
        .with_state(target)
}

async fn wrong_method() -> Response {
    refuse::method_not_allowed()
}

// ---------------------------------------------------------------------------
// Wire shapes. The shell's mirrors are `port/sse.ts:408` and `:412`.
// ---------------------------------------------------------------------------

/// Go `writeJSON(w, map[string]any{"editor": spec.Name, "root": root})`.
#[derive(Serialize)]
struct EditorView {
    editor: String,
    root: String,
}

/// Go `writeJSON(w, map[string]any{"path": real})`: the file the opener was
/// handed after links, not the spelling that was posted.
#[derive(Serialize)]
struct DocumentView {
    path: String,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct DocumentBody {
    path: String,
}

// ---------------------------------------------------------------------------
// POST /workspace/editor
// ---------------------------------------------------------------------------

/// Go `openInEditor`: this runtime's workspace, never a path the client names.
/// The search reads the live config and this machine's PATH and the launch
/// starts a process, so both run off the async workers.
async fn open_in_editor(State(target): State<DesktopTarget>) -> Response {
    let configured = reasonix_config::Config::load_for_edit(&target.config_path)
        .desktop
        .editor;
    let root = target.files.root.trim().to_owned();
    let opened = tokio::task::spawn_blocking(move || {
        let spec = editor::discover(&configured)?;
        let name = spec.name.clone();
        editor::open(&spec, &root)?;
        Ok::<(String, String), EditorError>((name, root))
    })
    .await;
    match opened {
        Ok(Ok((editor, root))) => write_json(&EditorView { editor, root }),
        Ok(Err(err)) => editor_refusal(err),
        Err(_) => refuse_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            &Reason::new(
                refuse::EDITOR_LAUNCH_FAILED,
                "the editor request stopped before it answered",
            ),
        ),
    }
}

/// Go's status table: a search that found nothing is 404
/// `editor.not_installed`; anything that stopped a found editor from starting is
/// 500 `editor.launch_failed`. The producer's account rides `params.error`,
/// which is the placeholder the shell's wording reads.
fn editor_refusal(err: EditorError) -> Response {
    match err {
        EditorError::NotInstalled | EditorError::ConfiguredUnusable { .. } => refuse_response(
            StatusCode::NOT_FOUND,
            &Reason::new(refuse::EDITOR_NOT_INSTALLED, err.to_string()),
        ),
        _ => refuse_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            &Reason::new(refuse::EDITOR_LAUNCH_FAILED, err.to_string())
                .with_param("error", err.to_string()),
        ),
    }
}

// ---------------------------------------------------------------------------
// POST /workspace/open-document
// ---------------------------------------------------------------------------

/// Go `openDocument`: the file must lie in the workspace or a granted folder and,
/// once links are followed, be a regular file of a listed type.
async fn open_document(State(target): State<DesktopTarget>, request: Request) -> Response {
    let named = match document_path(request).await {
        Ok(named) => named,
        Err(refusal) => return refusal,
    };
    let extras = match spawn_extras(&target.files).await {
        Ok(extras) => extras,
        Err(detail) => return document_failure(&detail),
    };
    let workspace = target.files.root.trim().to_owned();
    let opened =
        tokio::task::spawn_blocking(move || opendoc::open(&named, &workspace, &extras)).await;
    match opened {
        Ok(Ok(path)) => write_json(&DocumentView { path }),
        Ok(Err(err)) => document_refusal(err),
        Err(_) => document_failure("the open request stopped before it answered"),
    }
}

/// Go `open_document.go:42-48`: the 64KiB body and the one field it carries, with
/// a blank name refused as a bad body rather than as a file that is not there.
#[allow(clippy::result_large_err)] // the refusal is a response, not a boxed error
async fn document_path(request: Request) -> Result<String, Response> {
    let body: DocumentBody = refuse::read_lenient_bounded(request, DOCUMENT_BODY_LIMIT).await?;
    if body.path.trim().is_empty() {
        return Err(refuse::bad_body());
    }
    Ok(body.path)
}

/// `OpenError` onto Go's four statuses. The two containment arms share
/// `document.outside_roots` because the caller's next move is the same — choose a
/// file inside the workspace, or grant that folder — and the producer's sentence
/// says which one happened.
fn document_refusal(err: OpenError) -> Response {
    let message = err.to_string();
    let (status, code) = match err {
        // Nothing usable was named, which is the body's fault, not the file's.
        OpenError::NotAbsolute => return refuse::bad_body(),
        OpenError::OutsideRoots | OpenError::ResolvesOutside => {
            (StatusCode::FORBIDDEN, refuse::DOCUMENT_OUTSIDE_ROOTS)
        }
        OpenError::NotFound => (StatusCode::NOT_FOUND, refuse::DOCUMENT_NOT_FOUND),
        OpenError::NotFile => (StatusCode::BAD_REQUEST, refuse::DOCUMENT_NOT_FILE),
        OpenError::DisallowedType { extension } => {
            let reason = Reason::new(refuse::DOCUMENT_NOT_ALLOWED_TYPE, message)
                .with_param("ext", extension);
            return refuse_response(StatusCode::BAD_REQUEST, &reason);
        }
        OpenError::Launch { kind } => {
            let reason = Reason::new(refuse::DOCUMENT_LAUNCH_FAILED, message)
                .with_param("error", kind.to_string());
            return refuse_response(StatusCode::INTERNAL_SERVER_ERROR, &reason);
        }
    };
    refuse_response(status, &Reason::new(code, message))
}

/// The grant read failing is not the file's refusal: Go answers 500 and names the
/// open that did not happen.
fn document_failure(detail: &str) -> Response {
    refuse_response(
        StatusCode::INTERNAL_SERVER_ERROR,
        &Reason::new(refuse::DOCUMENT_LAUNCH_FAILED, detail.to_owned())
            .with_param("error", detail.to_owned()),
    )
}

#[cfg(test)]
#[path = "workspace_desktop_tests.rs"]
mod tests;
