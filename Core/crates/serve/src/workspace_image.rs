//! `GET /workspace/image` (Go `serve/workspace_image.go`, routes.go:120): an image
//! a rendered document references, served from the workspace or a granted folder.
//!
//! The media type comes from the name and never from sniffed bytes, so a file
//! cannot choose to be HTML. The response is sandboxed anyway: an SVG opened
//! straight at this address is a document on the kernel's origin, and it must not
//! run the script it may carry.

use axum::Router;
use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::http::header::{
    CACHE_CONTROL, CONTENT_SECURITY_POLICY, CONTENT_TYPE, HeaderValue, X_CONTENT_TYPE_OPTIONS,
};
use axum::response::Response;
use axum::routing::get;
use serde::Deserialize;

use crate::refuse;
use crate::workspace_files::{
    FileFailure, FileRef, Files, FilesTarget, extension, path_outside_tree, read_root, refused,
    to_slash, workspace_path,
};

/// The two query values Go reads (`workspace_image.go:30, 39`): the workspace
/// file, and the granted folder it may live in instead.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct ImageQuery {
    path: String,
    root: String,
}

/// Go `imageTypes` (`workspace_image.go:14-24`): what a document in the workspace
/// may show inline. An extension outside this table has no inline rendering.
fn image_type(ext: &str) -> Option<&'static str> {
    match ext {
        ".png" => Some("image/png"),
        ".jpg" | ".jpeg" => Some("image/jpeg"),
        ".gif" => Some("image/gif"),
        ".webp" => Some("image/webp"),
        ".avif" => Some("image/avif"),
        ".bmp" => Some("image/bmp"),
        ".ico" => Some("image/x-icon"),
        ".svg" => Some("image/svg+xml"),
        _ => None,
    }
}

/// Go routes.go:120 (`GET /workspace/image`), on the per-runtime mux.
pub(crate) fn image_routes(target: FilesTarget) -> Router {
    Router::new()
        .route(
            "/workspace/image",
            get(workspace_image).fallback(wrong_method),
        )
        .with_state(target)
}

async fn wrong_method() -> Response {
    refuse::method_not_allowed()
}

/// Go `s.workspaceImage` (`workspace_image.go:29-58`).
async fn workspace_image(
    State(target): State<FilesTarget>,
    Query(query): Query<ImageQuery>,
) -> Response {
    let path = match workspace_path(&query.path) {
        Some(path) => path,
        None => return path_outside_tree(),
    };
    let shown = match image_type(&extension(&path.to_string_lossy())) {
        Some(kind) => kind,
        None => {
            return refused(
                StatusCode::BAD_REQUEST,
                refuse::WORKSPACE_FILE_UNREADABLE,
                "not an image this view shows",
            );
        }
    };
    let base = match read_root(&target, &query.root).await {
        Ok(base) => base,
        Err(refusal) => return refusal,
    };
    let relative = to_slash(&path);
    let outcome = tokio::task::spawn_blocking(move || {
        Files {
            primary: base.to_string_lossy().into_owned(),
            extra: Vec::new(),
        }
        .content(&FileRef {
            path: relative,
            root: String::new(),
        })
    })
    .await
    .unwrap_or_else(|_| Err(FileFailure::Failed("image read task ended".to_owned())));
    let (data, _) = match outcome {
        Ok(read) => read,
        // Go `workspace_image.go:47-52`: a thing this view cannot show is a bad
        // request; anything else is `refuseOpen`'s.
        Err(error @ (FileFailure::TooLarge | FileFailure::NotFile)) => {
            return refused(
                StatusCode::BAD_REQUEST,
                refuse::WORKSPACE_FILE_UNREADABLE,
                &error.message(),
            );
        }
        Err(error) => return error.refuse_open(),
    };
    let mut response = Response::new(axum::body::Body::from(data));
    let head = response.headers_mut();
    head.insert(CONTENT_TYPE, HeaderValue::from_static(shown));
    head.insert(
        CONTENT_SECURITY_POLICY,
        HeaderValue::from_static("default-src 'none'; style-src 'unsafe-inline'; sandbox"),
    );
    head.insert(X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    head.insert(CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    response
}
