//! The host's own two routes against the production router (Go
//! `hub.go:557-558` → `hub_picker.go`): `GET /host/capabilities` reports what
//! this machine can do, `POST /host/pick-folder` asks the OS for one folder.
//!
//! Both ride the window's authority, so the tower that refuses a paired device
//! and the tower that demands the token are tested here as much as the bodies.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::extract::Request;
use axum::http::Method;
use axum::http::header::{CONTENT_TYPE, COOKIE};
use reasonix_agent::sink::Sink;
use reasonix_config::RootEnv;
use reasonix_config::paths::DirEnv;
use reasonix_contract::eventwire::event::Event;
use reasonix_contract::memory_recall::MemoryRecallAudit;
use reasonix_serve::broadcaster::Broadcaster;
use reasonix_serve::gate::TOKEN_COOKIE;
use reasonix_serve::host_grants::HostGrants;
use reasonix_serve::reach::mark_device_reach;
use reasonix_serve::refuse::{DEVICE_HOST_ONLY, METHOD_NOT_ALLOWED};
use reasonix_serve::router::{RouterConfig, build_router, build_router_with_token_mode};
use reasonix_session::fanout::BroadcasterHandle;
use reasonix_session::hub::{
    Hub, HubOptions, HubPaths, ProviderPosture, RuntimeKit, RuntimeKitFactory, RuntimeSpec,
};
use reasonix_session::model::OpenRuntimeRequest;
use tempfile::TempDir;
use tower::ServiceExt as _;

const TOKEN: &str = "host-picker-token";

struct NullSink;

impl Sink for NullSink {
    fn emit(&self, _event: Event) {}
    fn record_memory_recall(&self, _audit: MemoryRecallAudit) {}
}

struct TestKit;

impl RuntimeKitFactory for TestKit {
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
        .expect("create host-picker test temp dir")
}

/// A profile whose roots are the temp dir, so nothing here reads or writes the
/// developer's real machine config.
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

/// A hub with one runtime open: the hub mux refuses 503 before routing while
/// the machine has nothing mounted, so a 404 control needs a real one.
fn hub_with_runtime(scratch: &Path) -> Arc<Hub> {
    let workspace = scratch.join("proj");
    std::fs::create_dir_all(&workspace).expect("create workspace");
    let root = workspace.to_string_lossy().into_owned();
    let hub = Arc::new(Hub::with_options(
        HubPaths {
            state_root: scratch.join("state"),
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
    .expect("runtime opens");
    hub
}

struct Surface {
    app: Router,
    _scratch: TempDir,
}

fn surface(name: &str) -> Surface {
    let scratch = scratch(name);
    let home = scratch.path().join("home");
    std::fs::create_dir_all(&home).expect("create home");
    let binding = binding(&home);
    Surface {
        app: build_router(
            hub_with_runtime(scratch.path()),
            RouterConfig {
                token: TOKEN.to_owned(),
                config_binding: Some(binding),
                grants: HostGrants::default(),
                ..RouterConfig::default()
            },
        ),
        _scratch: scratch,
    }
}

async fn call(app: &Router, method: Method, path: &str, body: &str) -> (u16, serde_json::Value) {
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method(method)
                .uri(path)
                .header(COOKIE, format!("{TOKEN_COOKIE}={TOKEN}"))
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(body.to_owned()))
                .expect("request"),
        )
        .await
        .expect("router call");
    let status = response.status().as_u16();
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .expect("body");
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null),
    )
}

/// The same call marked as having arrived through a pairing (Go `withDeviceReach`).
async fn device_call(app: &Router, method: Method, path: &str) -> (u16, serde_json::Value) {
    let mut request = Request::builder()
        .method(method)
        .uri(path)
        .header(COOKIE, format!("{TOKEN_COOKIE}={TOKEN}"))
        .header(CONTENT_TYPE, "application/json")
        .body(Body::empty())
        .expect("request");
    mark_device_reach(&mut request, "d1", 2);
    let response = app.clone().oneshot(request).await.expect("router call");
    let status = response.status().as_u16();
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .expect("body");
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null),
    )
}

// ---------------------------------------------------------------------------
// GET /host/capabilities
// ---------------------------------------------------------------------------

/// The same call with the body kept as bytes: `serde_json::Value` sorts an
/// object's names, so only the raw text can pin what the encoder wrote.
async fn raw_call(app: &Router, method: Method, path: &str) -> (u16, String) {
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method(method)
                .uri(path)
                .header(COOKIE, format!("{TOKEN_COOKIE}={TOKEN}"))
                .body(Body::empty())
                .expect("request"),
        )
        .await
        .expect("router call");
    let status = response.status().as_u16();
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .expect("body");
    (status, String::from_utf8_lossy(&bytes).into_owned())
}

/// Go `hostCapabilities` (hub_picker.go:44-49) answers two names, and
/// `port/hub.ts:625-634` reads `pickFolder` as a bool and nothing else.
#[tokio::test]
async fn the_capabilities_route_answers_the_two_names_the_shell_reads() {
    let case = surface("caps-shape");
    let (status, body) = raw_call(&case.app, Method::GET, "/host/capabilities").await;
    assert_eq!(status, 200, "the capability read answers: {body}");
    assert_eq!(
        body,
        format!(
            "{{\"pickFolder\":{},\"addWorkspace\":true}}\n",
            reasonix_platform::folder_picker::available()
        ),
        "Go's struct is two bools in this order, and no folder name appears"
    );
    assert!(
        !body.contains("\"path\""),
        "the capability read is not a picked folder: {body}"
    );
}

/// The `pickFolder` name is the platform's answer, not a copy of it: a kernel
/// that shipped a literal here would drift the moment an OS gained a dialog.
#[tokio::test]
async fn the_reported_capability_is_what_the_platform_says() {
    let case = surface("caps-source");
    let (status, body) = call(&case.app, Method::GET, "/host/capabilities", "").await;
    assert_eq!(status, 200, "body: {body}");
    assert_eq!(
        body["pickFolder"].as_bool(),
        Some(reasonix_platform::folder_picker::available()),
        "the route reads the same entry the picker route calls"
    );
}

/// Go's comment at hub_picker.go:15-17 is the invariant: answering the
/// capability never opens a dialog. A handler that asked the OS would block on
/// a modal window, so the route is required to answer inside a bounded window
/// even on a machine that reports a picker.
#[tokio::test]
async fn the_capabilities_route_answers_without_opening_a_dialog() {
    let case = surface("caps-no-dialog");
    let answered = tokio::time::timeout(
        Duration::from_secs(5),
        call(&case.app, Method::GET, "/host/capabilities", ""),
    )
    .await;
    let (status, body) = answered.expect(
        "the capability read waited on something: it must report availability, \
         never run the picker (hub_picker.go:15-17)",
    );
    assert_eq!(status, 200, "body: {body}");
    assert!(
        body.get("path").is_none(),
        "a capability answer carries no chosen folder: {body}"
    );
}

// ---------------------------------------------------------------------------
// POST /host/pick-folder
// ---------------------------------------------------------------------------

/// Go registers `POST /host/pick-folder` only (hub.go:558); a GET is the typed
/// 405 the loopback contract freezes, never a bare 404.
#[tokio::test]
async fn the_folder_picker_route_takes_only_post() {
    let case = surface("pick-method");
    let (status, body) = call(&case.app, Method::GET, "/host/pick-folder", "").await;
    assert_eq!(status, 405, "Go registers the verb alone: {body}");
    assert_eq!(body["code"], METHOD_NOT_ALLOWED);
}

/// A machine this OS cannot ask refuses with Go's identity (hub_picker.go:27-29):
/// 501 `picker.unsupported`, the arm `port/hub.ts:648` reads as "no picker".
#[tokio::test]
#[cfg(not(windows))]
async fn a_machine_without_a_picker_refuses_by_code() {
    let case = surface("pick-unsupported");
    let (status, body) = call(&case.app, Method::POST, "/host/pick-folder", "{}").await;
    assert_eq!(status, 501, "body: {body}");
    assert_eq!(body["code"], "picker.unsupported");
    assert_eq!(body["error"], "native folder picker is unavailable");
    assert!(
        body.get("params").is_none(),
        "Go passes nil params, so the envelope has no params name"
    );
}

/// The control for the arm above: the capability route reports the same thing
/// the picker route refuses for, so the two cannot disagree across a build.
#[tokio::test]
#[cfg(not(windows))]
async fn the_headless_machine_reports_no_picker_and_refuses_one() {
    let case = surface("pick-headless");
    let (status, body) = call(&case.app, Method::GET, "/host/capabilities", "").await;
    assert_eq!(status, 200, "body: {body}");
    assert_eq!(body["pickFolder"], false);
    let (status, _) = call(&case.app, Method::POST, "/host/pick-folder", "").await;
    assert_eq!(
        status, 501,
        "an empty body still reaches the picker (nil-body arm)"
    );
}

// ---------------------------------------------------------------------------
// The mount inherits the towers every host route inherits.
// ---------------------------------------------------------------------------

/// The two paths are window routes (Go `hostOnly` over `hostMux`), so a paired
/// device is turned away before either handler runs.
#[tokio::test]
async fn a_paired_device_reaches_neither_host_route() {
    let case = surface("device-split");
    for (method, path) in [
        (Method::GET, "/host/capabilities"),
        (Method::POST, "/host/pick-folder"),
    ] {
        let (status, body) = device_call(&case.app, method.clone(), path).await;
        assert_eq!(status, 404, "{method} {path} reached the window: {body}");
        assert_eq!(body["code"], DEVICE_HOST_ONLY);
    }
}

/// The router-wide credential covers the new mount: neither path is a hole in
/// the auth boundary, and neither opens a dialog on the way to the refusal.
#[tokio::test]
async fn both_host_routes_sit_behind_the_router_wide_token() {
    let scratch = scratch("host-auth");
    let home = scratch.path().join("home");
    std::fs::create_dir_all(&home).expect("create home");
    let app = build_router_with_token_mode(
        hub_with_runtime(scratch.path()),
        RouterConfig {
            token: TOKEN.to_owned(),
            config_binding: Some(binding(&home)),
            ..RouterConfig::default()
        },
        true,
    );
    for (method, path) in [
        (Method::GET, "/host/capabilities"),
        (Method::POST, "/host/pick-folder"),
    ] {
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(method.clone())
                    .uri(path)
                    .body(Body::empty())
                    .expect("request"),
            )
            .await
            .expect("router call");
        assert_eq!(
            response.status().as_u16(),
            401,
            "the mount added no route around the auth gate: {method} {path}"
        );
    }
}

// ---------------------------------------------------------------------------
// The declared tables the ports and census gates read.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn the_census_declares_both_host_paths() {
    assert!(
        reasonix_serve::census_mounts("GET", "/host/capabilities"),
        "the census carries no GET /host/capabilities row while the route is mounted"
    );
    assert!(
        reasonix_serve::census_mounts("POST", "/host/pick-folder"),
        "the census carries no POST /host/pick-folder row while the route is mounted"
    );
}

/// The control that this harness reaches an already-mounted window pane at all,
/// so a 404 above is a missing mount rather than a broken tower.
#[tokio::test]
async fn the_hub_mux_answers_a_mounted_window_pane_in_this_harness() {
    let case = surface("control-tray");
    let (status, body) = call(&case.app, Method::GET, "/tray/prefs", "").await;
    assert_eq!(
        status, 200,
        "the harness drives a mounted window route: {body}"
    );
    let (status, _) = call(&case.app, Method::GET, "/no-such-host-route", "").await;
    assert_eq!(status, 404, "an unmounted path stays a 404");
}
