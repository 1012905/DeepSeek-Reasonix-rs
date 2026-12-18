//! The pending-queue family through the production router: the hub opens a
//! real runtime, its controller is bound to an on-disk inbox, and every verb
//! the Studio panel drives is answered at `/rt/r1/` — the manifest, both
//! intents, the edit, the move, the hold, and taking a line back.

use std::path::{Path, PathBuf};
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
use reasonix_state::sessioninbox::{Limits, Store};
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
        .expect("create inbox test temp dir")
}

struct Surface {
    app: Router,
    _scratch: TempDir,
}

/// The hub's own open path, with the queue bound to a real store file.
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
    let ctrl = hub
        .turn_controller(RuntimeId("r1".to_owned()))
        .expect("turn controller");
    ctrl.set_inbox(Arc::new(open_store(&scratch.path().join("session.jsonl"))));
    Surface {
        app: build_router(
            hub,
            RouterConfig {
                token: "tkn".to_owned(),
                config_path: Some(scratch.path().join("config.toml")),
                ..RouterConfig::default()
            },
        ),
        _scratch: scratch,
    }
}

fn open_store(path: &Path) -> Store {
    Store::open(path, Limits::default()).expect("open test inbox")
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

fn queue_ids(manifest: &serde_json::Value) -> Vec<String> {
    manifest["items"]
        .as_array()
        .map(|rows| {
            rows.iter()
                .filter_map(|row| row["id"].as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

#[tokio::test]
async fn the_queue_family_answers_every_verb_the_panel_drives() {
    let surface = surface("inbox-surface");
    let app = &surface.app;

    // An empty queue is the empty list the reference route encodes, not the
    // store's absent slice, so no reader has to know the difference.
    let (status, empty, _) = call(app, Method::GET, "/rt/r1/inbox", "").await;
    assert_eq!(status, 200, "the manifest reads: {empty}");
    assert_eq!(
        empty["items"],
        serde_json::json!([]),
        "an empty queue: {empty}"
    );

    let (status, followup, _) = call(
        app,
        Method::POST,
        "/rt/r1/inbox/items",
        r#"{"input":"hold the refactor","intent":"followup"}"#,
    )
    .await;
    assert_eq!(status, 202, "a queued line answers its receipt: {followup}");
    let first = followup["itemId"].as_str().expect("queued id").to_owned();
    assert_eq!(followup["disposition"], "queued_followup");

    let (status, steer, _) = call(
        app,
        Method::POST,
        "/rt/r1/inbox/items",
        r#"{"input":"use the table, not the list","intent":"steer"}"#,
    )
    .await;
    assert_eq!(status, 202, "a steer line queues too: {steer}");
    let second = steer["itemId"].as_str().expect("queued id").to_owned();

    let (status, manifest, _) = call(app, Method::GET, "/rt/r1/inbox", "").await;
    assert_eq!(status, 200);
    assert_eq!(queue_ids(&manifest), vec![first.clone(), second.clone()]);

    // The body is a separate read: the manifest keeps only the preview.
    let (status, item, item_text) =
        call(app, Method::GET, &format!("/rt/r1/inbox/items/{first}"), "").await;
    assert_eq!(status, 200, "a line reads back: {item_text}");
    assert_eq!(item["envelope"]["displayText"], "hold the refactor");

    let (status, patched, _) = call(
        app,
        Method::PATCH,
        &format!("/rt/r1/inbox/items/{first}"),
        r#"{"input":"hold the refactor until tests pass"}"#,
    )
    .await;
    assert_eq!(status, 200, "an edit answers the new meta: {patched}");
    assert_eq!(patched["preview"], "hold the refactor until tests pass");

    let (status, body, _) = call(
        app,
        Method::POST,
        "/rt/r1/inbox/move",
        &format!(r#"{{"id":"{first}","toIndex":1}}"#),
    )
    .await;
    assert_eq!(status, 204, "a move carries no body: {body}");
    let (_, manifest, _) = call(app, Method::GET, "/rt/r1/inbox", "").await;
    assert_eq!(queue_ids(&manifest), vec![second.clone(), first.clone()]);

    let (status, body, _) = call(app, Method::POST, "/rt/r1/inbox/pause", "").await;
    assert_eq!(status, 204, "the hold carries no body: {body}");
    let (_, manifest, _) = call(app, Method::GET, "/rt/r1/inbox", "").await;
    assert_eq!(manifest["paused"], true);
    let (status, body, _) = call(app, Method::POST, "/rt/r1/inbox/resume", "").await;
    assert_eq!(status, 204, "the release carries no body: {body}");
    let (_, manifest, _) = call(app, Method::GET, "/rt/r1/inbox", "").await;
    assert_eq!(manifest["paused"], false);

    // A line that never ran has nothing to re-read, so the re-freeze verb is
    // the one the queue refuses by state rather than by code absence.
    let (status, refusal, _) = call(
        app,
        Method::POST,
        &format!("/rt/r1/inbox/items/{first}/retry"),
        "",
    )
    .await;
    assert_eq!(status, 409, "a queued retry is a state conflict: {refusal}");
    assert_eq!(refusal["code"], "inbox.invalid_state");

    let (status, refusal, _) = call(
        app,
        Method::POST,
        &format!("/rt/r1/inbox/items/{first}/refresh"),
        "",
    )
    .await;
    assert_eq!(
        status, 204,
        "a line with no frozen refs re-writes: {refusal}"
    );

    let (status, body, _) = call(
        app,
        Method::DELETE,
        &format!("/rt/r1/inbox/items/{first}"),
        "",
    )
    .await;
    assert_eq!(status, 204, "taking a line back: {body}");
    let (status, gone, _) =
        call(app, Method::GET, &format!("/rt/r1/inbox/items/{first}"), "").await;
    assert_eq!(status, 409, "a deleted line is a conflict: {gone}");
    assert_eq!(gone["code"], "inbox.not_found");

    let (status, manifest, _) = call(app, Method::GET, "/rt/r1/inbox", "").await;
    assert_eq!(status, 200);
    assert_eq!(queue_ids(&manifest), vec![second.clone()]);
}

#[tokio::test]
async fn the_queue_family_refuses_a_wrong_method_with_the_typed_envelope() {
    let surface = surface("inbox-method");
    let (status, json, _) = call(&surface.app, Method::PUT, "/rt/r1/inbox", "").await;
    assert_eq!(status, 405, "an unmounted verb: {json}");
    assert_eq!(json["code"], "request.method_not_allowed");
}

/// The hub's dispatch strips the runtime prefix out of the request it forwards,
/// and the pairing the device gate stamped has to survive that rewrite: it is
/// the only record of which device queued the line.
#[tokio::test]
async fn a_device_line_keeps_its_pairing_through_the_runtime_dispatch() {
    let surface = surface("inbox-via");
    let builder = axum::extract::Request::builder()
        .method(Method::POST)
        .uri("/rt/r1/inbox/items")
        .header(COOKIE, format!("{TOKEN_COOKIE}=tkn"))
        .header(CONTENT_TYPE, "application/json");
    let mut request = builder
        .body(Body::from(r#"{"input":"from the phone"}"#))
        .expect("request");
    reasonix_serve::reach::mark_device_reach(&mut request, "d1", 2);
    let response = surface
        .app
        .clone()
        .oneshot(request)
        .await
        .expect("router call");
    assert_eq!(response.status(), 202);
    let raw = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .expect("body reads");
    let id = serde_json::from_slice::<serde_json::Value>(&raw).expect("receipt")["itemId"]
        .as_str()
        .expect("queued id")
        .to_owned();

    let (status, item, _) = call(
        &surface.app,
        Method::GET,
        &format!("/rt/r1/inbox/items/{id}"),
        "",
    )
    .await;
    assert_eq!(status, 200, "the line reads back: {item}");
    assert_eq!(
        item["envelope"]["via"],
        serde_json::json!({"device": "d1", "ordinal": 2}),
        "the dispatch preserves the pairing it was forwarded with: {item}"
    );
}
