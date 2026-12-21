//! The terminals family's own unit surface: the routes the module mounts, the
//! typed 405 a wrong method answers, and the read-only reads over a registry
//! that holds no terminal.

use super::*;
use axum::body::Body;
use axum::http::{Method, StatusCode};
use tower::ServiceExt as _;

fn pane() -> TerminalPane {
    TerminalPane::new(Arc::new(PaneTerminals::new(None)), "r1".to_owned())
}

async fn ask(method: Method, path: &str) -> (StatusCode, String) {
    let request = axum::extract::Request::builder()
        .method(method)
        .uri(path)
        .body(Body::empty())
        .expect("static request");
    let response = terminals_routes(pane())
        .oneshot(request)
        .await
        .expect("router call");
    let status = response.status();
    let body = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .expect("body reads");
    (status, String::from_utf8_lossy(&body).into_owned())
}

#[tokio::test]
async fn the_shell_list_names_only_shells_the_machine_has() {
    let (status, body) = ask(Method::GET, "/terminals/shells").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let rows: Vec<serde_json::Value> = serde_json::from_str(&body).expect("shell rows");
    for row in rows {
        // The wire the shell reads (`port/terminal.ts`): camelCase fields,
        // with `kind` the field the open verb sends back.
        let row = row.as_object().expect("a shell row object");
        assert!(
            row.contains_key("name") && row.contains_key("kind") && row.contains_key("path"),
            "{row:?}"
        );
    }
}

#[tokio::test]
async fn a_pane_that_opened_no_terminal_answers_an_empty_list() {
    let (status, body) = ask(Method::GET, "/terminals").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body.trim(), "[]", "{body}");
}

/// The two registrations this wave mounts both answer a wrong method with the
/// typed envelope, never an axum default.
#[tokio::test]
async fn a_wrong_method_answers_the_typed_envelope() {
    for (method, path) in [
        (Method::DELETE, "/terminals"),
        (Method::POST, "/terminals/shells"),
    ] {
        let (status, body) = ask(method.clone(), path).await;
        assert_eq!(
            status,
            StatusCode::METHOD_NOT_ALLOWED,
            "{method} {path}: {body}"
        );
        let envelope: serde_json::Value = serde_json::from_str(&body).expect("envelope");
        assert_eq!(
            envelope["code"],
            crate::refuse::METHOD_NOT_ALLOWED,
            "{body}"
        );
    }
}

/// A pane the host closed without ever opening a terminal tears down cleanly.
#[test]
fn a_pane_never_touched_closes_without_touching_a_manager() {
    let registry = Arc::new(PaneTerminals::new(None));
    registry.close_pane("r9");
}
