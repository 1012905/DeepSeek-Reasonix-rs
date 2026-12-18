use std::sync::{Arc, Mutex};

use axum::Router;
use axum::body::Body;
use axum::http::{Method, StatusCode};
use axum::response::Response;
use reasonix_agent::sink::Sink;
use reasonix_contract::eventwire::event::Event;
use reasonix_contract::memory_recall::MemoryRecallAudit;
use reasonix_session::fanout::{BroadcasterHandle, Subscription, SubscriptionMode};
use reasonix_session::hub::{
    Hub, HubOptions, HubPaths, ProviderPosture, RuntimeKit, RuntimeKitFactory, RuntimeSpec,
};
use reasonix_session::model::{OpenRuntimeRequest, RuntimeId};

use crate::router::{RouterConfig, build_router};
use crate::test_support::tempdir;

fn router() -> Router {
    let tmp = tempdir();
    build_router(
        Arc::new(Hub::new(HubPaths {
            state_root: tmp.path().to_path_buf(),
        })),
        RouterConfig {
            token: "tkn".to_owned(),
            ..RouterConfig::default()
        },
    )
}

fn request(method: Method, path: &str) -> axum::extract::Request<Body> {
    let is_post = method == Method::POST;
    let mut builder = axum::extract::Request::builder()
        .method(method)
        .uri(path)
        .header(
            axum::http::header::COOKIE,
            format!("{}=tkn", crate::gate::TOKEN_COOKIE),
        );
    if is_post {
        // The CSRF guard refuses a POST that is not application/json before
        // the router ever sees it.
        builder = builder.header(axum::http::header::CONTENT_TYPE, "application/json");
    }
    let body = if is_post {
        Body::from("{}")
    } else {
        Body::empty()
    };
    builder.body(body).unwrap()
}

async fn oneshot(router: Router, request: axum::extract::Request<Body>) -> Response {
    use tower::ServiceExt as _;
    router.oneshot(request).await.expect("router call")
}

async fn json_of(response: Response) -> (StatusCode, serde_json::Value) {
    let status = response.status();
    let body = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .unwrap();
    let json = serde_json::from_slice(&body)
        .unwrap_or_else(|e| panic!("non-JSON body for status {status}: {e}; body {body:?}"));
    (status, json)
}

#[tokio::test]
async fn protocols_answers_the_wire_catalog() {
    let (status, json) =
        json_of(oneshot(router(), request(Method::GET, "/providers/protocols")).await).await;
    assert_eq!(status, StatusCode::OK);
    let kinds: Vec<String> = json
        .as_array()
        .expect("the protocol catalog is an array")
        .iter()
        .map(|entry| entry["kind"].as_str().unwrap_or_default().to_owned())
        .collect();
    assert!(kinds.contains(&"openai".to_owned()), "kinds = {kinds:?}");
    assert!(kinds.contains(&"anthropic".to_owned()), "kinds = {kinds:?}");
}

#[tokio::test]
async fn the_source_list_answers_an_array() {
    let (status, json) = json_of(oneshot(router(), request(Method::GET, "/providers")).await).await;
    assert_eq!(status, StatusCode::OK);
    assert!(json.is_array(), "the source list is an array: {json}");
}

#[tokio::test]
async fn a_wrong_method_on_the_catalog_answers_the_typed_405() {
    let (status, json) =
        json_of(oneshot(router(), request(Method::POST, "/providers/protocols")).await).await;
    assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED);
    assert_eq!(json["code"], crate::refuse::METHOD_NOT_ALLOWED);
}

struct NullBroadcaster;

impl BroadcasterHandle for NullBroadcaster {
    fn subscribe(&self, _mode: SubscriptionMode) -> Subscription {
        let (_tx, rx) = tokio::sync::mpsc::channel(1);
        Subscription::new(Box::new(rx), Box::new(|| {}))
    }
    fn watermark(&self) -> i64 {
        0
    }
    fn replay(&self, _after: i64) -> (Vec<bytes::Bytes>, bool) {
        (Vec::new(), true)
    }
}

struct NullSink;

impl Sink for NullSink {
    fn emit(&self, _e: Event) {}
    fn record_memory_recall(&self, _a: MemoryRecallAudit) {}
}

struct TestKit;

impl RuntimeKitFactory for TestKit {
    fn kit(&self) -> RuntimeKit {
        RuntimeKit {
            broadcaster: Arc::new(NullBroadcaster),
            sink: Arc::new(NullSink),
            approval: None,
        }
    }
}

/// A resolver that records the reference it was asked for and answers one
/// fixed spec (Go's `leaveNoProvider` seam double).
struct RecordingResolver {
    asked: Arc<Mutex<Vec<String>>>,
    spec: RuntimeSpec,
}

impl reasonix_session::seams::ProviderSpecResolver for RecordingResolver {
    fn runtime_spec(&self, model_ref: &str) -> Option<RuntimeSpec> {
        self.asked
            .lock()
            .expect("asked lock")
            .push(model_ref.to_owned());
        // Nothing is configured while the pane is on the stand-in, so an open
        // that names no model resolves nothing and keeps the placeholder.
        (!model_ref.trim().is_empty()).then(|| self.spec.clone())
    }
}

/// A hub holding one placeholder runtime, the router mounted over it, and the
/// references the host was asked to move the placeholder onto.
struct PlaceholderHost {
    _tmp: tempfile::TempDir,
    hub: Arc<Hub>,
    router: Router,
    asked: Arc<Mutex<Vec<String>>>,
}

impl PlaceholderHost {
    fn new(source: impl FnOnce(&str) -> RuntimeSpec) -> Self {
        let tmp = tempdir();
        let workspace = tmp.path().join("proj");
        std::fs::create_dir_all(&workspace).unwrap();
        let root = workspace.to_string_lossy().into_owned();
        let hub = Arc::new(Hub::with_options(
            HubPaths {
                state_root: tmp.path().to_path_buf(),
            },
            HubOptions {
                spec: RuntimeSpec {
                    model: String::new(),
                    provider_posture: ProviderPosture::Unconfigured,
                    workspace_root: root.clone(),
                    ..RuntimeSpec::default()
                },
                kit: Arc::new(TestKit),
                extension_surfaces: None,
                legacy_migration: None,
                legacy_listings: None,
            },
        ));
        let asked = Arc::new(Mutex::new(Vec::new()));
        hub.set_provider_spec_resolver(Arc::new(RecordingResolver {
            asked: asked.clone(),
            spec: source(&root),
        }));
        hub.open_runtime(OpenRuntimeRequest {
            root,
            ..OpenRuntimeRequest::default()
        })
        .expect("placeholder open");
        let router = build_router(
            hub.clone(),
            RouterConfig {
                token: "tkn".to_owned(),
                config_path: Some(tmp.path().join("config.toml")),
                // These tests drive the writes behind the host grant, so the
                // host they stand for is one that opened it.
                grants: crate::host_grants::HostGrants::NONE.allow_provider_edit(),
                ..RouterConfig::default()
            },
        );
        Self {
            _tmp: tmp,
            hub,
            router,
            asked,
        }
    }

    fn configured(&self) -> bool {
        self.hub
            .turn_controller(RuntimeId("r1".into()))
            .expect("turn controller")
            .provider_configured()
    }
}

fn usable_source(root: &str) -> RuntimeSpec {
    RuntimeSpec {
        endpoint: "http://127.0.0.1:1".to_owned(),
        api_key: "k".to_owned(),
        model: "pro".to_owned(),
        provider_ref: "deepseek/pro".to_owned(),
        workspace_root: root.to_owned(),
        ..RuntimeSpec::default()
    }
}

fn post(path: &str, body: &str) -> axum::extract::Request<Body> {
    axum::extract::Request::builder()
        .method(Method::POST)
        .uri(path)
        .header(
            axum::http::header::COOKIE,
            format!("{}=tkn", crate::gate::TOKEN_COOKIE),
        )
        .header(axum::http::header::CONTENT_TYPE, "application/json")
        .body(Body::from(body.to_owned()))
        .unwrap()
}

const DRAFT: &str = r#"{"name":"deepseek","kind":"openai","baseUrl":"https://api.deepseek.com","models":["flash","pro"],"default":"pro"}"#;

#[tokio::test]
async fn a_saved_source_moves_an_open_placeholder_runtime_onto_it() {
    let host = PlaceholderHost::new(usable_source);
    assert!(!host.configured(), "the pane starts on the stand-in");

    let (status, json) =
        json_of(oneshot(host.router.clone(), post("/providers", DRAFT)).await).await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["name"], "deepseek");
    assert_eq!(json["models"][1], "pro");
    assert_eq!(
        *host.asked.lock().expect("asked lock"),
        vec![String::new(), "deepseek/pro".to_owned()],
        "the open resolves nothing, then the runtime is re-pointed at the source just saved"
    );
    assert!(
        host.configured(),
        "the placeholder is gone without a restart"
    );
    assert_eq!(
        host.hub.runtimes().len(),
        1,
        "the pane keeps its one runtime"
    );
}

#[tokio::test]
async fn an_installed_preset_moves_an_open_placeholder_runtime_onto_it() {
    let host = PlaceholderHost::new(usable_source);

    let (status, json) = json_of(
        oneshot(
            host.router.clone(),
            post("/providers/presets/install", r#"{"presetId":"glm-cn"}"#),
        )
        .await,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{json}");
    let name = json["names"][0].as_str().expect("the installed name");
    let asked = host.asked.lock().expect("asked lock").clone();
    assert_eq!(asked.len(), 2, "asked = {asked:?}");
    assert_eq!(asked[0], "", "the open resolves nothing: asked = {asked:?}");
    assert!(
        asked[1].starts_with(&format!("{name}/")),
        "asked = {asked:?}"
    );
    assert!(host.configured());
}

#[tokio::test]
async fn a_source_the_host_cannot_activate_answers_the_typed_refusal() {
    let host = PlaceholderHost::new(|root| {
        let mut unusable = usable_source(root);
        unusable.endpoint = "  ".to_owned();
        unusable
    });

    let (status, json) =
        json_of(oneshot(host.router.clone(), post("/providers", DRAFT)).await).await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{json}");
    assert_eq!(json["code"], "provider.activation_failed");
    assert_eq!(json["params"]["modelRef"], "deepseek/pro");
    assert_eq!(json["params"]["runtime"], "r1");
    assert!(
        !host.configured(),
        "the placeholder survives a refused activation"
    );
}

/// Go mounts the whole `Server.routes()` under `/rt/{id}`, so the window's
/// own port reaches the model sources while a session is open; a 404 there is
/// a settings page that cannot add one.
#[tokio::test]
async fn a_pane_port_reaches_the_model_sources() {
    let host = PlaceholderHost::new(usable_source);

    let (status, json) = json_of(
        oneshot(
            host.router.clone(),
            request(Method::GET, "/rt/r1/providers"),
        )
        .await,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert!(json.is_array(), "the source list is an array: {json}");

    let (status, json) =
        json_of(oneshot(host.router.clone(), post("/rt/r1/providers", DRAFT)).await).await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert!(
        host.configured(),
        "a source saved through the pane port moves the open placeholder"
    );
}
