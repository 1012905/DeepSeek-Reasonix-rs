//! The network pane over the production router (HOST-075): the read answers the
//! proxy projection with every credential masked, and the write lands in the user
//! config file. Driven through `build_router_with_token_mode(.., true)`, because
//! an unauthenticated 200 would prove the gate never ran, not that the route spoke.
//!
//! The three password arms are pinned against the file bytes, never against the
//! response: the response is redacted by design, so it cannot show what stored.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::extract::Request;
use axum::http::Method;
use axum::http::StatusCode;
use axum::http::header::{CONTENT_TYPE, COOKIE};
use reasonix_config::RootEnv;
use reasonix_session::hub::{Hub, HubPaths};
use serde_json::Value;
use tempfile::TempDir;
use tower::ServiceExt as _;

use crate::gate::TOKEN_COOKIE;
use crate::refuse::{
    BAD_BODY, METHOD_NOT_ALLOWED, NETWORK_REJECTED, NO_RUNTIME_OPEN, SETTINGS_SAVE_FAILED,
};
use crate::router::{RouterConfig, build_router, build_router_with_token_mode};
use crate::test_support::tempdir;

fn surface(config: &str) -> (Router, TempDir, PathBuf) {
    surface_at(config, true)
}

/// A hub whose stated home is the scratch dir, so the pane reads and writes the
/// file this file created rather than the developer's live one.
fn surface_at(config: &str, token_mode: bool) -> (Router, TempDir, PathBuf) {
    let home = tempdir();
    let state_root = home.path().join("hub");
    std::fs::create_dir_all(&state_root).expect("create the hub state root");
    let path = home.path().join("config.toml");
    std::fs::write(&path, config).expect("fixture config");
    let app = router_at(home.path(), state_root, token_mode);
    (app, home, path)
}

fn router_at(home: &Path, state_root: PathBuf, token_mode: bool) -> Router {
    let hub = Arc::new(Hub::new(HubPaths { state_root }));
    let cfg = RouterConfig {
        token: "tkn".to_owned(),
        config_binding: Some(RootEnv::for_home(&home.to_string_lossy())),
        ..RouterConfig::default()
    };
    if token_mode {
        build_router_with_token_mode(hub, cfg, true)
    } else {
        build_router(hub, cfg)
    }
}

async fn call(app: &Router, method: Method, path: &str, raw: &str) -> (StatusCode, Vec<u8>) {
    send(app, method, path, raw, true).await
}

async fn send(
    app: &Router,
    method: Method,
    path: &str,
    raw: &str,
    token: bool,
) -> (StatusCode, Vec<u8>) {
    let mut builder = Request::builder()
        .method(method)
        .uri(path)
        .header(CONTENT_TYPE, "application/json");
    if token {
        builder = builder.header(COOKIE, format!("{TOKEN_COOKIE}=tkn"));
    }
    let request = builder
        .body(Body::from(raw.to_owned()))
        .expect("static request");
    let response = app.clone().oneshot(request).await.expect("router call");
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .expect("body reads");
    (status, bytes.to_vec())
}

fn body(bytes: &[u8]) -> Value {
    serde_json::from_slice(bytes).unwrap_or(Value::Null)
}

fn code(bytes: &[u8]) -> String {
    body(bytes)["code"].as_str().unwrap_or_default().to_owned()
}

/// A custom proxy stored in both shapes the config allows: credentials inside the
/// URL, and the structured server/port/user/password block.
const STORED: &str = r#"
[network]
proxy_mode = "custom"
proxy_url = "socks5://ada:urlpass@127.0.0.1:7890"
no_proxy = "localhost"

[network.proxy]
type = "socks5"
server = "proxy.corp"
port = 7891
username = "ada"
password = "storedpass"
"#;

/// The shell's mirror (`src/port/network.ts`), which wire-parity compares field
/// for field against what this build sends.
const SHELL_FIELDS: &[&str] = &[
    "mode",
    "url",
    "noProxy",
    "type",
    "server",
    "port",
    "username",
    "hasPassword",
    "effective",
    "direct",
    "endpoint",
];

#[tokio::test]
async fn the_read_answers_the_projection_with_every_credential_masked() {
    let (app, _home, _path) = surface(STORED);
    let (status, bytes) = call(&app, Method::GET, "/network", "").await;
    assert_eq!(status, StatusCode::OK);
    let text = String::from_utf8_lossy(&bytes).into_owned();
    assert!(!text.contains("urlpass"), "the URL secret leaked: {text}");
    assert!(
        !text.contains("storedpass"),
        "the field secret leaked: {text}"
    );
    let got = body(&bytes);
    assert_eq!(got["mode"], "custom");
    assert_eq!(got["url"], "socks5://ada:••••@127.0.0.1:7890");
    assert_eq!(got["noProxy"], "localhost");
    assert_eq!(got["type"], "socks5");
    assert_eq!(got["server"], "proxy.corp");
    assert_eq!(got["port"], 7891);
    assert_eq!(got["username"], "ada");
    assert_eq!(got["hasPassword"], true);
    // Go's `Summary` runs `redactURL`, which drops the password outright rather
    // than masking it, so the sentence carries the user and host only.
    assert_eq!(got["effective"], "custom (socks5://ada@127.0.0.1:7890)");
    assert!(got.get("password").is_none(), "the secret is not a field");
}

#[tokio::test]
async fn the_projection_sends_no_field_the_shell_cannot_read() {
    let (app, _home, _path) = surface(STORED);
    let (_status, bytes) = call(&app, Method::GET, "/network", "").await;
    let got = body(&bytes);
    let fields: Vec<&str> = got
        .as_object()
        .expect("object body")
        .keys()
        .map(|key| key.as_str())
        .collect();
    for field in &fields {
        assert!(
            SHELL_FIELDS.contains(field),
            "the kernel sends {field}, which src/port/network.ts does not declare"
        );
    }
    for required in ["mode", "effective"] {
        assert!(fields.contains(&required), "{required} is never optional");
    }
}

#[tokio::test]
async fn a_wrong_method_answers_the_typed_not_allowed() {
    let (app, _home, _path) = surface("");
    for method in [Method::PUT, Method::DELETE, Method::PATCH] {
        let (status, bytes) = call(&app, method.clone(), "/network", "{}").await;
        assert_eq!(
            status,
            StatusCode::METHOD_NOT_ALLOWED,
            "{method}: {}",
            String::from_utf8_lossy(&bytes)
        );
        assert_eq!(code(&bytes), METHOD_NOT_ALLOWED);
    }
}

/// Go's `control/network.go:37-40`: an unreadable config is a 200 carrying mode
/// `auto` and the one sentence, not an error the pane cannot render.
#[tokio::test]
async fn an_unreadable_config_answers_the_fallback_projection() {
    let (app, _home, _path) = surface("proxy_mode = [");
    let (status, bytes) = call(&app, Method::GET, "/network", "").await;
    assert_eq!(
        status,
        StatusCode::OK,
        "{}",
        String::from_utf8_lossy(&bytes)
    );
    let got = body(&bytes);
    assert_eq!(got["mode"], "auto");
    assert_eq!(got["effective"], "读不到配置");
    assert_eq!(got.get("url"), None);
    assert_eq!(got.get("hasPassword"), None);
}

#[tokio::test]
async fn a_stored_password_lands_in_the_user_config_and_reads_back_masked() {
    let (app, _home, path) = surface("");
    let (status, bytes) = call(
        &app,
        Method::POST,
        "/network",
        r#"{"mode":"custom","type":"http","server":"proxy.corp","port":8080,
           "username":"ada","password":"freshpass"}"#,
    )
    .await;
    assert_eq!(
        status,
        StatusCode::OK,
        "{}",
        String::from_utf8_lossy(&bytes)
    );
    let written = std::fs::read_to_string(&path).expect("config after the save");
    assert!(
        written.contains("freshpass"),
        "the secret never reached the user config: {written}"
    );
    assert!(written.contains("proxy_mode = \"custom\""));
    assert!(written.contains("server = \"proxy.corp\""));
    let got = body(&bytes);
    assert_eq!(got["hasPassword"], true);
    assert_eq!(got["effective"], "custom (http://ada@proxy.corp:8080)");
    assert!(
        !String::from_utf8_lossy(&bytes).contains("freshpass"),
        "the write echoed the secret it stored"
    );
}

#[tokio::test]
async fn an_empty_password_keeps_the_stored_secret() {
    let (app, _home, path) = surface(STORED);
    let (status, bytes) = call(
        &app,
        Method::POST,
        "/network",
        r#"{"mode":"custom","type":"socks5","server":"proxy.corp","port":7891,
           "username":"ada","password":""}"#,
    )
    .await;
    assert_eq!(
        status,
        StatusCode::OK,
        "{}",
        String::from_utf8_lossy(&bytes)
    );
    let written = std::fs::read_to_string(&path).expect("config after the save");
    assert!(
        written.contains("storedpass"),
        "an untouched password arm dropped it: {written}"
    );
}

#[tokio::test]
async fn clear_password_removes_the_stored_secret_from_the_file() {
    let (app, _home, path) = surface(STORED);
    let (status, bytes) = call(
        &app,
        Method::POST,
        "/network",
        r#"{"mode":"custom","type":"socks5","server":"proxy.corp","port":7891,
           "username":"ada","clearPassword":true}"#,
    )
    .await;
    assert_eq!(
        status,
        StatusCode::OK,
        "{}",
        String::from_utf8_lossy(&bytes)
    );
    let written = std::fs::read_to_string(&path).expect("config after the save");
    assert!(
        !written.contains("storedpass"),
        "the clear arm left it in the file: {written}"
    );
    assert_eq!(body(&bytes)["hasPassword"], Value::Null);
}

/// A proxy that will not compose is the user's to fix, so it keeps Go's 400
/// `network.rejected`. Two shapes are rejected: one whose error names the scheme
/// only, and one whose error quotes the whole line, which is where a credential
/// would ride out of the refusal if the detail were not masked.
#[tokio::test]
async fn a_rejected_composition_answers_network_rejected_with_a_masked_detail() {
    for url in [
        "ftp://ada:secret@proxy.corp:21",
        "ada:secret@proxy.example:8080",
    ] {
        let (app, _home, path) = surface("");
        let (status, bytes) = call(
            &app,
            Method::POST,
            "/network",
            &format!(r#"{{"mode":"custom","url":"{url}"}}"#),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{url}");
        assert_eq!(code(&bytes), NETWORK_REJECTED, "{url}");
        let text = String::from_utf8_lossy(&bytes).into_owned();
        assert!(!text.contains("secret"), "{url}: {text}");
        let written = std::fs::read_to_string(&path).expect("config after the refusal");
        assert!(
            !written.contains("proxy.example") && !written.contains("proxy.corp"),
            "the rejected proxy was persisted anyway: {written}"
        );
    }
}

#[tokio::test]
async fn a_body_that_does_not_decode_answers_bad_body() {
    let (app, _home, path) = surface("");
    let (status, bytes) = call(&app, Method::POST, "/network", "{\"mode\": ").await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(code(&bytes), BAD_BODY);
    assert_eq!(
        std::fs::read_to_string(&path).expect("config"),
        "",
        "a refused body wrote the config"
    );
}

/// Go folds a failed disk write into the same 400 as a bad proxy; this build keeps
/// the shared save-failure identity and its status instead, because the input was
/// fine and only the file is not.
#[tokio::test]
async fn a_write_the_file_refused_does_not_blame_the_user() {
    let home = tempdir();
    let state_root = home.path().join("hub");
    std::fs::create_dir_all(&state_root).expect("create the hub state root");
    // A directory standing where the config file goes: the write cannot land, and
    // no permission trick is needed to make that hold on Windows.
    std::fs::create_dir_all(home.path().join("config.toml")).expect("occupy the config path");
    let app = router_at(home.path(), state_root, true);
    let (status, bytes) = call(&app, Method::POST, "/network", r#"{"mode":"off"}"#).await;
    let got = body(&bytes);
    assert_ne!(
        got["code"], NETWORK_REJECTED,
        "a write failure read as the user's mistake: {got}"
    );
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{got}");
    assert_eq!(got["code"], SETTINGS_SAVE_FAILED);
}

/// The other side of that arm: a config that simply is not there yet is not an
/// unreadable one. Go's loader skips a missing file (`statConfigPath`) and
/// answers defaults, and this projection keeps that under the strict read.
#[tokio::test]
async fn an_absent_config_answers_the_default_projection_and_not_the_fallback() {
    let home = tempdir();
    let state_root = home.path().join("hub");
    std::fs::create_dir_all(&state_root).expect("create the hub state root");
    let app = router_at(home.path(), state_root, true);
    let (status, bytes) = call(&app, Method::GET, "/network", "").await;
    assert_eq!(status, StatusCode::OK);
    let got = body(&bytes);
    assert_eq!(got["mode"], "auto");
    assert_ne!(got["effective"], "读不到配置", "{got}");
    assert_eq!(got["effective"], "auto (env)");
}

/// A configured provider whose proxy setting cannot be read as an address. The
/// diagnose walks no socket for it: the machine stops at the proxy row.
const PROBED: &str = r#"
default_model = "deepseek/chat"

[[providers]]
name = "deepseek"
kind = "openai"
base_url = "https://api.example.test"
models = ["chat"]

[network]
proxy_mode = "custom"
proxy_url = "ftp://proxy.example.test:21"
"#;

/// The mount's own proof (Go `serve/network.go:37-43`): the verb answers on the
/// machine mux, and its body is ignored rather than decoded, so the shell's
/// empty POST cannot be turned into a `bad_body` by a lenient reader.
#[tokio::test]
async fn the_diagnose_post_answers_the_probe_machine_and_never_reads_its_body() {
    let (app, _home, _path) = surface(STORED);
    for raw in ["", "{}", "not json at all"] {
        let (status, bytes) = call(&app, Method::POST, "/network/diagnose", raw).await;
        assert_eq!(status, StatusCode::OK, "body {raw:?}");
        let got = body(&bytes);
        assert_ne!(code(&bytes), BAD_BODY, "the handler decoded {raw:?}: {got}");
        let probes = got["probes"].as_array().expect("a probes array");
        assert!(
            !probes.is_empty(),
            "an empty probe list reads as a ported feature"
        );
        // `STORED` configures no model, so Go's caller returns the single
        // no-provider row and never asks a credential.
        assert_eq!(probes.len(), 1, "{got}");
        assert_eq!(probes[0]["step"], "proxy");
        assert_eq!(probes[0]["code"], "net.no_provider");
        assert_eq!(probes[0]["ok"], false);
    }
}

/// The auth row rides a walk that reached a green last layer and nothing else
/// (Go `control/network.go:103-106`). An unusable proxy ends the walk at the
/// proxy row, so no credential was asked and none may be reported as rejected.
#[tokio::test]
async fn the_auth_row_is_owed_only_behind_a_walk_that_reached_a_green_layer() {
    let (app, _home, _path) = surface(PROBED);
    let (status, bytes) = call(&app, Method::POST, "/network/diagnose", "").await;
    assert_eq!(status, StatusCode::OK);
    let got = body(&bytes);
    let probes = got["probes"].as_array().expect("a probes array");
    assert_eq!(
        probes.len(),
        1,
        "the walk did not stop at the proxy row: {probes:?}"
    );
    assert_eq!(probes[0]["step"], "proxy");
    assert_eq!(probes[0]["ok"], false);
    assert_eq!(probes[0]["adviceCode"], "net.proxy.invalid");
    assert!(
        !probes.iter().any(|row| row["step"] == "auth"),
        "a credential was asked below a broken proxy: {probes:?}"
    );
}

/// A config this pane cannot read is a row, not a refusal: the verb's whole
/// contract is that it always answers 200 and the pane colors the failure.
#[tokio::test]
async fn an_unreadable_config_is_answered_as_a_row_and_not_a_refusal() {
    let home = tempdir();
    let state_root = home.path().join("hub");
    std::fs::create_dir_all(&state_root).expect("create the hub state root");
    std::fs::write(home.path().join("config.toml"), "[network\n").expect("broken fixture");
    let app = router_at(home.path(), state_root, true);
    let (status, bytes) = call(&app, Method::POST, "/network/diagnose", "").await;
    assert_eq!(
        status,
        StatusCode::OK,
        "{}",
        String::from_utf8_lossy(&bytes)
    );
    let got = body(&bytes);
    let probes = got["probes"].as_array().expect("a probes array");
    assert_eq!(probes[0]["code"], "net.config.unreadable", "{probes:?}");
    assert_eq!(probes[0]["step"], "proxy");
    assert!(
        !probes[0]["params"]["error"].is_null(),
        "the row carries no reading of what failed: {probes:?}"
    );
}

/// The real negative for this family, replacing the vacuous unmounted pin: the
/// hub mounts the POST only (`hub_settings.go:33`), so any other verb on the
/// diagnose path is the family's typed 405 rather than the hub's fallthrough,
/// and the sibling's own method routing is untouched.
#[tokio::test]
async fn a_method_the_network_family_does_not_register_answers_the_typed_405() {
    let (app, _home, _path) = surface(STORED);
    for method in [Method::GET, Method::DELETE, Method::PUT] {
        let (status, bytes) = call(&app, method.clone(), "/network/diagnose", "").await;
        assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED, "{method}");
        assert_eq!(code(&bytes), METHOD_NOT_ALLOWED, "{method}: {bytes:?}");
    }
    let (status, bytes) = call(&app, Method::DELETE, "/network", "").await;
    assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED);
    assert_eq!(code(&bytes), METHOD_NOT_ALLOWED, "{bytes:?}");
}

/// The verb rides the machine mux with its family, so a window that never
/// opened a runtime still gets the probe answer rather than the hub fallthrough.
#[tokio::test]
async fn the_diagnose_answers_with_no_runtime_open() {
    let (app, _home, _path) = surface(STORED);
    let (status, bytes) = call(&app, Method::POST, "/network/diagnose", "").await;
    assert_ne!(
        code(&bytes),
        NO_RUNTIME_OPEN,
        "{}",
        String::from_utf8_lossy(&bytes)
    );
    assert_ne!(code(&bytes), NETWORK_REJECTED);
    assert_eq!(status, StatusCode::OK);
}

/// The probe never re-masks a proxy in its own words: Go spells the `via` row
/// with `RedactProxyURL` (`diagnose.go:141,:146`), which keeps the username and
/// stars the password, exactly what `GET /network` already answers. Only the
/// config's own decision is asked here, so no socket is opened and the dialable
/// endpoint still carries the secret the transport needs.
#[test]
fn the_plan_masks_the_proxy_the_way_the_settings_read_does() {
    use reasonix_provider::diagnose::{Diagnosis, ProxyDecision};

    let home = tempdir();
    let path = home.path().join("config.toml");
    std::fs::write(&path, STORED).expect("fixture config");
    let config = reasonix_config::Config::load_strict(&[path.as_path()]).expect("fixture parses");
    let (plan, dialed) = super::proxy_plan(&config, "https://api.example.test");
    let Diagnosis::Walk { proxy, .. } = plan else {
        panic!("a stored proxy must walk: {plan:?}");
    };
    let ProxyDecision::Via { endpoint, redacted } = proxy else {
        panic!("`STORED` configures a custom proxy: {proxy:?}");
    };
    assert_eq!(redacted, "socks5://ada:••••@127.0.0.1:7890");
    assert!(!redacted.contains("urlpass"), "{redacted}");
    assert_eq!(endpoint.password, "urlpass", "the dial lost its credential");
    let dialed = dialed.expect("a via decision dials through the proxy");
    assert_eq!((dialed.host.as_str(), dialed.port), ("127.0.0.1", 7890));
}

/// Auth is live in this build, so the credential decides before the route speaks.
/// The same mount behind `build_router` (auth none) answers 200, which is why this
/// pin cannot ride the plain builder.
#[tokio::test]
async fn an_unauthenticated_call_is_refused_before_the_route_answers() {
    let (app, _home, _path) = surface(STORED);
    for (method, path) in [
        (Method::GET, "/network"),
        (Method::POST, "/network"),
        (Method::POST, "/network/diagnose"),
    ] {
        let (status, bytes) = send(&app, method.clone(), path, "{}", false).await;
        assert_eq!(
            status,
            StatusCode::UNAUTHORIZED,
            "unauthenticated {method} {path}: {}",
            String::from_utf8_lossy(&bytes)
        );
    }
    let (status, bytes) = call(&app, Method::GET, "/network", "").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body(&bytes)["mode"], "custom");

    // The control that makes the 401 a reading: the same mount built with auth
    // none answers the pane, so nothing was unmounted underneath it.
    let (open, _home, _path) = surface_at(STORED, false);
    let (status, bytes) = send(&open, Method::GET, "/network", "", false).await;
    assert_eq!(status, StatusCode::OK, "{bytes:?}");
}

#[tokio::test]
async fn the_pane_answers_with_no_runtime_open() {
    let (app, _home, _path) = surface(STORED);
    for (method, raw) in [(Method::GET, ""), (Method::POST, r#"{"mode":"off"}"#)] {
        let (status, bytes) = call(&app, method.clone(), "/network", raw).await;
        assert_ne!(
            code(&bytes),
            NO_RUNTIME_OPEN,
            "{method} fell through to the hub: {}",
            String::from_utf8_lossy(&bytes)
        );
        assert_eq!(status, StatusCode::OK, "{method}");
    }
}
