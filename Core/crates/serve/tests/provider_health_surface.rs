//! `POST /providers/health` through the production router: the mount, the grant
//! in front of it, and the arms the reading is built from that answer without a
//! socket. Go registers the probe beside its settings pane and gates it on
//! `providerEdit`, so a window that was not opened for provider editing has to
//! see 403 here rather than a reading, and a source that is not saved has to see
//! the 404 that names it.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::http::Method;
use axum::http::header::{CONTENT_TYPE, COOKIE};
use reasonix_serve::gate::TOKEN_COOKIE;
use reasonix_serve::host_grants::HostGrants;
use reasonix_serve::refuse::{NOT_FOUND, PROVIDER_EDITING_DISABLED};
use reasonix_serve::router::{RouterConfig, build_router};
use reasonix_session::hub::{Hub, HubPaths};
use tempfile::TempDir;
use tower::ServiceExt as _;

fn scratch(name: &str) -> TempDir {
    let base = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../target/test-tmp");
    std::fs::create_dir_all(&base).expect("create test-tmp base");
    tempfile::Builder::new()
        .prefix(name)
        .tempdir_in(&base)
        .expect("create health test temp dir")
}

struct Surface {
    app: Router,
    config: PathBuf,
    _scratch: TempDir,
}

fn surface(name: &str, grants: HostGrants, config: &str) -> Surface {
    let scratch = scratch(name);
    let path = scratch.path().join("config.toml");
    std::fs::write(&path, config).expect("seed the config");
    let app = build_router(
        Arc::new(Hub::new(HubPaths {
            state_root: scratch.path().to_path_buf(),
        })),
        RouterConfig {
            token: "tkn".to_owned(),
            config_path: Some(path.clone()),
            grants,
            ..RouterConfig::default()
        },
    );
    Surface {
        app,
        config: path,
        _scratch: scratch,
    }
}

async fn ask(
    app: &Router,
    method: Method,
    path: &str,
    body: &str,
    device: bool,
) -> (u16, serde_json::Value) {
    let mut request = axum::extract::Request::builder()
        .method(method)
        .uri(path)
        .header(COOKIE, format!("{TOKEN_COOKIE}=tkn"))
        .header(CONTENT_TYPE, "application/json")
        .body(Body::from(body.to_owned()))
        .expect("static request");
    if device {
        reasonix_serve::reach::mark_device_reach(&mut request, "d1", 1);
    }
    let response = app.clone().oneshot(request).await.expect("router call");
    let status = response.status().as_u16();
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .expect("body reads");
    (status, serde_json::from_slice(&bytes).unwrap_or_default())
}

async fn ask_raw(app: &Router, body: &str) -> (u16, String) {
    let request = axum::extract::Request::builder()
        .method(Method::POST)
        .uri("/providers/health")
        .header(COOKIE, format!("{TOKEN_COOKIE}=tkn"))
        .header(CONTENT_TYPE, "application/json")
        .body(Body::from(body.to_owned()))
        .expect("static request");
    let response = app.clone().oneshot(request).await.expect("router call");
    let status = response.status().as_u16();
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .expect("body reads");
    (
        status,
        String::from_utf8(bytes.to_vec()).expect("utf-8 json"),
    )
}

fn config_bytes(path: &Path) -> Vec<u8> {
    std::fs::read(path).expect("config reads")
}

/// One saved source per arm the reading can reach without a socket: a key the
/// slot does not hold, the same source with a balance endpoint declared, and a
/// wire with no listing to read.
const SOURCES: &str = concat!(
    "[[providers]]\n",
    "name = \"keyless\"\n",
    "kind = \"openai\"\n",
    "base_url = \"https://api.deepseek.com\"\n",
    "models = [\"deepseek-chat\"]\n",
    "api_key_env = \"REASONIX_PPH_ABSENT_SLOT\"\n\n",
    "[[providers]]\n",
    "name = \"walleted\"\n",
    "kind = \"openai\"\n",
    "base_url = \"https://api.deepseek.com\"\n",
    "models = [\"deepseek-chat\"]\n",
    "api_key_env = \"REASONIX_PPH_ABSENT_SLOT\"\n",
    "balance_url = \"https://api.deepseek.com/user/balance\"\n\n",
    "[[providers]]\n",
    "name = \"relay\"\n",
    "kind = \"gemini\"\n",
    "base_url = \"https://relay.example.invalid\"\n",
    "models = [\"gemini-pro\"]\n",
);

fn pane(enabled: bool) -> String {
    format!(
        "{SOURCES}\n[desktop]\nprovider_health_checks = {}\n",
        if enabled { "true" } else { "false" }
    )
}

fn granted() -> HostGrants {
    HostGrants::NONE.allow_provider_edit()
}

/// The mount and its producer in one assertion pair: the census declares the
/// route because the router registers it, and the answer is the reading the
/// config states rather than the dispatcher's 404.
#[tokio::test]
async fn the_health_probe_is_mounted_and_agrees_with_the_census() {
    assert!(
        reasonix_serve::census_mounts("POST", "/providers/health"),
        "the route census carries /providers/health while the router mounts it"
    );
    let host = surface("health-mounted", granted(), &pane(false));
    let (status, body) = ask(
        &host.app,
        Method::POST,
        "/providers/health",
        r#"{"name":"relay"}"#,
        false,
    )
    .await;
    assert_eq!(
        status, 200,
        "the mounted producer answered, not a route: {body}"
    );
    assert_eq!(body["connection"], "disabled", "{body}");
    assert_eq!(body["wallet"], "unknown", "{body}");
    assert_eq!(
        body["checkedAt"], 0,
        "a disabled pane asked nothing, so it stamps nothing: {body}"
    );
    // The control that keeps the 200 above from being a catch-all: an
    // unmounted sibling under the same prefix falls through to the runtime
    // dispatcher, which has no runtime to answer with.
    let (status, body) = ask(
        &host.app,
        Method::POST,
        "/providers/health/elsewhere",
        r#"{"name":"relay"}"#,
        false,
    )
    .await;
    assert_eq!(status, 503, "an unmounted sibling answered: {body}");
    assert_eq!(body["code"], "hub.no_runtime_open", "{body}");
    assert!(!reasonix_serve::census_mounts(
        "POST",
        "/providers/health/elsewhere"
    ));
    // The settings pair the probe rides beside stays mounted on its own verbs.
    let (status, body) = ask(
        &host.app,
        Method::GET,
        "/providers/health/settings",
        "",
        false,
    )
    .await;
    assert_eq!(status, 200, "{body}");
    let (status, body) = ask(&host.app, Method::GET, "/providers/health", "", false).await;
    assert_eq!(status, 405, "a wrong verb lost the typed 405: {body}");
    assert_eq!(body["code"], "request.method_not_allowed", "{body}");
}

/// The grant row this mount owes: Go refuses 403 before it reads the body, so an
/// ungranted window and a paired device both answer the provider code, and the
/// config the refused call was naming keeps the bytes it had.
#[tokio::test]
async fn the_probe_refuses_the_ungranted_window_and_the_paired_device() {
    let closed = surface("health-ungranted", HostGrants::default(), &pane(true));
    let before = config_bytes(&closed.config);
    let (status, body) = ask(
        &closed.app,
        Method::POST,
        "/providers/health",
        r#"{"name":"relay"}"#,
        false,
    )
    .await;
    assert_eq!(
        status, 403,
        "a window without the grant answered a reading: {body}"
    );
    assert_eq!(body["code"], PROVIDER_EDITING_DISABLED, "{body}");
    assert_eq!(
        config_bytes(&closed.config),
        before,
        "a refused probe touched the config it was naming"
    );

    let opened = surface("health-device", granted(), &pane(true));
    let (status, body) = ask(
        &opened.app,
        Method::POST,
        "/providers/health",
        r#"{"name":"relay"}"#,
        true,
    )
    .await;
    assert_eq!(status, 403, "a paired device holds the grant: {body}");
    assert_eq!(body["code"], PROVIDER_EDITING_DISABLED, "{body}");
    // The pane face carries the same gate: the middleware normalizes the
    // `/rt/{id}/` prefix, so a verb reached through a pane refuses identically.
    let (prefixed, body) = ask(
        &closed.app,
        Method::POST,
        "/rt/r1/providers/health",
        r#"{"name":"relay"}"#,
        false,
    )
    .await;
    assert_eq!(prefixed, 403, "the runtime-prefixed twin answered: {body}");
    assert_eq!(body["code"], PROVIDER_EDITING_DISABLED, "{body}");
}

/// A body beyond the one declared field is not a probe with an extra hint: Go
/// decodes under `DisallowUnknownFields`, so a `baseUrl` the caller invented
/// answers 400 and no endpoint is dialed. The reading is only ever about a
/// saved source, which is why the field has no kernel meaning here.
#[tokio::test]
async fn a_body_that_names_a_field_the_route_does_not_read_is_refused() {
    let host = surface("health-extra-field", granted(), &pane(true));
    let (status, body) = ask(
        &host.app,
        Method::POST,
        "/providers/health",
        r#"{"name":"keyless","baseUrl":"https://attacker.invalid"}"#,
        false,
    )
    .await;
    assert_eq!(status, 400, "an invented field reached a probe: {body}");
    assert_eq!(body["code"], reasonix_serve::refuse::BAD_BODY, "{body}");
}

/// A body that names nothing reaches the same refusal as a name nobody saved:
/// the reading is about a saved source, and there is none.
#[tokio::test]
async fn an_unsaved_name_names_the_provider_it_could_not_find() {
    let host = surface("health-unsaved", granted(), &pane(true));
    for body in [r#"{"name":"ghost"}"#, "{}", r#"{"name":"  "}"#] {
        let (status, json) = ask(&host.app, Method::POST, "/providers/health", body, false).await;
        assert_eq!(status, 404, "{body} answered {json}");
        assert_eq!(json["code"], NOT_FOUND, "{body} answered {json}");
        assert_eq!(json["params"]["kind"], "provider", "{json}");
    }
}

/// The desktop's access list is part of "saved": a source the pane does not
/// offer is not a source this probe will spend a round trip on.
#[tokio::test]
async fn a_source_outside_the_access_list_is_not_a_saved_source() {
    let config = format!("{}\nprovider_access = [\"relay\"]\n", pane(true));
    let host = surface("health-access", granted(), &config);
    let (status, json) = ask(
        &host.app,
        Method::POST,
        "/providers/health",
        r#"{"name":"keyless"}"#,
        false,
    )
    .await;
    assert_eq!(status, 404, "an unlisted source was probed: {json}");
    assert_eq!(json["params"]["name"], "keyless", "{json}");
    let (status, json) = ask(
        &host.app,
        Method::POST,
        "/providers/health",
        r#"{"name":"relay"}"#,
        false,
    )
    .await;
    assert_eq!(status, 200, "the listed source was refused: {json}");
}

/// The two arms Go answers from the entry alone, before any client is built: a
/// credential the slot does not hold, and a wire with no listing to read.
#[tokio::test]
async fn a_missing_credential_and_an_unlistable_wire_answer_without_a_socket() {
    let host = surface("health-arms", granted(), &pane(true));
    let (status, json) = ask(
        &host.app,
        Method::POST,
        "/providers/health",
        r#"{"name":"keyless"}"#,
        false,
    )
    .await;
    assert_eq!(status, 200, "{json}");
    assert_eq!(json["connection"], "missing_key", "{json}");
    assert_eq!(json["wallet"], "unsupported", "{json}");
    assert!(
        json["checkedAt"].as_i64().unwrap_or_default() > 0,
        "a reading that asked nothing still stamped a moment: {json}"
    );

    let (status, json) = ask(
        &host.app,
        Method::POST,
        "/providers/health",
        r#"{"name":"walleted"}"#,
        false,
    )
    .await;
    assert_eq!(status, 200, "{json}");
    assert_eq!(json["connection"], "missing_key", "{json}");
    assert_eq!(
        json["wallet"], "unknown",
        "a declared balance endpoint is unconfirmed, not unsupported: {json}"
    );

    let (status, json) = ask(
        &host.app,
        Method::POST,
        "/providers/health",
        r#"{"name":"relay"}"#,
        false,
    )
    .await;
    assert_eq!(status, 200, "{json}");
    assert_eq!(
        json["connection"], "unknown",
        "a wire with no listing to read proves nothing: {json}"
    );
    assert_eq!(json["wallet"], "unsupported", "{json}");
}

/// The reading is a contract the shell draws from, so all three keys travel on
/// every arm, including the one that ran no probe. A parsed map sorts its keys,
/// so the order the reference encoder writes is read off the bytes.
#[tokio::test]
async fn every_answer_carries_the_three_wire_keys() {
    let host = surface("health-keys", granted(), &pane(false));
    let (status, wire) = ask_raw(&host.app, r#"{"name":"relay"}"#).await;
    assert_eq!(status, 200, "{wire}");
    assert_eq!(
        wire,
        "{\"connection\":\"disabled\",\"wallet\":\"unknown\",\"checkedAt\":0}\n"
    );

    let checked = surface("health-keys-live", granted(), &pane(true));
    let (status, wire) = ask_raw(&checked.app, r#"{"name":"keyless"}"#).await;
    assert_eq!(status, 200, "{wire}");
    assert!(
        wire.starts_with(
            "{\"connection\":\"missing_key\",\"wallet\":\"unsupported\",\"checkedAt\":"
        ) && wire.trim_end().ends_with('}'),
        "the checked arm sends the same three keys in the same order: {wire}"
    );
}
