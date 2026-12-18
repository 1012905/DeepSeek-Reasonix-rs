//! The three preset reads through the production router (HOST-078). Every case
//! runs over `build_router_with_token_mode(.., true)`: an auth-none router hands
//! 200s to callers the kernel never admitted, which would read as a mounted
//! route when it is only an open one.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::extract::Request;
use axum::http::Method;
use axum::http::StatusCode;
use axum::http::header::CONTENT_TYPE;
use axum::http::header::COOKIE;
use reasonix_config::RootEnv;
use reasonix_contract::agentcomposition::{self as composition, Definition};
use reasonix_session::hub::{Hub, HubPaths};
use reasonix_state::agentpreset::write_json_file;
use serde_json::Value;
use tempfile::TempDir;
use tower::ServiceExt as _;

use crate::gate::TOKEN_COOKIE;
use crate::refuse::{
    INTERNAL_FAILED, METHOD_NOT_ALLOWED, PRESET_INVALID, PRESET_NOT_FOUND, PRESET_UNAVAILABLE,
};
use crate::router::{RouterConfig, build_router_with_token_mode};
use crate::test_support::tempdir;

fn definition(id: &str) -> Definition {
    let mut d = composition::builtins()
        .into_iter()
        .next()
        .expect("a built-in preset");
    d.id = id.to_owned();
    d
}

fn user_definitions(state: &Path) -> PathBuf {
    state.join("agent-presets").join("definitions")
}

fn plant(state: &Path, name: &str, id: &str) {
    let dir = user_definitions(state);
    fs::create_dir_all(&dir).expect("definitions directory");
    write_json_file(&dir.join(format!("{name}.json")), &definition(id)).expect("planted");
}

/// A token-mode hub whose state root is `home/hub`, so the store's user scope is
/// `home/hub/agent-presets` and no runtime makes a project scope readable.
fn surface() -> (Router, PathBuf, TempDir) {
    let home = tempdir();
    let state_root = home.path().join("hub");
    fs::create_dir_all(&state_root).expect("create the hub state root");
    let app = build_router_with_token_mode(
        Arc::new(Hub::new(HubPaths {
            state_root: state_root.clone(),
        })),
        RouterConfig {
            token: "tkn".to_owned(),
            config_binding: Some(RootEnv::for_home(&home.path().to_string_lossy())),
            ..RouterConfig::default()
        },
        true,
    );
    (app, state_root, home)
}

async fn send(app: &Router, method: Method, path: &str, token: bool) -> (StatusCode, Vec<u8>) {
    let mut builder = Request::builder().method(method).uri(path);
    if token {
        builder = builder.header(COOKIE, format!("{TOKEN_COOKIE}=tkn"));
    }
    // The gate's content-type arm (`auth.rs:757`) answers 415 before routing,
    // so a verb-only request would never reach the handler the test is about;
    // every shell write declares JSON (`sse_boundary.ts:13-17`).
    let builder = builder.header(CONTENT_TYPE, "application/json");
    let request = builder.body(Body::from("{}")).expect("static request");
    let response = app.clone().oneshot(request).await.expect("router call");
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .expect("read body")
        .to_vec();
    (status, bytes)
}

async fn body_json(app: &Router, path: &str) -> Value {
    let (status, bytes) = send(app, Method::GET, path, true).await;
    assert_eq!(
        status,
        StatusCode::OK,
        "{path}: {}",
        String::from_utf8_lossy(&bytes)
    );
    serde_json::from_slice(&bytes).expect("a JSON body")
}

fn envelope(bytes: &[u8]) -> Value {
    serde_json::from_slice(bytes).expect("a refusal envelope")
}

#[tokio::test]
async fn the_catalog_merges_builtins_and_declarations_in_identity_order() {
    let (app, state, _home) = surface();
    plant(&state, "zeta", "user:zeta");
    plant(&state, "alpha", "user:alpha");

    let body = body_json(&app, "/agent-presets").await;
    let ids: Vec<&str> = body["presets"]
        .as_array()
        .expect("presets")
        .iter()
        .map(|v| v["definition"]["id"].as_str().expect("an id"))
        .collect();
    let mut expected: Vec<String> = composition::builtins().into_iter().map(|d| d.id).collect();
    expected.extend(["user:alpha".to_owned(), "user:zeta".to_owned()]);
    expected.sort();
    assert_eq!(ids, expected, "the listing order is the identity order");
    assert_eq!(body["default"], "builtin:general");
    assert_eq!(body["diagnostics"].as_array().expect("array").len(), 0);
    assert!(
        body.get("modules").is_none(),
        "no inventory producer exists"
    );
}

#[tokio::test]
async fn a_corrupt_declaration_is_a_diagnostic_and_not_a_server_error() {
    let (app, state, _home) = surface();
    let dir = user_definitions(&state);
    fs::create_dir_all(&dir).expect("definitions");
    fs::write(dir.join("bad.json"), br#"{"schemaVersion":"nope"}"#).expect("broken");
    plant(&state, "alpha", "user:alpha");

    let (status, bytes) = send(&app, Method::GET, "/agent-presets", true).await;
    assert_eq!(
        status,
        StatusCode::OK,
        "{}",
        String::from_utf8_lossy(&bytes)
    );
    let body: Value = serde_json::from_slice(&bytes).expect("a JSON body");
    let reported = body["diagnostics"]
        .as_array()
        .expect("diagnostics")
        .iter()
        .find(|d| d["module"] == "user:bad")
        .expect("a corrupt declaration was dropped silently");
    assert_eq!(reported["code"], "agent_composition.invalid");
    assert!(
        body["presets"]
            .as_array()
            .expect("presets")
            .iter()
            .any(|v| v["definition"]["id"] == "user:alpha"),
        "one broken file emptied the catalog"
    );
}

#[tokio::test]
async fn one_identity_answers_the_definition_and_the_contracts_revision() {
    let (app, state, _home) = surface();
    plant(&state, "alpha", "user:alpha");

    let body = body_json(&app, "/agent-presets/user:alpha").await;
    assert_eq!(body["definition"]["id"], "user:alpha");
    let decoded: Definition =
        serde_json::from_value(body["definition"].clone()).expect("a readable definition");
    let revision = body["revision"].as_str().expect("a revision string");
    assert_eq!(revision, composition::revision(&decoded));
    assert_eq!(revision, composition::digest(&decoded));
    assert_eq!(
        body.as_object().expect("object").keys().collect::<Vec<_>>(),
        vec!["definition", "revision"],
        "Go answers exactly these two keys"
    );
}

#[tokio::test]
async fn the_export_answers_a_document_the_decoder_accepts() {
    let (app, state, _home) = surface();
    plant(&state, "alpha", "user:alpha");

    let (status, bytes) = send(&app, Method::GET, "/agent-presets/user:alpha/export", true).await;
    assert_eq!(status, StatusCode::OK);
    let decoded = composition::decode(&bytes).expect("the export round-trips through decode");
    assert_eq!(decoded.id, "user:alpha");
    let body: Value = serde_json::from_slice(&bytes).expect("a JSON body");
    assert!(
        body.get("revision").is_none(),
        "the export is a Definition, not a Version"
    );
    let version = body_json(&app, "/agent-presets/user:alpha").await;
    assert_eq!(version["definition"], body, "export and read disagree");
}

#[tokio::test]
async fn the_builtin_scope_reads_and_an_unknown_identity_is_a_typed_404() {
    let (app, _state, _home) = surface();

    let built_in = body_json(&app, "/agent-presets/builtin:general").await;
    assert_eq!(built_in["definition"]["id"], "builtin:general");

    let (status, bytes) = send(&app, Method::GET, "/agent-presets/user:gone", true).await;
    assert_eq!(
        status,
        StatusCode::NOT_FOUND,
        "{}",
        String::from_utf8_lossy(&bytes)
    );
    assert_eq!(envelope(&bytes)["code"], PRESET_NOT_FOUND);
}

/// Go's read handlers answer by scanning the catalog (`agent_presets.go:32-40`,
/// `:170-179`), so every identity the catalog does not list — an escaping
/// spelling included — folds into the one 404 arm, and nothing is opened to find
/// out. The distinct jail refusals live one seam down, where the store still
/// knows which arm it took (`agentpreset::jail_tests`).
#[tokio::test]
async fn no_spelling_of_a_path_escapes_the_definitions_directory() {
    let (app, state, _home) = surface();
    let outside = state.parent().expect("hub parent").join("escape.json");
    let decoy = serde_json::to_vec(&definition("user:escape")).expect("decoy encoding");
    fs::write(&outside, &decoy).expect("decoy outside the root");
    plant(&state, "safe", "user:safe");

    for hostile in [
        // `..` in every one-segment spelling, absolute, a leading dash, a device
        // name. A separator spelling is not one segment, so it is pinned below.
        "user:%2e%2e%2fe",
        "user:..%2Fe",
        "user:..",
        "user:%2fetc%2fpasswd",
        "user:C:%5cwindows%5ca",
        "user:-escape",
        "builtin:none",
    ] {
        let (status, bytes) = send(
            &app,
            Method::GET,
            &format!("/agent-presets/{hostile}"),
            true,
        )
        .await;
        assert_eq!(
            status,
            StatusCode::NOT_FOUND,
            "{hostile}: {status} {}",
            String::from_utf8_lossy(&bytes)
        );
        assert_eq!(envelope(&bytes)["code"], PRESET_NOT_FOUND, "{hostile}");
        let (export, export_body) = send(
            &app,
            Method::GET,
            &format!("/agent-presets/{hostile}/export"),
            true,
        )
        .await;
        assert_eq!(
            export,
            StatusCode::NOT_FOUND,
            "{hostile} export: {}",
            String::from_utf8_lossy(&export_body)
        );
        assert!(
            !String::from_utf8_lossy(&export_body).contains("user:escape"),
            "the export served the file outside the root"
        );
    }

    // A separator spelling is more than one path segment, so no mounted pattern
    // matches it and the hub's default answers; Go's ServeMux cleans `..` before
    // matching, so there the same request reaches the handler as an unknown id.
    for path in [
        "/agent-presets/user:../../escape",
        "/agent-presets/user:../../escape/export",
    ] {
        let (status, bytes) = send(&app, Method::GET, path, true).await;
        assert!(
            !status.is_success(),
            "{path}: a separator spelling answered {status}"
        );
        assert!(
            !String::from_utf8_lossy(&bytes).contains("user:escape"),
            "{path}: served the file outside the root"
        );
    }

    assert_eq!(fs::read(&outside).expect("decoy readable"), decoy);
    let catalog = body_json(&app, "/agent-presets").await;
    let declared: Vec<&str> = catalog["presets"]
        .as_array()
        .expect("array")
        .iter()
        .map(|v| v["definition"]["id"].as_str().expect("an id"))
        .filter(|id| !id.starts_with("builtin:"))
        .collect();
    assert_eq!(declared, vec!["user:safe"], "an escaping name was listed");
}

/// The one HTTP-visible arm of the jail: a name the listing finds but the
/// confined read refuses still reaches the catalog as a `Diagnostic` with the
/// invalid identity, and its body is never served as a preset.
#[tokio::test]
async fn a_declaration_the_jail_refuses_is_a_diagnostic_and_never_a_body() {
    let (app, state, _home) = surface();
    let dir = user_definitions(&state);
    fs::create_dir_all(&dir).expect("definitions directory");
    let body = serde_json::to_vec(&definition("user:evil")).expect("encoded");
    fs::write(dir.join("-evil.json"), &body).expect("planted under a refused name");

    let catalog = body_json(&app, "/agent-presets").await;
    let reported = catalog["diagnostics"]
        .as_array()
        .expect("diagnostics")
        .iter()
        .find(|d| d["module"] == "user:-evil")
        .expect("a refused declaration vanished from the catalog");
    assert_eq!(reported["code"], PRESET_INVALID);
    assert!(
        catalog["presets"]
            .as_array()
            .expect("presets")
            .iter()
            .all(|v| v["definition"]["id"] != "user:evil"),
        "the refused declaration was listed as a preset"
    );

    let (status, bytes) = send(&app, Method::GET, "/agent-presets/user:-evil", true).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert!(!String::from_utf8_lossy(&bytes).contains("user:evil"));
}

#[tokio::test]
async fn a_built_in_is_read_only_and_a_torn_settings_file_is_the_internal_arm() {
    let (app, state, _home) = surface();
    let dir = state.join("agent-presets");
    fs::create_dir_all(&dir).expect("user directory");
    fs::write(
        dir.join("settings.json"),
        br#"{"default":"builtin:general"}"#,
    )
    .expect("settings");
    let body = body_json(&app, "/agent-presets").await;
    assert_eq!(body["default"], "builtin:general");
    assert_eq!(
        body["diagnostics"]
            .as_array()
            .expect("array")
            .iter()
            .filter(|d| d["code"] == PRESET_UNAVAILABLE)
            .count(),
        0
    );

    fs::write(dir.join("settings.json"), b"{\"default\":").expect("torn settings");
    let (status, bytes) = send(&app, Method::GET, "/agent-presets", true).await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(envelope(&bytes)["code"], INTERNAL_FAILED);
}

#[tokio::test]
async fn a_wrong_method_on_a_mounted_read_answers_the_typed_405() {
    let (app, state, _home) = surface();
    plant(&state, "alpha", "user:alpha");

    for (method, path) in [
        (Method::POST, "/agent-presets"),
        (Method::PUT, "/agent-presets"),
        (Method::DELETE, "/agent-presets/user:alpha"),
        (Method::POST, "/agent-presets/user:alpha"),
        (Method::POST, "/agent-presets/user:alpha/export"),
    ] {
        let (status, bytes) = send(&app, method.clone(), path, true).await;
        assert_eq!(
            status,
            StatusCode::METHOD_NOT_ALLOWED,
            "{method} {path}: {}",
            String::from_utf8_lossy(&bytes)
        );
        assert_eq!(envelope(&bytes)["code"], METHOD_NOT_ALLOWED);
    }
}

/// Go gates the mutations host-side and grant-gated; this slice mounts the reads
/// alone, so no verb may change what the store holds.
#[tokio::test]
async fn the_write_verbs_and_the_composition_pair_answer_nothing() {
    let (app, state, _home) = surface();

    for (method, path) in [
        (Method::POST, "/agent-presets"),
        (Method::DELETE, "/agent-presets/user:new"),
        (Method::POST, "/agent-presets/default"),
        (Method::POST, "/agent-presets/import"),
        (Method::GET, "/agent-composition"),
        (Method::POST, "/agent-composition"),
    ] {
        let (status, _) = send(&app, method.clone(), path, true).await;
        assert!(
            !status.is_success(),
            "{method} {path} answered {status} from an unmounted verb"
        );
    }
    assert!(
        !user_definitions(&state).join("new.json").exists(),
        "an unmounted write created a declaration"
    );
    assert!(
        !state.join("agent-presets").join("settings.json").exists(),
        "an unmounted write edited the default"
    );
}

#[tokio::test]
async fn a_caller_without_the_launch_credential_never_reads_the_catalog() {
    let (app, state, _home) = surface();
    plant(&state, "alpha", "user:alpha");

    let (status, _) = send(&app, Method::GET, "/agent-presets", false).await;
    assert!(!status.is_success(), "an unauthenticated read succeeded");
    assert_ne!(status, StatusCode::OK);
}
