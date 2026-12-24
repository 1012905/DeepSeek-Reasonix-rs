//! The `/share` family behind the production router (Go `registerShareRoutes`,
//! `device_share_routes.go`): the seven shell paths answer with the machine's
//! typed codes through `build_router`, the panel refuses the config writes this
//! build cannot persist, and a code minted by the mounted family pairs over the
//! live gate on the share listener — one registry, not two.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::http::HeaderMap;
use axum::http::header::{CACHE_CONTROL, CONTENT_TYPE, COOKIE};
use axum::http::{Method, StatusCode};
use reasonix_agent::sink::Sink;
use reasonix_config::RootEnv;
use reasonix_config::paths::DirEnv;
use reasonix_contract::eventwire::event::Event;
use reasonix_contract::memory_recall::MemoryRecallAudit;
use reasonix_serve::broadcaster::Broadcaster;
use reasonix_serve::device::DeviceRegistry;
use reasonix_serve::device_share::{
    ADDRESS_REJECTED, AddressKind, DEVICE_UNKNOWN, DeviceShare, MAX_SHARE_PORT, MIN_SHARE_PORT,
    NOT_PERSISTED, OFFER_UNPORTED, PORT_OUT_OF_RANGE, ShareAddress, ShareHooks,
};
use reasonix_serve::gate::TOKEN_COOKIE;
use reasonix_serve::refuse::{
    BAD_BODY, DEVICE_HOST_ONLY, DEVICE_UNAUTHORIZED, METHOD_NOT_ALLOWED, MISSING_FIELD,
};
use reasonix_serve::router::{RouterConfig, build_router};
use reasonix_session::fanout::BroadcasterHandle;
use reasonix_session::hub::{
    Hub, HubOptions, HubPaths, ProviderPosture, RuntimeKit, RuntimeKitFactory, RuntimeSpec,
};
use serde_json::Value;
use tempfile::TempDir;
use tower::ServiceExt as _;

struct NullSink;

impl Sink for NullSink {
    fn emit(&self, _event: Event) {}
    fn record_memory_recall(&self, _audit: MemoryRecallAudit) {}
}

struct BareKit;

impl RuntimeKitFactory for BareKit {
    fn kit(&self) -> RuntimeKit {
        RuntimeKit {
            broadcaster: Arc::new(Broadcaster::new()) as Arc<dyn BroadcasterHandle>,
            sink: Arc::new(NullSink),
            approval: None,
        }
    }
}

fn scratch(name: &str) -> TempDir {
    let base = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../target/test-tmp");
    std::fs::create_dir_all(&base).expect("create test-tmp base");
    tempfile::Builder::new()
        .prefix(name)
        .tempdir_in(&base)
        .expect("create share-surface test temp dir")
}

fn binding(home: &Path) -> RootEnv {
    let mut vars = BTreeMap::new();
    #[cfg(windows)]
    {
        vars.insert(
            "USERPROFILE".to_owned(),
            home.to_string_lossy().into_owned(),
        );
        vars.insert(
            "APPDATA".to_owned(),
            home.join("config").to_string_lossy().into_owned(),
        );
        vars.insert(
            "LOCALAPPDATA".to_owned(),
            home.join("cache").to_string_lossy().into_owned(),
        );
    }
    #[cfg(not(windows))]
    {
        vars.insert("HOME".to_owned(), home.to_string_lossy().into_owned());
        vars.insert(
            "XDG_CONFIG_HOME".to_owned(),
            home.join("config").to_string_lossy().into_owned(),
        );
        vars.insert(
            "XDG_CACHE_HOME".to_owned(),
            home.join("cache").to_string_lossy().into_owned(),
        );
    }
    RootEnv {
        env: DirEnv::with_vars(vars, home.to_path_buf()),
        stated_home: PathBuf::new(),
        configured: Vec::new(),
    }
}

const TOKEN: &str = "tkn";

struct Surface {
    app: Router,
    /// `None` is Go's nil `Share`: the whole family stays unmounted.
    share: Option<Arc<DeviceShare>>,
    _scratch: TempDir,
}

/// The mounted family over one registry. The address set is loopback-only, so
/// no listener this suite opens is reachable off this machine, and the remember
/// hook reads a flag no config write can flip — this build's `[serve]` refusal.
fn surface(name: &str, mounted: bool) -> Surface {
    let scratch = scratch(name);
    let home = scratch.path().join("home");
    std::fs::create_dir_all(&home).expect("create home");
    let state_root = scratch.path().join("state");
    std::fs::create_dir_all(&state_root).expect("create state root");
    let hub = Arc::new(Hub::with_options(
        HubPaths { state_root },
        HubOptions {
            spec: RuntimeSpec {
                model: String::new(),
                provider_posture: ProviderPosture::Unconfigured,
                workspace_root: home.to_string_lossy().into_owned(),
                ..RuntimeSpec::default()
            },
            kit: Arc::new(BareKit),
            extension_surfaces: None,
            legacy_migration: None,
            legacy_listings: None,
        },
    ));
    let share = mounted.then(|| {
        let remembering = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&remembering);
        let hooks = ShareHooks {
            addresses: Arc::new(|| {
                vec![ShareAddress {
                    interface: "loopback".to_owned(),
                    ip: "127.0.0.1".to_owned(),
                    kind: AddressKind::Lan,
                }]
            }),
            remember: Arc::new(move || flag.load(Ordering::Relaxed)),
            ..ShareHooks::default()
        };
        Arc::new(DeviceShare::new(
            Arc::new(DeviceRegistry::new()),
            None,
            String::new(),
            hooks,
        ))
    });
    let app = build_router(
        hub,
        RouterConfig {
            token: TOKEN.to_owned(),
            config_binding: Some(binding(&home)),
            share: share.clone(),
            ..RouterConfig::default()
        },
    );
    Surface {
        app,
        share,
        _scratch: scratch,
    }
}

fn share_ref(share: &Option<Arc<DeviceShare>>) -> &Arc<DeviceShare> {
    share.as_ref().expect("the mounted surface holds a share")
}
async fn send(app: &Router, method: Method, path: &str, body: &str) -> (StatusCode, Value) {
    let (status, _, json) = send_full(app, method, path, body).await;
    (status, json)
}

async fn send_full(
    app: &Router,
    method: Method,
    path: &str,
    body: &str,
) -> (StatusCode, HeaderMap, Value) {
    let request = axum::extract::Request::builder()
        .method(method)
        .uri(path)
        .header(COOKIE, format!("{TOKEN_COOKIE}={TOKEN}"))
        .header(CONTENT_TYPE, "application/json")
        .body(Body::from(body.to_owned()))
        .expect("static request");
    let response = app.clone().oneshot(request).await.expect("router call");
    let status = response.status();
    let headers = response.headers().clone();
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .expect("read body");
    (
        status,
        headers,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

/// One raw exchange with a real listener, answered without an HTTP client
/// dependency; async I/O so a current-thread runtime keeps serving the very
/// task whose answer this waits for (the sidecar's `get_raw` contract).
async fn raw(
    authority: &str,
    method: &str,
    path: &str,
    headers: &[String],
    body: &str,
) -> (u16, Vec<String>, String) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let mut stream = tokio::net::TcpStream::connect(authority)
        .await
        .expect("connect the share listener");
    let mut request = format!("{method} {path} HTTP/1.1\r\nHost: {authority}\r\n");
    for header in headers {
        request.push_str(header);
        request.push_str("\r\n");
    }
    request.push_str(&format!(
        "Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    ));
    let read = async {
        stream.write_all(request.as_bytes()).await.expect("write");
        stream.flush().await.expect("flush");
        let mut text = String::new();
        stream.read_to_string(&mut text).await.expect("read");
        text
    };
    let text = tokio::time::timeout(Duration::from_secs(10), read)
        .await
        .expect("the listener answers");
    let Some((head, body)) = text.split_once("\r\n\r\n") else {
        panic!("the listener sent no header block: {text:?}");
    };
    let mut lines = head.lines();
    let status = lines
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|code| code.parse().ok())
        .expect("the listener sent a status line");
    let headers: Vec<String> = lines
        .map(|line| line.to_owned())
        .filter(|line| line.to_ascii_lowercase().starts_with("set-cookie:"))
        .collect();
    (status, headers, body.to_owned())
}

fn cookie_from(headers: &[String]) -> String {
    let line = headers
        .iter()
        .find(|line| line.to_ascii_lowercase().contains("reasonix_device="))
        .expect("pairing sets the device cookie");
    line["set-cookie:".len()..]
        .split(';')
        .next()
        .expect("a cookie value")
        .to_owned()
}

fn json_of(body: &str) -> Value {
    serde_json::from_str(body).unwrap_or(Value::Null)
}

fn code(json: &Value) -> &str {
    json["code"].as_str().unwrap_or_default()
}

/// Go's `registerShareRoutes` returns on a nil `Share` — without a door the
/// seven paths are absent from the mux, answered by the fallthrough, never by
/// a status shape.
#[tokio::test]
async fn the_family_is_absent_without_a_window_door() {
    let fix = surface("share-absent", false);
    let (status, json) = send(&fix.app, Method::GET, "/share", "").await;
    assert_ne!(
        status,
        StatusCode::OK,
        "an absent family answers 200: {json}"
    );
    assert_ne!(json.get("open"), Some(&Value::Bool(false)), "{json}");
    let (status, _) = send(
        &fix.app,
        Method::POST,
        "/share/open",
        r#"{"ip":"127.0.0.1"}"#,
    )
    .await;
    assert_ne!(
        status,
        StatusCode::OK,
        "an absent family opens a door: {status}"
    );
}

/// `GET /share` is the panel's read: Go's `no-store`, and the status shape the
/// shell's `ShareStatus` decodes — closed, nothing remembered, loopback listed.
#[tokio::test]
async fn the_panel_reads_the_door_it_could_open() {
    let fix = surface("share-status", true);
    let (status, headers, json) = send_full(&fix.app, Method::GET, "/share", "").await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(
        headers.get(CACHE_CONTROL).and_then(|v| v.to_str().ok()),
        Some("no-store"),
        "the panel read is cacheable"
    );
    assert_eq!(json["open"], Value::Bool(false), "{json}");
    assert_eq!(
        json.get("port"),
        None,
        "an unset port is absent (Go's omitempty)"
    );
    assert_eq!(json["devices"], serde_json::json!([]), "{json}");
    assert_eq!(
        json["addresses"],
        serde_json::json!([{"interface": "loopback", "ip": "127.0.0.1", "kind": "lan"}]),
        "{json}"
    );
    // Go's `Close` on a closed share is idempotent and answers the status.
    let (status, json) = send(&fix.app, Method::POST, "/share/close", "{}").await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["open"], Value::Bool(false), "{json}");
}

/// Go `shareOpen` decodes before it gates: an absent `ip` is the 400 named
/// field, and a body that will not parse is the tree's `bad_body` (the landed
/// machine's recorded handoff), not an invented third answer.
#[tokio::test]
async fn opening_names_the_address_it_wants() {
    let fix = surface("share-open-body", true);
    let (status, json) = send(&fix.app, Method::POST, "/share/open", "{}").await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{json}");
    assert_eq!(code(&json), MISSING_FIELD, "{json}");
    assert_eq!(json["params"]["field"], "ip", "{json}");
    let (status, json) = send(&fix.app, Method::POST, "/share/open", "{\"ip\":1}").await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{json}");
    assert_eq!(code(&json), BAD_BODY, "{json}");
}

/// Opening is the machine's, through the mount: the bound origin reads back on
/// the panel and `close` shuts the same door (Go `Open`/`Close`).
#[tokio::test]
async fn opening_lists_the_bound_origin_and_close_shuts_it() {
    let fix = surface("share-open-close", true);
    let share = Arc::clone(share_ref(&fix.share));
    let (status, json) = send(
        &fix.app,
        Method::POST,
        "/share/open",
        r#"{"ip":"127.0.0.1"}"#,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["open"], Value::Bool(true), "{json}");
    let origin = json["origin"]
        .as_str()
        .expect("an open share names its origin");
    assert!(origin.starts_with("http://127.0.0.1:"), "{origin}");
    let (status, json) = send(&fix.app, Method::GET, "/share", "").await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["open"], Value::Bool(true), "{json}");
    let (status, json) = send(&fix.app, Method::POST, "/share/close", "{}").await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["open"], Value::Bool(false), "{json}");
    assert!(!share.status().open, "the machine stayed open");
}

/// An address the panel never listed is refused before anything binds (Go
/// `ErrShareAddress`, params naming the ip).
#[tokio::test]
async fn opening_refuses_an_address_the_panel_never_listed() {
    let fix = surface("share-open-refused", true);
    let (status, json) = send(
        &fix.app,
        Method::POST,
        "/share/open",
        r#"{"ip":"203.0.113.9"}"#,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{json}");
    assert_eq!(code(&json), ADDRESS_REJECTED, "{json}");
    assert_eq!(json["params"]["ip"], "203.0.113.9", "{json}");
}

/// The QR arm stays a refusal while no encoder is admitted, and `/share/offer`
/// answers `no-store` before the refusal, as Go writes the header first.
#[tokio::test]
async fn the_offer_arm_refuses_the_unported_qr() {
    let fix = surface("share-offer", true);
    let (status, headers, json) = send_full(&fix.app, Method::POST, "/share/offer", "{}").await;
    assert_eq!(status, StatusCode::NOT_IMPLEMENTED, "{json}");
    assert_eq!(code(&json), OFFER_UNPORTED, "{json}");
    assert_eq!(
        headers.get(CACHE_CONTROL).and_then(|v| v.to_str().ok()),
        Some("no-store"),
        "the offer refusal is cacheable"
    );
}

/// `[serve]` has no rendering half in `reasonix-config`, so both config writes
/// answer `share.not_persisted` and change nothing the panel can read back
/// (the landed machine's declared refusal; the range arm is `reasonix-config`'s
/// own numbers).
#[tokio::test]
async fn the_config_writes_refuse_not_persisted_and_change_nothing() {
    let fix = surface("share-config-writes", true);
    let (status, json) = send(&fix.app, Method::POST, "/share/port", "{}").await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{json}");
    assert_eq!(code(&json), MISSING_FIELD, "{json}");
    assert_eq!(json["params"]["field"], "port", "{json}");
    let (status, json) = send(&fix.app, Method::POST, "/share/port", r#"{"port":999999}"#).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{json}");
    assert_eq!(code(&json), PORT_OUT_OF_RANGE, "{json}");
    assert_eq!(json["params"]["min"], MIN_SHARE_PORT, "{json}");
    assert_eq!(json["params"]["max"], MAX_SHARE_PORT, "{json}");
    let (status, json) = send(&fix.app, Method::POST, "/share/port", r#"{"port":5199}"#).await;
    assert_eq!(status, StatusCode::NOT_IMPLEMENTED, "{json}");
    assert_eq!(code(&json), NOT_PERSISTED, "{json}");
    assert_eq!(json["params"]["key"], "serve.share_port", "{json}");
    let (status, json) = send(&fix.app, Method::GET, "/share", "").await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(
        json.get("port"),
        None,
        "a refused write moved the port: {json}"
    );

    let (status, json) = send(&fix.app, Method::GET, "/share/remember", "").await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["remember"], Value::Bool(false), "{json}");
    let (status, json) = send(&fix.app, Method::POST, "/share/remember", "{}").await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{json}");
    assert_eq!(code(&json), MISSING_FIELD, "{json}");
    assert_eq!(json["params"]["field"], "remember", "{json}");
    let (status, json) = send(
        &fix.app,
        Method::POST,
        "/share/remember",
        r#"{"remember":true}"#,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_IMPLEMENTED, "{json}");
    assert_eq!(code(&json), NOT_PERSISTED, "{json}");
    assert_eq!(
        json["params"]["key"], "serve.remember_paired_devices",
        "{json}"
    );
    let (status, json) = send(&fix.app, Method::GET, "/share/remember", "").await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(
        json["remember"],
        Value::Bool(false),
        "a refused switch flipped the setting"
    );
}

/// Go `shareRevoke`: an empty id is the missing field, an unknown one is the
/// 404 naming it, and a real revoke answers the fresh status (params and all).
#[tokio::test]
async fn revoking_names_what_it_could_not_find() {
    let fix = surface("share-revoke", true);
    let (status, json) = send(&fix.app, Method::POST, "/share/revoke", "{}").await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{json}");
    assert_eq!(code(&json), MISSING_FIELD, "{json}");
    assert_eq!(json["params"]["field"], "id", "{json}");
    let (status, json) = send(&fix.app, Method::POST, "/share/revoke", r#"{"id":""}"#).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{json}");
    assert_eq!(code(&json), MISSING_FIELD, "{json}");
    let (status, json) = send(&fix.app, Method::POST, "/share/revoke", r#"{"id":"nope"}"#).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{json}");
    assert_eq!(code(&json), DEVICE_UNKNOWN, "{json}");
    assert_eq!(json["params"]["id"], "nope", "{json}");
}

/// Every mounted path answers the 405 envelope for a verb Go did not register
/// there — the census counts verbs, so each family line gets its wrong one.
#[tokio::test]
async fn every_path_refuses_a_verb_the_mux_never_registered() {
    let fix = surface("share-methods", true);
    for (method, path) in [
        (Method::POST, "/share"),
        (Method::GET, "/share/open"),
        (Method::GET, "/share/close"),
        (Method::DELETE, "/share/remember"),
        (Method::GET, "/share/port"),
        (Method::GET, "/share/offer"),
        (Method::GET, "/share/revoke"),
    ] {
        let (status, json) = send(&fix.app, method.clone(), path, "{}").await;
        assert_eq!(
            status,
            StatusCode::METHOD_NOT_ALLOWED,
            "{method} {path}: {json}"
        );
        assert_eq!(code(&json), METHOD_NOT_ALLOWED, "{method} {path}: {json}");
    }
}

/// The round trip at the mount boundary: the panel opens the door, the minted
/// code redeems over the live `/pair` on the share listener, the device answers
/// `/device` with its own id, the same id shows on the panel because one
/// registry backs both doors, a paired device cannot drive the family it lives
/// behind, and revoking from the window unpairs it for good.
#[tokio::test]
async fn a_code_minted_by_the_family_pairs_on_the_live_gate() {
    let fix = surface("share-pairing", true);
    let share = Arc::clone(share_ref(&fix.share));
    let (status, json) = send(
        &fix.app,
        Method::POST,
        "/share/open",
        r#"{"ip":"127.0.0.1"}"#,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{json}");
    let origin = json["origin"]
        .as_str()
        .expect("an open share names its origin");
    let authority = origin.trim_start_matches("http://");

    let (link, _expires) = share.pairing_link().expect("an open share mints a code");
    let pair_code = link
        .rsplit("#pair=")
        .next()
        .expect("the link carries a code");
    let (status, headers, body) = raw(
        authority,
        "POST",
        "/pair",
        &[
            format!("Origin: http://{authority}"),
            "Content-Type: application/json".to_owned(),
        ],
        &format!(r#"{{"code":"{pair_code}"}}"#),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    let cookie = cookie_from(&headers);

    let (status, _, body) = raw(
        authority,
        "GET",
        "/device",
        &[format!("Cookie: {cookie}")],
        "",
    )
    .await;
    assert_eq!(status, 200, "{body}");
    let self_view = json_of(&body);
    let id = self_view["id"].as_str().expect("a device names itself");

    let (status, json) = send(&fix.app, Method::GET, "/share", "").await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(
        json["devices"][0]["id"].as_str(),
        Some(id),
        "the panel does not list the pairing the live gate made: {json}"
    );

    // The share's own host mux is not the device's: Go's `hostOnly` split,
    // answered by the gate before the mounted family sees the request.
    let (status, _, body) = raw(
        authority,
        "POST",
        "/share/close",
        &[
            format!("Origin: http://{authority}"),
            format!("Cookie: {cookie}"),
            "Content-Type: application/json".to_owned(),
        ],
        "{}",
    )
    .await;
    let json = json_of(&body);
    assert_eq!(status, 404, "{json}");
    assert_eq!(code(&json), DEVICE_HOST_ONLY, "{json}");

    let (status, json) = send(
        &fix.app,
        Method::POST,
        "/share/revoke",
        &format!(r#"{{"id":"{id}"}}"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["devices"], serde_json::json!([]), "{json}");

    let (status, _, body) = raw(
        authority,
        "GET",
        "/device",
        &[format!("Cookie: {cookie}")],
        "",
    )
    .await;
    let json = json_of(&body);
    assert_eq!(status, 401, "{json}");
    assert_eq!(code(&json), DEVICE_UNAUTHORIZED, "{json}");

    let (status, json) = send(&fix.app, Method::POST, "/share/close", "{}").await;
    assert_eq!(status, StatusCode::OK, "{json}");
}
