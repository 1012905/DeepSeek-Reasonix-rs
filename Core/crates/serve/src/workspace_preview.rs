//! The preview pair: `GET /workspace/preview/info` and
//! `GET /workspace/preview/content` (Go `serve/workspace_preview.go`,
//! routes.go:119) over the shared `base/workspacefile.Service` reader.
//!
//! Both routes pass the ref the shell sent verbatim — Go reads the raw query and
//! never `workspacePath`, because the service's own confinement is what refuses an
//! escaping name, and the preview family has a refusal for that cause of its own
//! (403 `workspace.preview_denied`).

use axum::Router;
use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::http::header::{
    CACHE_CONTROL, CONTENT_DISPOSITION, CONTENT_SECURITY_POLICY, CONTENT_TYPE, HeaderName,
    HeaderValue, X_CONTENT_TYPE_OPTIONS,
};
use axum::response::Response;
use axum::routing::get;
use serde::Deserialize;

use crate::refuse;
use crate::router::write_json;
use crate::workspace_files::{FileFailure, FileRef, FilesTarget, refused};

/// Go `previewRef` (`workspace_preview.go:10-12`): the query's own two values,
/// with no path cleaning between them and the service.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct PreviewQuery {
    path: String,
    root: String,
}

/// Go `workspacePreviewRoutes` (`workspace_preview.go:14-17`).
pub(crate) fn preview_routes(target: FilesTarget) -> Router {
    Router::new()
        .route(
            "/workspace/preview/info",
            get(preview_info).fallback(wrong_method),
        )
        .route(
            "/workspace/preview/content",
            get(preview_content).fallback(wrong_method),
        )
        .with_state(target)
}

async fn wrong_method() -> Response {
    refuse::method_not_allowed()
}

/// The version the shell holds, so a re-fetch is skipped rather than re-decided by
/// the client (Go `w.Header().Set("X-Preview-Version", info.Version)`).
const X_PREVIEW_VERSION: HeaderName = HeaderName::from_static("x-preview-version");

/// Go `refusePreview` (`workspace_preview.go:19-40`): seven causes, each with its
/// own status and code, and the plain I/O failure that takes the default. The
/// status is what the pane renders, so an oversized file is never shown as missing.
fn refuse_preview(error: &FileFailure) -> Response {
    let (status, code) = match error {
        FileFailure::Missing => (StatusCode::NOT_FOUND, refuse::WORKSPACE_FILE_MISSING),
        FileFailure::Denied => (StatusCode::FORBIDDEN, refuse::WORKSPACE_PREVIEW_DENIED),
        FileFailure::NotFile => (StatusCode::BAD_REQUEST, refuse::WORKSPACE_PREVIEW_NOT_FILE),
        FileFailure::TooLarge => (
            StatusCode::PAYLOAD_TOO_LARGE,
            refuse::WORKSPACE_PREVIEW_TOO_LARGE,
        ),
        FileFailure::NotText => (
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            refuse::WORKSPACE_PREVIEW_NOT_TEXT,
        ),
        FileFailure::Unsupported => (
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            refuse::WORKSPACE_PREVIEW_UNSUPPORTED,
        ),
        FileFailure::Changed => (StatusCode::CONFLICT, refuse::WORKSPACE_PREVIEW_CHANGED),
        FileFailure::Failed(_) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            refuse::WORKSPACE_PREVIEW_FAILED,
        ),
    };
    refused(status, code, &error.message())
}

/// Go `s.workspacePreviewInfo` (`workspace_preview.go:42-50`): the descriptor
/// alone, never cached — a file the shell can edit is not a file to serve stale.
async fn preview_info(
    State(target): State<FilesTarget>,
    Query(query): Query<PreviewQuery>,
) -> Response {
    let files = match target.preview_files().await {
        Ok(files) => files,
        Err(refusal) => return refusal,
    };
    let r#ref = FileRef {
        path: query.path,
        root: query.root,
    };
    match tokio::task::spawn_blocking(move || files.info(&r#ref)).await {
        Ok(Ok(info)) => {
            let mut response = write_json(&info);
            response
                .headers_mut()
                .insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
            response
        }
        Ok(Err(error)) => refuse_preview(&error),
        Err(_) => refuse_preview(&FileFailure::Failed("preview task ended".to_owned())),
    }
}

/// Go `s.workspacePreviewContent` (`workspace_preview.go:52-65`). The bytes are
/// opaque under a sandboxed CSP: a previewed HTML file is content the kernel's own
/// origin must never execute, so it arrives as a download.
async fn preview_content(
    State(target): State<FilesTarget>,
    Query(query): Query<PreviewQuery>,
) -> Response {
    let files = match target.preview_files().await {
        Ok(files) => files,
        Err(refusal) => return refusal,
    };
    let r#ref = FileRef {
        path: query.path,
        root: query.root,
    };
    let outcome = tokio::task::spawn_blocking(move || files.content(&r#ref))
        .await
        .unwrap_or_else(|_| Err(FileFailure::Failed("preview task ended".to_owned())));
    let (data, info) = match outcome {
        Ok(read) => read,
        Err(error) => return refuse_preview(&error),
    };
    let mut response = Response::new(axum::body::Body::from(data));
    let head = response.headers_mut();
    head.insert(
        CONTENT_TYPE,
        HeaderValue::from_static("application/octet-stream"),
    );
    head.insert(CONTENT_DISPOSITION, HeaderValue::from_static("attachment"));
    head.insert(X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    head.insert(
        CONTENT_SECURITY_POLICY,
        HeaderValue::from_static("default-src 'none'; sandbox"),
    );
    head.insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    head.insert(
        X_PREVIEW_VERSION,
        HeaderValue::from_str(&info.version).unwrap_or_else(|_| HeaderValue::from_static("")),
    );
    response
}

#[cfg(test)]
mod refusal_table_tests {
    use super::*;

    async fn identity(response: Response) -> (u16, String) {
        let status = response.status().as_u16();
        let raw = axum::body::to_bytes(response.into_body(), 1 << 16)
            .await
            .expect("refusal body");
        let json: serde_json::Value = serde_json::from_slice(&raw).expect("refusal json");
        (status, json["code"].as_str().unwrap_or_default().to_owned())
    }

    /// The whole `refusePreview` table, including the causes a dispatch cannot
    /// park deterministically (a directory under `File::open` on Windows, a
    /// reread race, a plain I/O failure): the mapping is what the pane renders,
    /// so every arm is pinned here as well as the reachable ones at the surface.
    #[tokio::test]
    async fn every_preview_cause_carries_its_own_identity() {
        let arms: [(FileFailure, u16, &str); 8] = [
            (FileFailure::Missing, 404, refuse::WORKSPACE_FILE_MISSING),
            (FileFailure::Denied, 403, refuse::WORKSPACE_PREVIEW_DENIED),
            (
                FileFailure::NotFile,
                400,
                refuse::WORKSPACE_PREVIEW_NOT_FILE,
            ),
            (
                FileFailure::TooLarge,
                413,
                refuse::WORKSPACE_PREVIEW_TOO_LARGE,
            ),
            (
                FileFailure::NotText,
                415,
                refuse::WORKSPACE_PREVIEW_NOT_TEXT,
            ),
            (
                FileFailure::Unsupported,
                415,
                refuse::WORKSPACE_PREVIEW_UNSUPPORTED,
            ),
            (FileFailure::Changed, 409, refuse::WORKSPACE_PREVIEW_CHANGED),
            (
                FileFailure::Failed("the disk said no".to_owned()),
                500,
                refuse::WORKSPACE_PREVIEW_FAILED,
            ),
        ];
        for (failure, status, code) in arms {
            let (got_status, got_code) = identity(refuse_preview(&failure)).await;
            assert_eq!(
                (got_status, got_code.as_str()),
                (status, code),
                "arm {code}"
            );
        }
    }
}
