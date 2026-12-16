//! `GET`/`POST /display-currency` through the production router: the hub opens a
//! real runtime on a bound temp home, the write lands in that home's config
//! file, and one notice reaches the runtime's sink — the event the quote sink
//! rebinds on, not a string in some other field.
//!
//! Also the registry claims: Go names this path in neither reach table and gates
//! neither arm on a host grant, so a paired device pins a currency exactly as the
//! window does.

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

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
use reasonix_serve::broadcaster::Broadcaster;
use reasonix_serve::gate::TOKEN_COOKIE;
use reasonix_serve::host_grants::GRANT_ROUTES;
use reasonix_serve::reach::{host_only_route, window_route};
use reasonix_serve::router::{RouterConfig, build_router};
use reasonix_session::fanout::BroadcasterHandle;
use reasonix_session::hub::{
    Hub, HubOptions, HubPaths, ProviderPosture, RuntimeKit, RuntimeKitFactory, RuntimeSpec,
};
use reasonix_session::model::OpenRuntimeRequest;
use tempfile::TempDir;
use tower::ServiceExt as _;

#[derive(Default)]
struct Recorder {
    events: Mutex<Vec<Event>>,
}

impl Sink for Recorder {
    fn emit(&self, e: Event) {
        self.events.lock().unwrap().push(e);
    }

    fn record_memory_recall(&self, _audit: MemoryRecallAudit) {}
}

impl Recorder {
    fn currency_notices(&self) -> Vec<Event> {
        self.events
            .lock()
            .unwrap()
            .iter()
            .filter(|e| e.kind == "notice" && e.code == "display_currency")
            .cloned()
            .collect()
    }
}

struct Kit {
    bc: Arc<Broadcaster>,
    sink: Arc<Recorder>,
}

impl RuntimeKitFactory for Kit {
    fn kit(&self) -> RuntimeKit {
        RuntimeKit {
            broadcaster: self.bc.clone() as Arc<dyn BroadcasterHandle>,
            sink: self.sink.clone(),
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
        .expect("create currency test temp dir")
}

fn binding(home: &std::path::Path) -> RootEnv {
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

struct Surface {
    app: Router,
    config_path: PathBuf,
    recorder: Arc<Recorder>,
    _scratch: TempDir,
}

fn surface(name: &str) -> Surface {
    let scratch = scratch(name);
    let home = scratch.path().join("home");
    std::fs::create_dir_all(&home).expect("create home");
    let workspace = scratch.path().join("proj");
    std::fs::create_dir_all(&workspace).expect("create workspace");
    let root = workspace.to_string_lossy().into_owned();
    let env = binding(&home);
    let config_path = env.user_config_load_path();
    std::fs::create_dir_all(config_path.parent().expect("config dir")).expect("config dir");
    std::fs::write(&config_path, "default_model = \"vendor/m\"\n").expect("seed config");
    let bc = Arc::new(Broadcaster::new());
    let recorder = Arc::new(Recorder::default());
    let hub = Arc::new(Hub::with_options(
        HubPaths {
            state_root: scratch.path().join("state"),
        },
        HubOptions {
            spec: RuntimeSpec {
                model: String::new(),
                provider_posture: ProviderPosture::Unconfigured,
                workspace_root: root.clone(),
                ..RuntimeSpec::default()
            },
            kit: Arc::new(Kit {
                bc: bc.clone(),
                sink: recorder.clone(),
            }),
            extension_surfaces: None,
            legacy_migration: None,
            legacy_listings: None,
        },
    ));
    hub.open_runtime(OpenRuntimeRequest {
        root,
        ..OpenRuntimeRequest::default()
    })
    .expect("runtime opens");
    Surface {
        app: build_router(
            hub,
            RouterConfig {
                token: "tkn".to_owned(),
                config_binding: Some(env),
                config_path: Some(config_path.clone()),
                ..RouterConfig::default()
            },
        ),
        config_path,
        recorder,
        _scratch: scratch,
    }
}

async fn call(
    app: &Router,
    method: Method,
    path: &str,
    body: &str,
) -> (StatusCode, serde_json::Value) {
    let request = Request::builder()
        .method(method)
        .uri(path)
        .header(COOKIE, format!("{TOKEN_COOKIE}=tkn"))
        .header(CONTENT_TYPE, "application/json")
        .body(Body::from(body.to_owned()))
        .expect("static request");
    let response = app.clone().oneshot(request).await.expect("router call");
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .expect("body reads");
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null),
    )
}

fn keys(body: &serde_json::Value) -> BTreeSet<String> {
    body.as_object()
        .expect("an object body")
        .keys()
        .cloned()
        .collect()
}

/// Go `displayCurrencySettings` over a file that stated nothing: the shell's
/// empty answer, with `unconverted` a present empty list.
#[tokio::test]
async fn the_read_answers_the_shell_empty_shape_for_a_plain_file() {
    let surface = surface("currency-read");
    let (status, body) = call(&surface.app, Method::GET, "/rt/r1/display-currency", "").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["mode"], "auto");
    assert_eq!(body["unconverted"], serde_json::json!([]));
    assert_eq!(
        keys(&body),
        ["mode", "path", "unconverted"]
            .iter()
            .map(|k| (*k).to_owned())
            .collect::<BTreeSet<String>>(),
        "the read's field set is the shell's interface and nothing else"
    );
    assert_eq!(
        body["path"].as_str().expect("a stated path"),
        surface.config_path.to_string_lossy(),
        "the read names the file it came from"
    );
}

/// The success arm at the boundary that consumes it: the file holds the code, the
/// answer is the fresh read, and exactly one `display_currency` notice reaches
/// the runtime's sink — which is what rebinds the quote sink without a rebuild.
#[tokio::test]
async fn the_write_lands_and_announces_once_to_the_runtime_sink() {
    let surface = surface("currency-write");
    let (status, body) = call(
        &surface.app,
        Method::POST,
        "/rt/r1/display-currency",
        r#"{"mode":"CNY"}"#,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["mode"], "CNY");

    let stored = reasonix_config::Config::load_for_edit(&surface.config_path);
    assert_eq!(stored.display_currency_pref(), "CNY");
    assert_eq!(
        surface.recorder.currency_notices().len(),
        1,
        "one notice per accepted write"
    );
    let notice = &surface.recorder.currency_notices()[0];
    assert_eq!(notice.detail, "CNY");

    let (status, body) = call(&surface.app, Method::GET, "/rt/r1/display-currency", "").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["mode"], "CNY", "the read tracks what was written");
}

/// Go's 400 for a mode outside the three, and the bad-body refusal for a body
/// its decoder rejected: two identities, never a sentence.
#[tokio::test]
async fn the_write_refuses_a_bad_mode_and_a_bad_body() {
    let surface = surface("currency-refuse");
    let before = std::fs::read(&surface.config_path).expect("seed bytes");
    let (status, body) = call(
        &surface.app,
        Method::POST,
        "/rt/r1/display-currency",
        r#"{"mode":"EUR"}"#,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["code"], "display_currency.invalid");
    assert!(
        body["params"]["detail"]
            .as_str()
            .is_some_and(|detail| detail.contains("EUR")),
        "the refused mode is stated where the shell can show it: {body}"
    );

    let (status, body) = call(
        &surface.app,
        Method::POST,
        "/rt/r1/display-currency",
        "not json at all",
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["code"], "request.bad_body");

    assert_eq!(
        std::fs::read(&surface.config_path).expect("bytes after"),
        before,
        "a refused write never rewrites the file it refused to change"
    );
    assert!(surface.recorder.currency_notices().is_empty());
}

/// Only the two verbs Go registers answer: a third method is the typed 405, and
/// the bare hub path reaches the same pane through the default dispatch.
#[tokio::test]
async fn the_route_refuses_a_method_the_shell_never_drives() {
    let surface = surface("currency-method");
    let (status, body) = call(&surface.app, Method::DELETE, "/rt/r1/display-currency", "").await;
    assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED);
    assert_eq!(body["code"], "request.method_not_allowed");
    // Go's `routeDefault` forwards a bare path to the local server's own mux
    // (hub.go, and router.rs's `serve_mounted` here), which is how the shell's
    // unprefixed `get("/display-currency")` reaches the pane at all.
    let (status, body) = call(&surface.app, Method::GET, "/display-currency", "").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        keys(&body),
        ["mode", "path", "unconverted"]
            .iter()
            .map(|k| (*k).to_owned())
            .collect::<BTreeSet<String>>(),
        "the bare path answers the same pane the runtime prefix does"
    );
}

/// Go's `display_currency_settings.go` reads no `s.grants` on either arm and
/// names the path in neither reach table, so both stay out: a grant invented
/// here would refuse the pin the reference answers.
#[test]
fn the_pane_is_in_no_grant_or_reach_table() {
    assert!(
        !GRANT_ROUTES
            .iter()
            .any(|row| row.path == "/display-currency"),
        "Go gates neither arm of this route"
    );
    for method in [Method::GET, Method::POST] {
        assert!(!host_only_route(&method, "/display-currency"));
        assert!(!window_route(&method, "/display-currency"));
    }
}
