//! The browser family's serve surface (`/browser/tabs`, `/browser/open`,
//! `/browser/close`): what the three routes answer when the runtime has no browser, and
//! what they answer when it has one — including the navigation guard's typed refusal,
//! which the route must carry rather than fold into a broken-browser sentence.
//!
//! No test launches a browser: the host is attached over a scripted endpoint, the same
//! seam `platform/tests/browser_engine.rs` and the session's own suite drive. What is
//! proven here is the HTTP face, never that a Chrome process starts.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::extract::Request;
use axum::http::Method;
use axum::http::StatusCode;
use axum::http::header::{CONTENT_TYPE, COOKIE};
use reasonix_agent::sink::Sink;
use reasonix_config::RootEnv;
use reasonix_config::paths::DirEnv;
use reasonix_contract::eventwire::event::Event;
use reasonix_contract::memory_recall::MemoryRecallAudit;
use reasonix_platform::browser::{BrowserError, Endpoint, LaunchSpec, attach_endpoint};
use reasonix_serve::gate::TOKEN_COOKIE;
use reasonix_serve::reach::mark_device_reach;
use reasonix_serve::refuse::{BAD_BODY, BROWSER_CLOSE_FAILED, METHOD_NOT_ALLOWED, MISSING_FIELD};
use reasonix_serve::router::{RouterConfig, build_router_with_token_mode};
use reasonix_session::browser::EngineBrowserHost;
use reasonix_session::fanout::BroadcasterHandle;
use reasonix_session::hub::{
    Hub, HubOptions, HubPaths, ProviderPosture, RuntimeKit, RuntimeKitFactory, RuntimeSpec,
};
use reasonix_session::model::{OpenRuntimeRequest, RuntimeId};
use reasonix_session::seams::BrowserHostPort;
use reasonix_tools::builtin::browser::{
    BrowserHost, CODE_BROWSER_NO_SESSION, CODE_BROWSER_OPEN_FAILED, CODE_BROWSER_URL_REFUSED,
};
use serde_json::{Value, json};
use tower::ServiceExt as _;

const SPEC: LaunchSpec = LaunchSpec {
    executable: String::new(),
    profile_dir: String::new(),
    headless: true,
};
/// One address this build's guard admits, so a test that wants a page has one.
const ADMITTED: &str = "https://one.test";
const WS: &str = "C:/work/space";

/// One scripted browser: its pages and the calls it took.
struct Fake {
    inbound: Mutex<Receiver<Vec<u8>>>,
    outbound: Mutex<Sender<Vec<u8>>>,
    calls: Mutex<Vec<(String, Value)>>,
    pages: Mutex<Vec<(String, String, String)>>,
}

impl Fake {
    fn new(pages: Vec<(&str, &str, &str)>) -> Arc<Self> {
        let (outbound, inbound) = std::sync::mpsc::channel();
        Arc::new(Self {
            inbound: Mutex::new(inbound),
            outbound: Mutex::new(outbound),
            calls: Mutex::new(Vec::new()),
            pages: Mutex::new(
                pages
                    .into_iter()
                    .map(|(id, url, title)| (id.to_owned(), url.to_owned(), title.to_owned()))
                    .collect(),
            ),
        })
    }

    fn took(&self, method: &str) -> bool {
        lock(&self.calls).iter().any(|(name, _)| name == method)
    }

    fn answer(&self, method: &str, params: &Value) -> Value {
        match method {
            "Target.getTargets" => {
                let mut infos: Vec<Value> = lock(&self.pages)
                    .iter()
                    .map(|(id, url, title)| {
                        json!({"targetId": id, "type": "page", "url": url, "title": title})
                    })
                    .collect();
                infos.push(json!({"targetId": "S", "type": "service_worker",
                                  "url": ADMITTED, "title": ""}));
                json!({"targetInfos": infos})
            }
            "Target.createTarget" => {
                let url = text(params, "url");
                let id = format!("P{}", lock(&self.pages).len() + 1);
                lock(&self.pages).push((id.clone(), url, format!("{} page", id)));
                json!({"targetId": id})
            }
            "Target.closeTarget" => {
                let gone = text(params, "targetId");
                lock(&self.pages).retain(|(id, _, _)| *id != gone);
                json!({"success": true})
            }
            "Target.attachToTarget" => {
                json!({"sessionId": format!("s-{}", text(params, "targetId"))})
            }
            _ => json!({}),
        }
    }
}

fn text(value: &Value, key: &str) -> String {
    value
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned()
}

fn lock<T>(guard: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    guard.lock().unwrap_or_else(PoisonError::into_inner)
}

struct FakeEndpoint {
    fake: Arc<Fake>,
    hung: AtomicBool,
}

impl Endpoint for FakeEndpoint {
    fn read_message(&self) -> Result<Vec<u8>, BrowserError> {
        loop {
            if self.hung.load(Ordering::Acquire) {
                return Err(BrowserError::Closed);
            }
            match lock(&self.fake.inbound).recv_timeout(Duration::from_millis(10)) {
                Ok(msg) => return Ok(msg),
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => continue,
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                    return Err(BrowserError::Closed);
                }
            }
        }
    }

    fn write_message(&self, raw: &[u8]) -> Result<(), BrowserError> {
        let request: Value = serde_json::from_slice(raw).map_err(|err| BrowserError::Framing {
            detail: err.to_string(),
        })?;
        let method = request
            .get("method")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let params = request.get("params").cloned().unwrap_or(Value::Null);
        let result = self.fake.answer(&method, &params);
        lock(&self.fake.calls).push((method, params));
        let reply =
            json!({"id": request.get("id").cloned().unwrap_or(Value::Null), "result": result});
        lock(&self.fake.outbound)
            .send(serde_json::to_vec(&reply).expect("a fake reply encodes"))
            .map_err(|_| BrowserError::Closed)
    }

    fn close(&self) -> Result<(), BrowserError> {
        self.hung.store(true, Ordering::Release);
        Ok(())
    }
}

struct NullSink;

impl Sink for NullSink {
    fn emit(&self, _event: Event) {}
    fn record_memory_recall(&self, _audit: MemoryRecallAudit) {}
}

struct Kit {
    bc: Arc<reasonix_serve::broadcaster::Broadcaster>,
}

impl RuntimeKitFactory for Kit {
    fn kit(&self) -> RuntimeKit {
        RuntimeKit {
            broadcaster: self.bc.clone() as Arc<dyn BroadcasterHandle>,
            sink: Arc::new(NullSink),
            approval: None,
        }
    }
}

fn scratch(name: &str) -> tempfile::TempDir {
    let base = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../target/test-tmp");
    std::fs::create_dir_all(&base).expect("create test-tmp base");
    tempfile::Builder::new()
        .prefix(name)
        .tempdir_in(&base)
        .expect("create browser test temp dir")
}

fn binding(home: &Path) -> RootEnv {
    let mut vars = std::collections::BTreeMap::new();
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

/// The token-mode surface with its runtime's controller, so a test can bind the
/// browser the way the composition root that opens one does.
struct Surface {
    app: Router,
    ctrl: Arc<reasonix_session::turns::TurnController>,
    fake: Arc<Fake>,
    _scratch: tempfile::TempDir,
}

fn surface(name: &str, pages: Vec<(&str, &str, &str)>) -> Surface {
    let tmp = scratch(name);
    let home = tmp.path().join("home");
    std::fs::create_dir_all(&home).expect("create home");
    let workspace = tmp.path().join("proj");
    std::fs::create_dir_all(&workspace).expect("create workspace");
    let root = workspace.to_string_lossy().into_owned();
    let bc = Arc::new(reasonix_serve::broadcaster::Broadcaster::new());
    let hub = Arc::new(Hub::with_options(
        HubPaths {
            state_root: tmp.path().join("state"),
        },
        HubOptions {
            spec: RuntimeSpec {
                model: String::new(),
                provider_posture: ProviderPosture::Unconfigured,
                workspace_root: root.clone(),
                ..RuntimeSpec::default()
            },
            kit: Arc::new(Kit { bc }),
            extension_surfaces: None,
            legacy_migration: None,
            legacy_listings: None,
        },
    ));
    let opened = hub
        .open_runtime(OpenRuntimeRequest {
            root: root.clone(),
            ..OpenRuntimeRequest::default()
        })
        .expect("runtime opens");
    let ctrl = hub
        .turn_controller(RuntimeId(opened.id.clone()))
        .expect("the runtime has a controller");
    let fake = Fake::new(pages);
    Surface {
        app: build_router_with_token_mode(
            hub,
            RouterConfig {
                token: "tkn".to_owned(),
                config_binding: Some(binding(&home)),
                config_path: Some(home.join("reasonix.toml")),
                ..RouterConfig::default()
            },
            true,
        ),
        ctrl,
        fake,
        _scratch: tmp,
    }
}

impl Surface {
    /// Installs the browser this runtime answers from (Go `boot.Options.Browser`).
    fn bind_browser(&self) {
        let engine = attach_endpoint(
            &SPEC,
            Box::new(FakeEndpoint {
                fake: Arc::clone(&self.fake),
                hung: AtomicBool::new(false),
            }),
        )
        .expect("the fake answers the start commands");
        let host = EngineBrowserHost::attached(engine, vec![WS.to_owned()]);
        self.ctrl
            .bind_browser_host(BrowserHostPort::new(Arc::new(host) as Arc<dyn BrowserHost>));
    }
}

async fn send(
    app: &Router,
    method: Method,
    path: &str,
    raw: &str,
    device: bool,
) -> (StatusCode, Vec<u8>, Value) {
    let mut request = Request::builder()
        .method(method)
        .uri(path)
        .header(COOKIE, format!("{TOKEN_COOKIE}=tkn"))
        .header(CONTENT_TYPE, "application/json")
        .body(Body::from(raw.to_owned()))
        .expect("static request");
    if device {
        mark_device_reach(&mut request, "d1", 1);
    }
    let response = app.clone().oneshot(request).await.expect("router call");
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .expect("body reads");
    let json = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    (status, bytes.into(), json)
}

/// Go `browserTabs` on a controller with no browser: the empty list, not a refusal
/// the pane would have to phrase.
#[tokio::test]
async fn a_runtime_with_no_browser_lists_no_tabs() {
    let surface = surface("browser-unbound-tabs", vec![]);
    let (status, bytes, json) = send(&surface.app, Method::GET, "/browser/tabs", "", false).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(json, json!([]), "Go writes the empty list: {bytes:?}");
}

/// The other two unbound arms keep Go's identities: the open failure the shell words,
/// and the close's own code with the missing runtime as its cause.
#[tokio::test]
async fn a_runtime_with_no_browser_refuses_by_code() {
    let surface = surface("browser-unbound-write", vec![]);
    let (status, _, json) = send(
        &surface.app,
        Method::POST,
        "/browser/open",
        r#"{"url":"https://one.test"}"#,
        false,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(json["code"], CODE_BROWSER_OPEN_FAILED);
    assert_eq!(json["params"]["cause"], CODE_BROWSER_OPEN_FAILED);
    assert!(
        json["error"]
            .as_str()
            .unwrap_or_default()
            .contains("no browser"),
        "Go's own sentence: {json}"
    );

    let (status, _, json) = send(
        &surface.app,
        Method::POST,
        "/browser/close",
        r#"{"tab":"t1"}"#,
        false,
    )
    .await;
    assert_eq!(
        status,
        StatusCode::NOT_FOUND,
        "Go's ErrBrowserUnavailable arm"
    );
    assert_eq!(json["code"], BROWSER_CLOSE_FAILED);
    assert_eq!(json["params"]["cause"], CODE_BROWSER_NO_SESSION);
}

/// A body that is not JSON is Go's `badBody`, and a blank address is its
/// `missingField` — neither reaches the browser.
#[tokio::test]
async fn a_browser_body_is_bounded_before_the_host_is_asked() {
    let surface = surface("browser-bad-body", vec![]);
    let (status, _, json) = send(&surface.app, Method::POST, "/browser/open", "{", false).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(json["code"], BAD_BODY);

    let (status, _, json) = send(
        &surface.app,
        Method::POST,
        "/browser/open",
        r#"{"url":"  "}"#,
        false,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(json["code"], MISSING_FIELD);
    assert_eq!(json["params"]["field"], "url");

    let (status, _, json) = send(
        &surface.app,
        Method::POST,
        "/browser/close",
        r#"{"tab":""}"#,
        false,
    )
    .await;
    assert_eq!(json["code"], MISSING_FIELD);
    assert_eq!(json["params"]["field"], "tab");
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

/// The method fallback is the family's own, so a `GET` at an open is the shared 405
/// envelope rather than a handler that never saw the verb.
#[tokio::test]
async fn a_wrong_method_on_a_browser_route_answers_the_envelope() {
    let surface = surface("browser-method", vec![]);
    for (method, path) in [
        (Method::POST, "/browser/tabs"),
        (Method::GET, "/browser/open"),
        (Method::GET, "/browser/close"),
    ] {
        let (status, _, json) = send(&surface.app, method.clone(), path, "{}", false).await;
        assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED, "{method} {path}");
        assert_eq!(json["code"], METHOD_NOT_ALLOWED, "{path} 405 body: {json}");
    }
}

/// The guard is what the mount answers through: a `javascript:` and a `file:` address
/// carry `browser.url_refused` out of the route, and the scripted browser is never asked
/// to create the page — the refusal is the whole answer, not a sentence about a browser.
#[tokio::test]
async fn a_refused_address_is_refused_through_the_route() {
    let surface = surface("browser-guard", vec![("A", ADMITTED, "One")]);
    surface.bind_browser();
    for raw in [
        "javascript:alert(1)",
        "file:///C:/work/space/notes.md",
        "data:text/html,hi",
        "view-source:https://one.test",
    ] {
        let (status, _, json) = send(
            &surface.app,
            Method::POST,
            "/browser/open",
            &json!({"url": raw}).to_string(),
            false,
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{raw}");
        assert_eq!(
            json["code"], CODE_BROWSER_URL_REFUSED,
            "{raw} must stay the guard's own code: {json}"
        );
        assert_eq!(json["params"]["cause"], CODE_BROWSER_URL_REFUSED);
        assert_eq!(json["params"]["url"], raw);
    }
    assert!(
        !surface.fake.took("Target.createTarget"),
        "a refused address may not reach the engine"
    );
}

/// A bound runtime answers the pane with the pages the browser reports, and a new page
/// comes back as the tab the window will draw.
#[tokio::test]
async fn a_bound_runtime_answers_its_tabs_through_the_route() {
    let surface = surface("browser-tabs-bound", vec![("A", ADMITTED, "One")]);
    surface.bind_browser();
    let (status, _, json) = send(&surface.app, Method::GET, "/browser/tabs", "", false).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(json[0]["id"], "t1");
    assert_eq!(json[0]["target"], "A");
    assert_eq!(json[0]["url"], ADMITTED);
    assert_eq!(json[0]["title"], "One");
    assert_eq!(json[0]["active"], true);
    assert_eq!(
        json.as_array().expect("a list").len(),
        1,
        "no non-page target is a tab"
    );

    let (status, _, opened) = send(
        &surface.app,
        Method::POST,
        "/browser/open",
        &json!({"url": "https://one.test/two", "newTab": true}).to_string(),
        false,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{opened}");
    assert_eq!(opened["id"], "t2", "the shell's newTab opens a second page");
    assert_eq!(opened["active"], true);

    let (status, bytes, _) = send(
        &surface.app,
        Method::POST,
        "/browser/close",
        r#"{"tab":"t1"}"#,
        false,
    )
    .await;
    assert_eq!(
        status,
        StatusCode::NO_CONTENT,
        "Go writes no body: {bytes:?}"
    );
    assert!(bytes.is_empty());

    let (_, _, json) = send(&surface.app, Method::GET, "/browser/tabs", "", false).await;
    let left: Vec<&str> = json
        .as_array()
        .expect("a list")
        .iter()
        .map(|tab| tab["id"].as_str().unwrap_or_default())
        .collect();
    assert_eq!(left, ["t2"], "the closed page's label retires");
}

/// A stale label is the no-tab arm, and its status is Go's: the code rides as `cause`
/// under the one wire identity the shell words.
#[tokio::test]
async fn an_unknown_tab_closes_with_the_producers_cause() {
    let surface = surface("browser-no-tab", vec![("A", ADMITTED, "One")]);
    surface.bind_browser();
    let (status, _, json) = send(
        &surface.app,
        Method::POST,
        "/browser/close",
        r#"{"tab":"t9"}"#,
        false,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(json["code"], BROWSER_CLOSE_FAILED);
    assert_eq!(json["params"]["cause"], "browser.no_tab");
}

/// The family is in neither reach table (Go `host_routes.go` names no `/browser` path),
/// so a paired device drives it exactly as the window does.
#[tokio::test]
async fn a_paired_device_reaches_the_browser_family() {
    let surface = surface("browser-device", vec![("A", ADMITTED, "One")]);
    surface.bind_browser();
    let (status, _, json) = send(&surface.app, Method::GET, "/browser/tabs", "", true).await;
    assert_eq!(status, StatusCode::OK, "not a device refusal: {json}");
    assert_eq!(json.as_array().expect("a list").len(), 1);

    let (status, _, json) = send(
        &surface.app,
        Method::POST,
        "/browser/open",
        &json!({"url": "javascript:alert(1)"}).to_string(),
        true,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(json["code"], CODE_BROWSER_URL_REFUSED);
}
