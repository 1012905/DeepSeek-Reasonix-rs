//! The `/remotes*` family through the production router (HOST-072): each
//! registered verb answers Go's unconfigured-arm refusal (501
//! `remote.not_available`), a wrong method answers the typed 405 rather than the
//! hub's fallthrough, and the one handler that decodes before it gates keeps that
//! order. Everything runs over `build_router_with_token_mode(.., true)`, because
//! a token-guarded answer is the only one that proves the route spoke rather than
//! an auth-none router handing 200s to every caller.

use axum::Router;
use axum::body::Body;
use axum::extract::Request;
use axum::http::HeaderMap;
use axum::http::Method;
use axum::http::StatusCode;
use axum::http::header::{CONTENT_TYPE, COOKIE};
use reasonix_config::RootEnv;
use reasonix_session::hub::{Hub, HubPaths};
use serde_json::Value;
use std::sync::Arc;
use tempfile::TempDir;
use tower::ServiceExt as _;

use crate::gate::TOKEN_COOKIE;
use crate::reach::{mark_device_reach, window_route};
use crate::refuse::{
    BAD_BODY, DEVICE_HOST_ONLY, METHOD_NOT_ALLOWED, NO_RUNTIME_OPEN, REMOTE_NOT_AVAILABLE,
};
use crate::router::{RouterConfig, build_router_with_token_mode};
use crate::test_support::tempdir;

/// A token-mode hub with no runtime open: the family's answer is hub-level, so it
/// must arrive where every other route would report `hub.no_runtime_open`.
fn surface() -> (Router, TempDir) {
    let home = tempdir();
    let state_root = home.path().join("hub");
    std::fs::create_dir_all(&state_root).expect("create the hub state root");
    let app = build_router_with_token_mode(
        Arc::new(Hub::new(HubPaths { state_root })),
        RouterConfig {
            token: "tkn".to_owned(),
            config_binding: Some(RootEnv::for_home(&home.path().to_string_lossy())),
            ..RouterConfig::default()
        },
        true,
    );
    (app, home)
}

async fn send(
    app: &Router,
    method: Method,
    path: &str,
    raw: &str,
    device: bool,
    token: bool,
) -> (StatusCode, HeaderMap, Vec<u8>) {
    let mut builder = Request::builder()
        .method(method)
        .uri(path)
        .header(CONTENT_TYPE, "application/json");
    if token {
        builder = builder.header(COOKIE, format!("{TOKEN_COOKIE}=tkn"));
    }
    let mut request = builder
        .body(Body::from(raw.to_owned()))
        .expect("static request");
    if device {
        mark_device_reach(&mut request, "d1", 1);
    }
    let response = app.clone().oneshot(request).await.expect("router call");
    let status = response.status();
    let headers = response.headers().clone();
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .expect("body reads");
    (status, headers, bytes.to_vec())
}

/// The window's own request: authenticated, unpaired.
async fn window(
    app: &Router,
    method: Method,
    path: &str,
    raw: &str,
) -> (StatusCode, HeaderMap, Vec<u8>) {
    send(app, method, path, raw, false, true).await
}

fn envelope(bytes: &[u8]) -> Value {
    serde_json::from_slice(bytes).unwrap_or(Value::Null)
}

/// The fifteen verbs the family registers over its fourteen paths, with a body
/// only the POST arms carry.
const REGISTERED: &[(&str, &str)] = &[
    ("GET", "/remotes"),
    ("POST", "/remotes"),
    ("GET", "/remotes/candidates"),
    ("GET", "/remotes/wsl"),
    ("GET", "/remotes/box/dirs"),
    ("GET", "/remotes/box/probe"),
    ("POST", "/remotes/box/workspaces"),
    ("POST", "/remotes/box/workspaces/remove"),
    ("POST", "/remotes/box/place"),
    ("POST", "/remotes/box/sessions/archive"),
    ("POST", "/remotes/box/sessions/pin"),
    ("POST", "/remotes/box/sessions/remove"),
    ("POST", "/remotes/box/sessions/viewed"),
    ("POST", "/remotes/remove"),
    ("POST", "/remotes/open"),
];

/// The refusal Go's unconfigured build writes, envelope and bytes included: a
/// frontend keys on `code`, and `params` stays absent because Go sends none.
#[tokio::test]
async fn every_registered_verb_answers_the_unconfigured_arm() {
    let (app, _home) = surface();
    for (method, path) in REGISTERED {
        let (status, headers, bytes) = window(
            &app,
            Method::from_bytes(method.as_bytes()).unwrap(),
            path,
            "{}",
        )
        .await;
        assert_eq!(
            status,
            StatusCode::NOT_IMPLEMENTED,
            "{method} {path}: {bytes:?}"
        );
        let json = envelope(&bytes);
        assert_eq!(
            json["code"], REMOTE_NOT_AVAILABLE,
            "{method} {path}: {json}"
        );
        assert_eq!(
            json["error"], "this kernel does not open panes on other machines",
            "{method} {path} changed Go's fallback sentence: {json}"
        );
        assert!(
            json.get("params").is_none(),
            "Go sends no params with this refusal: {json}"
        );
        assert_eq!(
            headers.get(CONTENT_TYPE).and_then(|v| v.to_str().ok()),
            Some("application/json; charset=utf-8"),
            "{method} {path}"
        );
        assert!(
            bytes.last() == Some(&b'\n') && bytes.len() > 2,
            "Go's encoder terminates the body with a newline: {bytes:?}"
        );
    }
}

/// A wrong method is the family's typed 405, never the hub's fallthrough: the
/// mount carries `.fallback(method_not_allowed_response)` like every other family.
#[tokio::test]
async fn a_wrong_method_on_a_family_path_answers_the_typed_405() {
    let (app, _home) = surface();
    for (method, path) in [
        (Method::DELETE, "/remotes"),
        (Method::PUT, "/remotes"),
        (Method::POST, "/remotes/candidates"),
        (Method::POST, "/remotes/wsl"),
        (Method::POST, "/remotes/box/dirs"),
        (Method::POST, "/remotes/box/probe"),
        (Method::GET, "/remotes/box/workspaces"),
        (Method::GET, "/remotes/box/workspaces/remove"),
        (Method::GET, "/remotes/box/place"),
        (Method::GET, "/remotes/box/sessions/pin"),
        (Method::PUT, "/remotes/box/sessions/archive"),
        (Method::DELETE, "/remotes/box/sessions/viewed"),
        (Method::GET, "/remotes/remove"),
        (Method::GET, "/remotes/open"),
    ] {
        let (status, _, bytes) = window(&app, method.clone(), path, "{}").await;
        let json = envelope(&bytes);
        assert_eq!(
            status,
            StatusCode::METHOD_NOT_ALLOWED,
            "{method} {path}: {json}"
        );
        assert_eq!(
            json["code"], METHOD_NOT_ALLOWED,
            "{method} {path} answered {status}, not the typed method refusal: {json}"
        );
        assert_ne!(
            json["code"], REMOTE_NOT_AVAILABLE,
            "{method} {path} answered the family refusal for a method Go never registers"
        );
    }
}

/// The one arm Go decodes before gating: a readable body reaches the refusal, a
/// body its decoder refuses answers 400 instead. This pair is the only proof the
/// order landed.
#[tokio::test]
async fn the_open_arm_decodes_before_it_refuses() {
    let (app, _home) = surface();
    for body in [
        "{}",
        r#"{"host":"box","workspace":"/srv/x"}"#,
        r#"{"unported":true}"#,
        "null",
    ] {
        let (status, _, bytes) = window(&app, Method::POST, "/remotes/open", body).await;
        let json = envelope(&bytes);
        assert_eq!(status, StatusCode::NOT_IMPLEMENTED, "body {body}: {json}");
        assert_eq!(json["code"], REMOTE_NOT_AVAILABLE, "body {body}: {json}");
    }
    let oversized = format!(r#"{{"host":"{}"}}"#, "x".repeat(1 << 16));
    for body in [
        "not json",
        "",
        "  ",
        "[1,2]",
        r#""a sentence""#,
        "{}{}",
        "{} trailing",
        oversized.as_str(),
    ] {
        let (status, _, bytes) = window(&app, Method::POST, "/remotes/open", body).await;
        let json = envelope(&bytes);
        assert_eq!(status, StatusCode::BAD_REQUEST, "body {body:?}: {json}");
        assert_eq!(json["code"], BAD_BODY, "body {body:?}: {json}");
    }
}

/// The family's other write arms gate first — `remote_book.go:44` before `:49` —
/// so a body never decides the answer, and none of them is read.
#[tokio::test]
async fn every_other_write_arm_refuses_before_it_reads_the_body() {
    let (app, _home) = surface();
    for path in [
        "/remotes",
        "/remotes/remove",
        "/remotes/box/place",
        "/remotes/box/workspaces",
        "/remotes/box/sessions/pin",
    ] {
        for body in ["not json", "", "[]"] {
            let (status, _, bytes) = window(&app, Method::POST, path, body).await;
            let json = envelope(&bytes);
            assert_eq!(
                status,
                StatusCode::NOT_IMPLEMENTED,
                "{path} with body {body:?} answered {json}, so the gate ran after the decode"
            );
            assert_eq!(json["code"], REMOTE_NOT_AVAILABLE, "{path}: {json}");
        }
    }
}

/// The rows that stay in the ports baseline must stay unanswered: mounting the
/// family may not swallow Go's remote-tree path, or the singular `/remote/relay*`
/// cluster this kernel never served.
#[tokio::test]
async fn the_paths_that_stay_unmounted_are_not_answered_by_the_family() {
    let (app, _home) = surface();
    for (method, path) in [
        (Method::GET, "/remotes/box/tree"),
        (Method::POST, "/remote/relay"),
        (Method::GET, "/remotes/box/sessions"),
    ] {
        let (status, _, bytes) = window(&app, method.clone(), path, "{}").await;
        let json = envelope(&bytes);
        assert_ne!(
            json["code"], REMOTE_NOT_AVAILABLE,
            "{method} {path} is answered by the new family, so its baseline row is a lie: {json}"
        );
        assert_ne!(
            status,
            StatusCode::NOT_IMPLEMENTED,
            "{method} {path} answered the family refusal from no mount: {json}"
        );
        assert_eq!(
            json["code"], NO_RUNTIME_OPEN,
            "{method} {path} left the hub's fallthrough: {json}"
        );
    }
}

/// The classification `reach.rs` already declares for these paths holds through
/// the router-wide stack, and the refusal is the reach table's own: auth is live
/// in this build, so an unauthenticated twin answers 401 rather than the same
/// 404 — which is what makes the device arm a reading and not a default.
#[tokio::test]
async fn a_paired_device_is_turned_away_before_the_family_answers() {
    let (app, _home) = surface();
    for (method, path) in [
        (Method::GET, "/remotes"),
        (Method::POST, "/remotes"),
        (Method::GET, "/remotes/candidates"),
        (Method::POST, "/remotes/open"),
        (Method::POST, "/remotes/box/sessions/pin"),
        (Method::GET, "/remotes/box/probe"),
    ] {
        let (status, _, bytes) = send(&app, method.clone(), path, "{}", true, true).await;
        let json = envelope(&bytes);
        assert_eq!(
            status,
            StatusCode::NOT_FOUND,
            "device {method} {path}: {json}"
        );
        assert_eq!(
            json["code"], DEVICE_HOST_ONLY,
            "device {method} {path}: {json}"
        );
    }

    // The same device request with no credential never reaches the split.
    let (status, _, bytes) = send(&app, Method::GET, "/remotes", "{}", true, false).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "{bytes:?}");

    // The window on the same host still gets the family's own answer.
    let (status, _, bytes) = window(&app, Method::GET, "/remotes", "{}").await;
    assert_eq!(status, StatusCode::NOT_IMPLEMENTED, "{bytes:?}");
    assert_eq!(envelope(&bytes)["code"], REMOTE_NOT_AVAILABLE);
}

/// The frozen reach table is the classification the mount inherits: every path
/// mounted here is a declared window route, and the one left unmounted stays
/// declared, so a later reader cannot mistake its absence for a reclassification.
#[test]
fn the_mount_matches_the_declared_window_classification() {
    for (method, path) in REGISTERED {
        assert!(
            window_route(
                &Method::from_bytes(method.as_bytes()).unwrap(),
                &path.replace("box", "{host}")
            ),
            "{method} {path} is mounted but not a declared window route"
        );
    }
    for (method, path) in [
        ("GET", "/remotes/wsl"),
        ("GET", "/remotes/{host}/tree"),
        ("POST", "/remotes"),
    ] {
        assert!(
            window_route(&Method::from_bytes(method.as_bytes()).unwrap(), path),
            "the window table lost {method} {path}"
        );
    }
}
