//! The terminals family's serve surface (`/terminals*`, Go `terminals.go`):
//! the routes a paired device never reaches, the read-only reads, and — as the
//! write verbs and the stream land — the refusal identities Go's tests pin.
//!
//! The machine's pseudo-terminals are stood in by a fake launcher implementing
//! the platform seam's public traits. There is no CI coverage of a live ConPTY:
//! what is proven here is what the HTTP face does with the seam, never that a
//! console opens. The seam's own suite carries the console behaviour.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::extract::Request;
use axum::http::header::{CONTENT_TYPE, COOKIE};
use axum::http::{Method, StatusCode};
use reasonix_config::RootEnv;
use reasonix_config::paths::DirEnv;
use reasonix_serve::gate::TOKEN_COOKIE;
use reasonix_serve::reach::mark_device_reach;
use reasonix_serve::refuse::{DEVICE_HOST_ONLY, METHOD_NOT_ALLOWED};
use reasonix_serve::router::{RouterConfig, build_router_with_token_mode};
use reasonix_session::fanout::BroadcasterHandle;
use reasonix_session::hub::{
    Hub, HubOptions, HubPaths, ProviderPosture, RuntimeKit, RuntimeKitFactory, RuntimeSpec,
};
use reasonix_session::model::OpenRuntimeRequest;
use tempfile::TempDir;
use tower::ServiceExt as _;

use reasonix_agent::sink::Sink;
use reasonix_contract::eventwire::event::Event;
use reasonix_contract::memory_recall::MemoryRecallAudit;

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

fn scratch(name: &str) -> TempDir {
    let base = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../target/test-tmp");
    std::fs::create_dir_all(&base).expect("create test-tmp base");
    tempfile::Builder::new()
        .prefix(name)
        .tempdir_in(&base)
        .expect("create terminals test temp dir")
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

struct Surface {
    app: Router,
    /// The workspace folder the runtime opened with — the directory a terminal
    /// starts in.
    workspace: PathBuf,
    _scratch: TempDir,
}

/// The surface under `reasonix serve --auth token` (`serve_host.rs:64`), which
/// is the boot where a device-marked request and a host request differ.
fn surface(name: &str) -> Surface {
    let tmp = scratch(name);
    let home = tmp.path().join("home");
    std::fs::create_dir_all(&home).expect("create home");
    let workspace = tmp.path().join("proj");
    std::fs::create_dir_all(&workspace).expect("create workspace");
    let root = workspace.to_string_lossy().into_owned();
    let binding = binding(&home);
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
    hub.open_runtime(OpenRuntimeRequest {
        root: root.clone(),
        ..OpenRuntimeRequest::default()
    })
    .expect("runtime opens");
    Surface {
        app: build_router_with_token_mode(
            hub,
            RouterConfig {
                token: "tkn".to_owned(),
                config_binding: Some(binding),
                config_path: Some(home.join("reasonix.toml")),
                ..RouterConfig::default()
            },
            true,
        ),
        workspace,
        _scratch: tmp,
    }
}

async fn send(
    app: &Router,
    method: Method,
    path: &str,
    raw: &str,
    device: bool,
) -> (StatusCode, Vec<u8>, serde_json::Value) {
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
    let json = serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null);
    (status, bytes.into(), json)
}

/// Every registration Go's `host_routes.go:29-37` carries is host-only: a
/// device-marked request answers `device.host_only` before any pane dispatch,
/// whatever the path's mount state.
#[tokio::test]
async fn a_paired_device_never_reaches_a_terminal_route() {
    let surface = surface("terminals-device");
    let routes = [
        (Method::GET, "/rt/r1/terminals/shells"),
        (Method::GET, "/rt/r1/terminals"),
        (Method::POST, "/rt/r1/terminals"),
        (Method::DELETE, "/rt/r1/terminals/t1"),
        (Method::POST, "/rt/r1/terminals/t1/restart"),
        (Method::POST, "/rt/r1/terminals/t1/resize"),
        (Method::POST, "/rt/r1/terminals/t1/input"),
        (Method::GET, "/rt/r1/terminals/t1/stream"),
    ];
    for (method, path) in routes {
        let (status, _, json) = send(&surface.app, method.clone(), path, "", true).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{method} {path}: {json}");
        assert_eq!(json["code"], DEVICE_HOST_ONLY, "{method} {path}: {json}");
    }
}

/// The window's own shape: the pane mux is served unprefixed for the first
/// local runtime (Go `routeDefault`), so the shell's `port/sse_terminal.ts`
/// reaches the same handlers without the runtime prefix.
#[tokio::test]
async fn the_window_reads_the_terminal_list_on_the_bare_path() {
    let surface = surface("terminals-bare");
    let (status, _, json) = send(&surface.app, Method::GET, "/terminals", "", false).await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json.as_array().expect("a terminal list").len(), 0, "{json}");
}

/// The pane-prefixed shape a forwarded device's host credential would drive.
#[tokio::test]
async fn the_host_reads_an_empty_terminal_list_through_the_pane() {
    let surface = surface("terminals-list");
    assert!(surface.workspace.is_dir(), "the runtime's workspace opened");
    let (status, _, json) = send(&surface.app, Method::GET, "/rt/r1/terminals", "", false).await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json.as_array().expect("a terminal list").len(), 0, "{json}");
}

/// The shell list the settings pane draws its picker from — only shells the
/// machine really has, in the camelCase wire the shell reads.
#[tokio::test]
async fn the_host_reads_the_machine_shell_list_through_the_pane() {
    let surface = surface("terminals-shells");
    let (status, _, json) = send(
        &surface.app,
        Method::GET,
        "/rt/r1/terminals/shells",
        "",
        false,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{json}");
    for row in json.as_array().expect("shell rows") {
        let row = row.as_object().expect("a shell row object");
        assert!(
            row.contains_key("name") && row.contains_key("kind") && row.contains_key("path"),
            "{row:?}"
        );
    }
}

/// A wrong method through the full pane dispatch answers the typed envelope,
/// not an axum default.
#[tokio::test]
async fn a_wrong_method_on_a_terminal_route_answers_the_envelope() {
    let surface = surface("terminals-405");
    let (status, _, json) = send(
        &surface.app,
        Method::POST,
        "/rt/r1/terminals/shells",
        "",
        false,
    )
    .await;
    assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED, "{json}");
    assert_eq!(json["code"], METHOD_NOT_ALLOWED, "{json}");
}
