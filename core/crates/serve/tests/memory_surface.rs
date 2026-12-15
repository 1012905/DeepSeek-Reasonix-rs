//! The memory family through the production router: the hub opens a real
//! runtime whose controller owns an on-disk store, and every verb the Studio
//! memory panel drives is answered at the hub mount — the catalog, the edit,
//! the forget, the confirmation, the history, and bringing a revision back.

use std::path::PathBuf;
use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::http::Method;
use axum::http::header::{CONTENT_TYPE, COOKIE};
use reasonix_agent::sink::Sink;
use reasonix_contract::eventwire::event::Event;
use reasonix_contract::memory_recall::MemoryRecallAudit;
use reasonix_serve::gate::TOKEN_COOKIE;
use reasonix_serve::router::{RouterConfig, build_router};
use reasonix_session::fanout::{BroadcasterHandle, Subscription, SubscriptionMode};
use reasonix_session::hub::{
    Hub, HubOptions, HubPaths, ProviderPosture, RuntimeKit, RuntimeKitFactory, RuntimeSpec,
};
use reasonix_session::model::{OpenRuntimeRequest, RuntimeId};
use reasonix_state::memory::{FactType, Memory};
use tempfile::TempDir;
use tower::ServiceExt as _;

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
    fn emit(&self, _event: Event) {}
    fn record_memory_recall(&self, _audit: MemoryRecallAudit) {}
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

fn scratch(name: &str) -> TempDir {
    let base = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../target/test-tmp");
    std::fs::create_dir_all(&base).expect("create test-tmp base");
    tempfile::Builder::new()
        .prefix(name)
        .tempdir_in(&base)
        .expect("create memory test temp dir")
}

struct Surface {
    app: Router,
    hub: Arc<Hub>,
    _scratch: TempDir,
}

/// The hub's own open path, so the routes reach the store the controller loaded.
fn surface(name: &str) -> Surface {
    let scratch = scratch(name);
    let workspace = scratch.path().join("proj");
    std::fs::create_dir_all(&workspace).expect("create workspace");
    let root = workspace.to_string_lossy().into_owned();
    let hub = Arc::new(Hub::with_options(
        HubPaths {
            state_root: scratch.path().to_path_buf(),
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
    hub.open_runtime(OpenRuntimeRequest {
        root,
        ..OpenRuntimeRequest::default()
    })
    .expect("placeholder open");
    let app = build_router(
        hub.clone(),
        RouterConfig {
            token: "tkn".to_owned(),
            config_path: Some(scratch.path().join("config.toml")),
            ..RouterConfig::default()
        },
    );
    Surface {
        app,
        hub,
        _scratch: scratch,
    }
}

/// The store the mounted routes read is the controller's own.
fn store(surface: &Surface) -> reasonix_state::memory::Store {
    surface
        .hub
        .turn_controller(RuntimeId("r1".to_owned()))
        .expect("turn controller")
        .memory()
        .expect("memory store")
        .state_store()
        .clone()
}

/// One fact written through that store, so the panel starts from a saved fact
/// rather than an empty directory.
fn seed(name: &str, description: &str, body: &str) -> Surface {
    let surface = surface(name);
    store(&surface)
        .save(Memory {
            name: name.to_owned(),
            title: name.to_owned(),
            description: description.to_owned(),
            body: body.to_owned().into(),
            fact_type: FactType::Project,
            ..Memory::default()
        })
        .expect("seed a fact");
    surface
}

async fn call(
    app: &Router,
    method: Method,
    path: &str,
    body: &str,
) -> (u16, serde_json::Value, String) {
    let builder = axum::extract::Request::builder()
        .method(method)
        .uri(path)
        // The shell declares JSON on every request, bodyless POSTs included,
        // which is what the guard's POST branch expects to see.
        .header(COOKIE, format!("{TOKEN_COOKIE}=tkn"))
        .header(CONTENT_TYPE, "application/json");
    let request = builder.body(Body::from(body.to_owned())).unwrap();
    let response = app.clone().oneshot(request).await.expect("router call");
    let status = response.status().as_u16();
    let raw = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .expect("body reads");
    let text = String::from_utf8_lossy(&raw).into_owned();
    (
        status,
        serde_json::from_slice(&raw).unwrap_or_default(),
        text,
    )
}

fn catalog_names(json: &serde_json::Value) -> Vec<String> {
    json["memories"]
        .as_array()
        .map(|rows| {
            rows.iter()
                .filter_map(|row| row["name"].as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

#[tokio::test]
async fn the_memory_family_answers_every_verb_the_panel_drives() {
    let surface = seed("hold-the-refactor", "holds the refactor", "wait for tests");
    let app = &surface.app;

    let (status, catalog, text) = call(app, Method::GET, "/memory", "").await;
    assert_eq!(status, 200, "the catalog reads: {text}");
    assert_eq!(catalog_names(&catalog), vec!["hold-the-refactor"]);
    assert_eq!(
        catalog["recallQuery"], "",
        "a turn that recalled nothing says so: {catalog}"
    );
    assert!(
        catalog["indexPath"]
            .as_str()
            .is_some_and(|path| !path.is_empty()),
        "the index the panel names: {catalog}"
    );
    let entry = &catalog["memories"][0];
    assert_eq!(entry["description"], "holds the refactor");
    assert_eq!(entry["type"], "project");
    assert_eq!(entry["activation"], "relevant");
    assert_eq!(entry["revision"], 1);
    assert_eq!(entry["new"], true, "an unreviewed fact is new: {entry}");

    let (status, saved, text) = call(
        app,
        Method::POST,
        "/memory/save",
        r#"{"name":"hold-the-refactor","title":"Hold the refactor",
           "description":"holds it until the suite is green","body":"wait for green",
           "activation":"pinned","importance":2,"type":"constraint"}"#,
    )
    .await;
    assert_eq!(status, 200, "an edit answers the file it wrote: {text}");
    assert!(
        saved["path"]
            .as_str()
            .is_some_and(|path| path.ends_with(".md")),
        "the written path: {saved}"
    );

    let (_, catalog, _) = call(app, Method::GET, "/memory", "").await;
    let entry = &catalog["memories"][0];
    assert_eq!(entry["title"], "Hold the refactor");
    assert_eq!(entry["activation"], "pinned");
    assert_eq!(entry["importance"], 2);
    assert_eq!(entry["type"], "constraint");
    assert_eq!(entry["revision"], 2, "the edit is a new revision");
    assert_eq!(
        entry.get("new"),
        None,
        "the fact the person just edited is not awaiting review: {entry}"
    );

    let (status, revisions, text) = call(
        app,
        Method::GET,
        "/memory/revisions?name=hold-the-refactor",
        "",
    )
    .await;
    assert_eq!(status, 200, "the history reads back: {text}");
    let rows = revisions["revisions"].as_array().expect("revisions");
    // A revision row is a wording the fact no longer carries: the active one is
    // the catalog's, so the edit's predecessor is what stays reachable here.
    assert_eq!(rows.len(), 1, "the replaced wording survives: {revisions}");
    assert_eq!(rows[0]["revision"], 1);
    assert_eq!(rows[0]["body"], "wait for tests");
    assert_eq!(
        rows[0].get("uses"),
        None,
        "a revision says nothing about the live retention read: {revisions}"
    );

    let (status, restored, text) = call(
        app,
        Method::POST,
        "/memory/restore",
        r#"{"name":"hold-the-refactor","revision":1}"#,
    )
    .await;
    assert_eq!(status, 200, "a revision comes back: {text}");
    assert_eq!(restored["name"], "hold-the-refactor");
    assert_eq!(restored["revision"], 3, "the restore is its own revision");
    let (_, catalog, _) = call(app, Method::GET, "/memory", "").await;
    assert_eq!(catalog["memories"][0]["body"], "wait for tests");

    let (status, _, text) = call(
        app,
        Method::POST,
        "/memory/confirm",
        r#"{"name":"hold-the-refactor"}"#,
    )
    .await;
    assert_eq!(status, 204, "a confirmation carries no body: {text}");
    let (_, catalog, _) = call(app, Method::GET, "/memory", "").await;
    assert_eq!(catalog["memories"][0]["uses"], 1, "the use was recorded");
    assert_eq!(catalog["memories"][0]["state"], "clear");

    let (status, _, text) = call(
        app,
        Method::POST,
        "/memory/forget",
        r#"{"name":"hold-the-refactor"}"#,
    )
    .await;
    assert_eq!(status, 204, "forgetting carries no body: {text}");
    let (status, catalog, text) = call(app, Method::GET, "/memory", "").await;
    assert_eq!(status, 200, "the catalog after the forget: {text}");
    assert_eq!(catalog_names(&catalog), Vec::<String>::new());
}

#[tokio::test]
async fn the_memory_family_refuses_a_missing_name_with_its_typed_code() {
    let surface = seed("forget-me", "gone soon", "body");
    let (status, refusal, text) = call(&surface.app, Method::POST, "/memory/save", r#"{}"#).await;
    assert_eq!(status, 400, "an unkeyed edit is refused: {text}");
    assert_eq!(refusal["code"], "request.missing_field");

    let (status, refusal, _) = call(
        &surface.app,
        Method::POST,
        "/memory/forget",
        r#"{"name":"  "}"#,
    )
    .await;
    assert_eq!(status, 400, "a blank name is no name: {refusal}");
    assert_eq!(refusal["code"], "request.missing_field");

    let (status, refusal, _) = call(&surface.app, Method::GET, "/memory/revisions", "").await;
    assert_eq!(status, 400, "a nameless history: {refusal}");
    assert_eq!(refusal["code"], "request.missing_field");

    let (status, refusal, _) = call(
        &surface.app,
        Method::POST,
        "/memory/save",
        r#"{"name":"forget-me","activation":"sometimes"}"#,
    )
    .await;
    assert_eq!(
        status, 400,
        "an activation the store cannot hold: {refusal}"
    );
    assert_eq!(refusal["code"], "request.bad_value");
    assert_eq!(refusal["params"]["field"], "activation");

    let (status, refusal, _) = call(
        &surface.app,
        Method::POST,
        "/memory/save",
        r#"{"name":"never-saved","body":"x"}"#,
    )
    .await;
    assert_eq!(status, 404, "a fact nobody wrote: {refusal}");
    assert_eq!(refusal["code"], "request.not_found");
}

#[tokio::test]
async fn the_memory_family_refuses_a_wrong_method_with_the_typed_envelope() {
    let surface = surface("memory-method");
    for (method, path) in [
        (Method::PUT, "/memory"),
        (Method::GET, "/memory/save"),
        (Method::GET, "/memory/forget"),
        (Method::POST, "/memory/revisions"),
        (Method::GET, "/memory/restore"),
    ] {
        let verb = method.clone();
        let (status, refusal, _) = call(&surface.app, method, path, "").await;
        assert_eq!(status, 405, "{verb} {path} is not mounted: {refusal}");
        assert_eq!(refusal["code"], "request.method_not_allowed");
    }
}
