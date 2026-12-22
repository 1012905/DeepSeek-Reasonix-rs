//! The runtime-side viewed mark and the running tool-call stop through the
//! production router (Go `session_viewed.go:7` and `tool_calls.go:6`, both on
//! the bare per-`Server` mux): each verb answers at `/rt/r1/` and unprefixed
//! through routeDefault's first-runtime passthrough, never on the hub mux.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::Router;
use axum::body::Body;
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
use reasonix_serve::refuse::METHOD_NOT_ALLOWED;
use reasonix_serve::router::{RouterConfig, build_router};
use reasonix_session::fanout::BroadcasterHandle;
use reasonix_session::hub::{
    Hub, HubOptions, HubPaths, ProviderPosture, RuntimeKit, RuntimeKitFactory, RuntimeSpec,
};
use reasonix_session::model::{OpenRuntimeRequest, RuntimeId};
use reasonix_state::sessionstore::eventlog::record::CreatedAt;
use tempfile::TempDir;
use tower::ServiceExt as _;

struct NullSink;

impl Sink for NullSink {
    fn emit(&self, _event: Event) {}
    fn record_memory_recall(&self, _audit: MemoryRecallAudit) {}
}

struct StopKit;

impl RuntimeKitFactory for StopKit {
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
        .expect("create mount-slice test temp dir")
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

struct Surface {
    app: Router,
    transcript: PathBuf,
    // Set when the fixture points the controller at the transcript.
    open: bool,
    _scratch: TempDir,
}

/// The hub's own open path with one transcript on disk; `viewed` decides
/// whether the controller names it, which is the state a resumed pane has
/// and a fresh one does not.
fn surface(name: &str, viewed: bool) -> Surface {
    let scratch = scratch(name);
    let home = scratch.path().join("home");
    std::fs::create_dir_all(&home).expect("create home");
    let workspace = scratch.path().join("proj");
    std::fs::create_dir_all(&workspace).expect("create workspace");
    let root = workspace.to_string_lossy().into_owned();
    let transcript = scratch.path().join("20261117-120000.000000000-model.jsonl");
    std::fs::write(
        &transcript,
        "{\"role\":\"user\",\"content\":\"a saved turn\"}\n",
    )
    .expect("seed the transcript");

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
            kit: Arc::new(StopKit),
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
    if viewed {
        hub.turn_controller(RuntimeId("r1".to_owned()))
            .expect("the opened runtime has its controller")
            .set_session_path(&transcript.to_string_lossy());
    }
    let app = build_router(
        hub,
        RouterConfig {
            token: TOKEN.to_owned(),
            config_binding: Some(binding(&home)),
            ..RouterConfig::default()
        },
    );
    Surface {
        app,
        transcript,
        open: viewed,
        _scratch: scratch,
    }
}

const TOKEN: &str = "tkn";

async fn post(app: &Router, path: &str) -> (StatusCode, serde_json::Value) {
    let request = axum::extract::Request::builder()
        .method(Method::POST)
        .uri(path)
        .header(COOKIE, format!("{TOKEN_COOKIE}={TOKEN}"))
        .header(CONTENT_TYPE, "application/json")
        .body(Body::empty())
        .expect("static request");
    let response = app.clone().oneshot(request).await.expect("router call");
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .unwrap();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null),
    )
}

fn meta(path: &Path) -> Option<reasonix_state::sessionstore::branch::BranchMeta> {
    reasonix_state::sessionstore::branch::load_branch_meta(path).expect("the sidecar reads")
}

/// Go `sessionViewed`: the mark rides the controller's own path, so the body
/// carries nothing; both faces answer 204 and the sidecar stops being unread.
#[tokio::test]
async fn the_runtime_viewed_mark_clears_the_open_sessions_stamps_on_both_faces() {
    let fix = surface("mc-viewed", true);
    reasonix_state::sessionstore::session_unread::record_session_finished(
        &fix.transcript,
        CreatedAt::now(),
        true,
    )
    .expect("seed the unread stamps");
    assert!(meta(&fix.transcript).expect("sidecar exists").unread());
    let (status, json) = post(&fix.app, "/rt/r1/sessions/viewed").await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{json}");
    assert!(
        !meta(&fix.transcript).unwrap().unread(),
        "the mark survived"
    );

    reasonix_state::sessionstore::session_unread::record_session_finished(
        &fix.transcript,
        CreatedAt::now(),
        true,
    )
    .expect("re-seed for the default face");
    let (status, json) = post(&fix.app, "/sessions/viewed").await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{json}");
    assert!(!meta(&fix.transcript).unwrap().unread());
}

/// A fresh runtime has no transcript named yet: the empty path is the store's
/// own no-op, answered like every success, not a failure (Go leaves `ok`).
#[tokio::test]
async fn a_runtime_without_an_open_transcript_answers_the_viewed_mark_with_204() {
    let fix = surface("mc-viewed-unbound", false);
    for path in ["/rt/r1/sessions/viewed", "/sessions/viewed"] {
        let (status, json) = post(&fix.app, path).await;
        assert_eq!(status, StatusCode::NO_CONTENT, "{path}: {json}");
    }
}

/// Go `cancelToolCall` answers 409 `tool_call.not_running` for an id with no
/// running call. Today's Rust seam cannot produce that answer:
/// `CallStops::cancel` returns true for an unregistered id (the one before the
/// first frame and after eviction), so both faces ride it to 204. This test
/// pins what the mount answers now and names the divergence — fixing the
/// return is kernel work this lane must not carry (brief: mount-only).
#[tokio::test]
async fn a_tool_call_stop_rides_the_registry_currently_always_accepting() {
    let fix = surface("mc-tool-call", true);
    assert!(fix.open);
    for path in [
        "/rt/r1/tool-calls/no-such-call/cancel",
        "/tool-calls/call%201/cancel",
    ] {
        let (status, json) = post(&fix.app, path).await;
        assert_eq!(status, StatusCode::NO_CONTENT, "{path}: {json}");
    }
}

/// Both verbs are POST-only, and the fallback is the typed envelope, not an
/// axum default.
#[tokio::test]
async fn both_runtime_verbs_refuse_a_wrong_method_with_the_envelope() {
    let fix = surface("mc-wrong-method", true);
    for path in ["/rt/r1/sessions/viewed", "/rt/r1/tool-calls/x/cancel"] {
        let request = axum::extract::Request::builder()
            .method(Method::GET)
            .uri(path)
            .header(COOKIE, format!("{TOKEN_COOKIE}={TOKEN}"))
            .body(Body::empty())
            .expect("static request");
        let response = fix.app.clone().oneshot(request).await.expect("router call");
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
            .await
            .unwrap();
        let json: serde_json::Value = serde_json::from_slice(&bytes).unwrap_or_default();
        assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED, "{path}: {json}");
        assert_eq!(json["code"], METHOD_NOT_ALLOWED, "{path}: {json}");
    }
}
