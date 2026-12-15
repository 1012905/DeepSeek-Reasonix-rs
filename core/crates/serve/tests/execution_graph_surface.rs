//! `GET /execution-graph` through the production router: the hub opens a real
//! runtime, its broadcaster is the one the route numbers, and the flat body the
//! Studio shell bootstraps from is what the mounted route encodes.

use std::path::PathBuf;
use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::http::Method;
use axum::http::header::{CACHE_CONTROL, CONTENT_TYPE, COOKIE, ETAG, IF_NONE_MATCH};
use reasonix_agent::sink::Sink;
use reasonix_contract::eventwire::event::Event;
use reasonix_contract::memory_recall::MemoryRecallAudit;
use reasonix_serve::broadcaster::Broadcaster;
use reasonix_serve::gate::TOKEN_COOKIE;
use reasonix_serve::reach::{host_only_route, window_route};
use reasonix_serve::router::{RouterConfig, build_router};
use reasonix_session::fanout::BroadcasterHandle;
use reasonix_session::hub::{
    Hub, HubOptions, HubPaths, ProviderPosture, RuntimeKit, RuntimeKitFactory, RuntimeSpec,
};
use reasonix_session::model::{OpenRuntimeRequest, RuntimeId};
use tempfile::TempDir;
use tower::ServiceExt as _;

struct NullSink;

impl Sink for NullSink {
    fn emit(&self, _event: Event) {}
    fn record_memory_recall(&self, _audit: MemoryRecallAudit) {}
}

/// The runtime's fan-out is the production broadcaster, so the watermark the
/// route states is the number real frames were assigned.
struct Kit {
    bc: Arc<Broadcaster>,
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

fn scratch(name: &str) -> TempDir {
    let base = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../target/test-tmp");
    std::fs::create_dir_all(&base).expect("create test-tmp base");
    tempfile::Builder::new()
        .prefix(name)
        .tempdir_in(&base)
        .expect("create execution-graph test temp dir")
}

struct Surface {
    app: Router,
    bc: Arc<Broadcaster>,
    _scratch: TempDir,
}

/// The hub's own open path, with the runtime's transcript bound to a file in
/// the scratch directory so the rebuild reads real state.
fn surface(name: &str) -> Surface {
    let scratch = scratch(name);
    let workspace = scratch.path().join("proj");
    std::fs::create_dir_all(&workspace).expect("create workspace");
    let root = workspace.to_string_lossy().into_owned();
    let bc = Arc::new(Broadcaster::new());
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
            kit: Arc::new(Kit { bc: bc.clone() }),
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
    let ctrl = hub
        .turn_controller(RuntimeId("r1".to_owned()))
        .expect("turn controller");
    let transcript = scratch.path().join("sessions").join("alpha.jsonl");
    let dir = transcript.parent().expect("session dir");
    std::fs::create_dir_all(dir).expect("session dir");
    ctrl.set_session_path(&transcript.to_string_lossy());
    ctrl.set_session_dir(&dir.to_string_lossy());
    Surface {
        app: build_router(
            hub,
            RouterConfig {
                token: "tkn".to_owned(),
                config_path: Some(scratch.path().join("config.toml")),
                ..RouterConfig::default()
            },
        ),
        bc,
        _scratch: scratch,
    }
}

async fn ask(
    app: &Router,
    method: Method,
    path: &str,
    etag: Option<&str>,
) -> (u16, Vec<(String, String)>, Vec<u8>) {
    let mut builder = axum::extract::Request::builder()
        .method(method)
        .uri(path)
        .header(COOKIE, format!("{TOKEN_COOKIE}=tkn"))
        .header(CONTENT_TYPE, "application/json");
    if let Some(etag) = etag {
        builder = builder.header(IF_NONE_MATCH, etag);
    }
    let response = app
        .clone()
        .oneshot(builder.body(Body::empty()).expect("request"))
        .await
        .expect("router call");
    let status = response.status().as_u16();
    let held: Vec<(String, String)> = response
        .headers()
        .iter()
        .filter(|(name, _)| **name == ETAG || **name == CACHE_CONTROL)
        .map(|(name, value)| {
            (
                name.as_str().to_owned(),
                String::from_utf8_lossy(value.as_bytes()).into_owned(),
            )
        })
        .collect();
    let raw = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .expect("body reads");
    (status, held, raw.to_vec())
}

fn header<'a>(held: &'a [(String, String)], name: &str) -> &'a str {
    held.iter()
        .find(|(key, _)| key == name)
        .map(|(_, value)| value.as_str())
        .unwrap_or_default()
}

/// The runtime prefix the shell drives, and the same route unprefixed for a
/// window opened straight at the port: one flat object either way, revalidated
/// by a body ETag.
#[tokio::test]
async fn the_execution_graph_read_answers_the_flat_bootstrap() {
    let surface = surface("execution-graph-surface");
    surface.bc.emit(Event {
        kind: "turn_done".to_owned(),
        ..Event::default()
    });

    for path in ["/rt/r1/execution-graph", "/execution-graph"] {
        let (status, held, raw) = ask(&surface.app, Method::GET, path, None).await;
        let json: serde_json::Value = serde_json::from_slice(&raw).unwrap_or_default();
        assert_eq!(status, 200, "{path} answers the bootstrap: {json}");
        assert_eq!(json["schemaVersion"], 1, "{path}: {json}");
        assert_eq!(json["sessionId"], "alpha", "{path}: {json}");
        assert_eq!(json["watermark"], 1, "{path}: {json}");
        assert!(json["graph"].is_object(), "{path}: {json}");
        assert!(
            json.get("snapshot").is_none(),
            "{path} nests the snapshot: {json}"
        );
        assert_eq!(
            header(&held, "cache-control"),
            "private, max-age=0, must-revalidate",
            "{path}"
        );
        let etag = header(&held, "etag").to_owned();
        assert!(
            etag.len() == 66 && etag.starts_with('"'),
            "{path} carries a strong ETag: {etag}"
        );

        let (status, held, raw) = ask(&surface.app, Method::GET, path, Some(&etag)).await;
        assert_eq!(status, 304, "{path} revalidates: {raw:?}");
        assert!(raw.is_empty(), "a 304 carries no body");
        assert!(
            header(&held, "etag").is_empty(),
            "Go's 304 states no validator"
        );
    }
}

/// A method the shell never drives answers the typed 405: the route is mounted,
/// so no shape here falls through to the hub's unknown-route answer.
#[tokio::test]
async fn the_execution_graph_route_refuses_a_method_it_never_mounted() {
    let surface = surface("execution-graph-method");
    for path in ["/rt/r1/execution-graph", "/execution-graph"] {
        let (status, _, raw) = ask(&surface.app, Method::POST, path, None).await;
        let json: serde_json::Value = serde_json::from_slice(&raw).unwrap_or_default();
        assert_eq!(status, 405, "{path} is mounted, not absent: {json}");
        assert_eq!(json["code"], "request.method_not_allowed");
    }
}

/// Go names `/execution-graph` in neither `host_routes.go` nor the window mux,
/// so the read belongs to the kernel mux and owes no reach row.
#[test]
fn the_execution_graph_read_is_in_no_reach_table() {
    for (method, path) in [
        (Method::GET, "/execution-graph"),
        (Method::POST, "/execution-graph"),
        (Method::GET, "/rt/r1/execution-graph"),
    ] {
        assert!(
            !host_only_route(&method, path),
            "{method} {path} is host-only, which Go never says"
        );
        assert!(
            !window_route(&method, path),
            "{method} {path} is the window's own, which Go never says"
        );
    }
}
