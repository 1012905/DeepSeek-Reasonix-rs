//! `GET /history/tool/{call}` through the production router: the hub opens a
//! real runtime, its session holds a spilled tool call, and the window is cut
//! at `/rt/r1/` — the one shape the Studio shell can address.

use std::path::PathBuf;
use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::http::Method;
use axum::http::header::{CONTENT_TYPE, COOKIE};
use reasonix_agent::sink::Sink;
use reasonix_contract::eventwire::event::Event;
use reasonix_contract::memory_recall::MemoryRecallAudit;
use reasonix_contract::provider::{Message, Role, ToolCall};
use reasonix_serve::gate::TOKEN_COOKIE;
use reasonix_serve::router::{RouterConfig, build_router};
use reasonix_session::fanout::{BroadcasterHandle, Subscription, SubscriptionMode};
use reasonix_session::hub::{
    Hub, HubOptions, HubPaths, ProviderPosture, RuntimeKit, RuntimeKitFactory, RuntimeSpec,
};
use reasonix_session::model::{OpenRuntimeRequest, RuntimeId};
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
        .expect("create history test temp dir")
}

struct Surface {
    app: Router,
    _scratch: TempDir,
}

/// The hub's own open path, with one spilled tool call in the runtime's session.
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
    let session = hub
        .turn_controller(RuntimeId("r1".to_owned()))
        .expect("turn controller")
        .session()
        .clone();
    session.add(Message {
        role: Role::ASSISTANT,
        tool_calls: vec![ToolCall {
            id: "c1".to_owned(),
            name: "read_file".to_owned(),
            ..ToolCall::default()
        }],
        ..Message::default()
    });
    session.add(Message {
        role: Role::TOOL,
        tool_call_id: "c1".to_owned(),
        content: "abcdefghij".to_owned(),
        ..Message::default()
    });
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

async fn call(app: &Router, method: Method, path: &str) -> (u16, serde_json::Value) {
    let request = axum::extract::Request::builder()
        .method(method)
        .uri(path)
        .header(COOKIE, format!("{TOKEN_COOKIE}=tkn"))
        .header(CONTENT_TYPE, "application/json")
        .body(Body::empty())
        .unwrap();
    let response = app.clone().oneshot(request).await.expect("router call");
    let status = response.status().as_u16();
    let raw = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .expect("body reads");
    (status, serde_json::from_slice(&raw).unwrap_or_default())
}

/// The hub strips its prefix by rewriting the URI, which leaves the runtime id in
/// the path-parameter map the child route reads: a bare scalar target sees two
/// params, rejects the request, and the whole window answers nothing for the shell.
#[tokio::test]
async fn the_tool_window_reads_through_the_runtime_dispatch() {
    let surface = surface("history-tool");
    let (status, page) = call(
        &surface.app,
        Method::GET,
        "/rt/r1/history/tool/c1?offset=2&limit=4",
    )
    .await;
    assert_eq!(status, 200, "the window reads back: {page}");
    assert_eq!(page["callId"], "c1");
    assert_eq!(page["text"], "cdef");
    assert_eq!(page["bytes"], 10);
    assert_eq!(page["offset"], 2);
    assert_eq!(page["truncated"], true);

    let (status, whole) = call(&surface.app, Method::GET, "/rt/r1/history/tool/c1").await;
    assert_eq!(status, 200, "an uncut read works too: {whole}");
    assert_eq!(whole["text"], "abcdefghij");
    assert_eq!(whole["truncated"], false);

    let (status, refusal) = call(&surface.app, Method::GET, "/rt/r1/history/tool/nope").await;
    assert_eq!(status, 404, "an unknown call is a 404: {refusal}");
    assert_eq!(refusal["code"], "tool.output_unknown");

    let (status, refusal) = call(&surface.app, Method::GET, "/rt/r1/history/tool/c1?limit=0").await;
    assert_eq!(status, 400, "a zero limit is a range: {refusal}");
    assert_eq!(refusal["code"], "tool.output_range");
}

#[tokio::test]
async fn the_tool_window_refuses_a_wrong_method_with_the_typed_envelope() {
    let surface = surface("history-tool-method");
    let (status, json) = call(
        &surface.app,
        Method::POST,
        "/rt/r1/history/tool/c1?offset=0",
    )
    .await;
    assert_eq!(status, 405, "an unmounted verb: {json}");
    assert_eq!(json["code"], "request.method_not_allowed");
}

/// The settings port reaches a runtime's mux through a second prefix, so it too
/// leaves params behind on the way in. The window belongs to the runtime, and a
/// page opened from the settings side has to read it as the session pane does.
#[tokio::test]
async fn the_tool_window_reads_under_the_settings_prefix_too() {
    let surface = surface("history-tool-settings");
    let (status, page) = call(
        &surface.app,
        Method::GET,
        "/host/settings/runtime/r1/history/tool/c1?offset=4&limit=3",
    )
    .await;
    assert_eq!(status, 200, "the same window through the prefix: {page}");
    assert_eq!(page["callId"], "c1");
    assert_eq!(page["text"], "efg");
}
