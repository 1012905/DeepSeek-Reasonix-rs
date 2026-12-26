//! The two opens' decision tables, pinned where a CI host cannot start a program
//! for them: what each producer cause is worth on the wire, and the field names
//! the shell's mirrors read.

use axum::body::Body;
use axum::http::StatusCode;
use reasonix_platform::editor::EditorError;
use reasonix_platform::opendoc::OpenError;
use std::io::ErrorKind;

use super::*;

async fn reason_of(response: axum::response::Response) -> (u16, serde_json::Value) {
    let status = response.status().as_u16();
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .expect("body reads");
    (status, serde_json::from_slice(&bytes).unwrap_or_default())
}

/// Go's status table, split on the one line that decides it: a search that found
/// nothing is 404 and a found editor that would not start is 500.
#[tokio::test]
async fn an_editor_that_was_never_found_is_not_one_that_failed_to_start() {
    let (status, json) = reason_of(editor_refusal(EditorError::NotInstalled)).await;
    assert_eq!(
        (status, json["code"].as_str()),
        (404, Some(refuse::EDITOR_NOT_INSTALLED))
    );

    let (status, json) = reason_of(editor_refusal(EditorError::ConfiguredUnusable {
        configured: "code".to_owned(),
    }))
    .await;
    assert_eq!(
        (status, json["code"].as_str()),
        (404, Some(refuse::EDITOR_NOT_INSTALLED))
    );

    let (status, json) = reason_of(editor_refusal(EditorError::Launch {
        kind: ErrorKind::PermissionDenied,
    }))
    .await;
    assert_eq!(
        (status, json["code"].as_str()),
        (500, Some(refuse::EDITOR_LAUNCH_FAILED))
    );
    assert_eq!(json["error"], json["params"]["error"]);
    assert_ne!(json["code"], refuse::EDITOR_NOT_INSTALLED);
}

/// The workspace arm is the one a route test can reach on any host, and it is a
/// launch failure rather than a missing editor: the folder is the thing to fix.
#[tokio::test]
async fn a_workspace_that_is_not_there_is_a_launch_failure_not_a_missing_editor() {
    let (status, json) = reason_of(editor_refusal(EditorError::WorkspaceMissing {
        path: "C:\\work\\gone".to_owned(),
    }))
    .await;
    assert_eq!(
        (status, json["code"].as_str()),
        (500, Some(refuse::EDITOR_LAUNCH_FAILED))
    );
    assert!(json["error"].as_str().unwrap().contains("gone"));
}

/// `OpenError` onto Go's four document statuses, with the two containment arms
/// sharing one code because the caller's next move is the same.
#[tokio::test]
async fn each_document_cause_carries_its_own_code() {
    let cases = [
        (
            OpenError::OutsideRoots,
            StatusCode::FORBIDDEN,
            refuse::DOCUMENT_OUTSIDE_ROOTS,
        ),
        (
            OpenError::ResolvesOutside,
            StatusCode::FORBIDDEN,
            refuse::DOCUMENT_OUTSIDE_ROOTS,
        ),
        (
            OpenError::NotFound,
            StatusCode::NOT_FOUND,
            refuse::DOCUMENT_NOT_FOUND,
        ),
        (
            OpenError::NotFile,
            StatusCode::BAD_REQUEST,
            refuse::DOCUMENT_NOT_FILE,
        ),
    ];
    for (err, want_status, want_code) in cases {
        let (status, json) = reason_of(document_refusal(err.clone())).await;
        assert_eq!(status, want_status.as_u16(), "{err:?}");
        assert_eq!(json["code"], want_code, "{err:?}");
        assert_eq!(json["error"], err.to_string(), "{err:?}");
    }
}

/// A named-but-unlisted type says which type, and a launch says why in the
/// placeholder the shell's sentence interpolates.
#[tokio::test]
async fn the_two_document_arms_that_carry_a_param() {
    let (status, json) = reason_of(document_refusal(OpenError::DisallowedType {
        extension: ".exe".to_owned(),
    }))
    .await;
    assert_eq!(
        (status, json["code"].as_str()),
        (400, Some(refuse::DOCUMENT_NOT_ALLOWED_TYPE))
    );
    assert_eq!(json["params"]["ext"], ".exe");

    let (status, json) = reason_of(document_refusal(OpenError::Launch {
        kind: ErrorKind::NotFound,
    }))
    .await;
    assert_eq!(
        (status, json["code"].as_str()),
        (500, Some(refuse::DOCUMENT_LAUNCH_FAILED))
    );
    assert_eq!(json["params"]["error"], "entity not found");
}

/// Nothing usable was named, which is the body's fault rather than the file's:
/// Go's handler never reaches an opener for it and this build never says
/// "outside the roots" for a path it did not test.
#[tokio::test]
async fn an_unnameable_path_is_a_bad_body_rather_than_a_containment_refusal() {
    let (status, json) = reason_of(document_refusal(OpenError::NotAbsolute)).await;
    assert_eq!(
        (status, json["code"].as_str()),
        (400, Some(refuse::BAD_BODY))
    );
}

/// The success bodies, pinned against the shell's mirrors (`port/sse.ts:408` and
/// `:412`): `{editor, root}` and `{path}`, the resolved one.
#[test]
fn the_two_success_bodies_name_the_fields_the_shell_reads() {
    let editor = serde_json::to_value(EditorView {
        editor: "Cursor".to_owned(),
        root: "C:\\work\\proj".to_owned(),
    })
    .expect("serializable");
    assert_eq!(
        editor,
        serde_json::json!({"editor": "Cursor", "root": "C:\\work\\proj"})
    );
    let document = serde_json::to_value(DocumentView {
        path: "C:\\work\\proj\\page.html".to_owned(),
    })
    .expect("serializable");
    assert_eq!(
        document,
        serde_json::json!({"path": "C:\\work\\proj\\page.html"})
    );
}

/// A posted body over Go's 64KiB is refused rather than read, and an absent one
/// is a bad body — the document route reads a path and nothing else.
#[tokio::test]
async fn the_document_body_bound_is_the_one_go_states() {
    assert_eq!(DOCUMENT_BODY_LIMIT, 1 << 16);
    let oversized = format!(r#"{{"path":"{}"}}"#, "x".repeat(DOCUMENT_BODY_LIMIT));
    let request = axum::extract::Request::new(Body::from(oversized));
    let refusal = document_path(request).await.expect_err("over the cap");
    let (status, json) = reason_of(refusal).await;
    assert_eq!(
        (status, json["code"].as_str()),
        (400, Some(refuse::BAD_BODY))
    );

    let blank = axum::extract::Request::new(Body::from(r#"{"path":"   "} "#));
    let refusal = document_path(blank).await.expect_err("blank is not a path");
    let (status, json) = reason_of(refusal).await;
    assert_eq!(
        (status, json["code"].as_str()),
        (400, Some(refuse::BAD_BODY))
    );
}
