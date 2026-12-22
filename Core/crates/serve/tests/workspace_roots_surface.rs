//! The workspace-roots trio through the production router (HOST-091): the
//! read, the grant-gated widening POST, and the remove, answered at both
//! runtime faces — the bare face `routeDefault` serves and the `/rt/{id}/`
//! prefix. The answer is rendered from the saved grant (`providerEdit`),
//! refusals carry the vet machine's dotted codes, and `pending` stays absent
//! because this build persists without rebuilding (HOST-086's ruling).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::http::Method;
use axum::http::header::{CONTENT_TYPE, COOKIE};
use reasonix_agent::sink::Sink;
use reasonix_config::RootEnv;
use reasonix_config::paths::DirEnv;
use reasonix_config::project_grants::ProjectGrantStore;
use reasonix_contract::eventwire::event::Event;
use reasonix_contract::memory_recall::MemoryRecallAudit;
use reasonix_serve::gate::TOKEN_COOKIE;
use reasonix_serve::host_grants::HostGrants;
use reasonix_serve::refuse::{WORKSPACE_ROOTS_EDITING_DISABLED, WORKSPACE_ROOTS_PATH_REQUIRED};
use reasonix_serve::router::{RouterConfig, build_router};
use reasonix_session::fanout::{BroadcasterHandle, Subscription, SubscriptionMode};
use reasonix_session::hub::{
    Hub, HubOptions, HubPaths, ProviderPosture, RuntimeKit, RuntimeKitFactory, RuntimeSpec,
};
use reasonix_session::model::{OpenRuntimeRequest, RuntimeId};
use tempfile::{Builder, TempDir};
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
        .expect("create roots surface temp dir")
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
    /// The home the mounted routes resolve, the one the grant record lives in.
    grant_home: PathBuf,
    workspace: String,
    _scratch: TempDir,
}

/// One open runtime whose workspace is the fixture folder. `grants` is the
/// window the host opened for itself: the widening POST rides providerEdit,
/// so the widening faces need it granted.
fn surface_with(name: &str, grants: HostGrants) -> Surface {
    let scratch = scratch(name);
    let home = scratch.path().join("home");
    std::fs::create_dir_all(&home).expect("create home");
    let workspace = scratch.path().join("project");
    std::fs::create_dir_all(&workspace).expect("create workspace");
    let root = std::path::absolute(&workspace)
        .expect("absolute workspace")
        .to_string_lossy()
        .into_owned();
    let bind = binding(&home);
    let hub = Arc::new(Hub::with_options(
        HubPaths {
            state_root: scratch.path().to_path_buf(),
        },
        HubOptions {
            spec: RuntimeSpec {
                model: "deepseek-chat".to_owned(),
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
        root: root.clone(),
        ..OpenRuntimeRequest::default()
    })
    .expect("placeholder open");
    assert!(
        hub.turn_controller(RuntimeId("r1".to_owned())).is_some(),
        "the fixture runtime must be the face the router serves"
    );
    Surface {
        app: build_router(
            hub,
            RouterConfig {
                token: "tkn".to_owned(),
                config_binding: Some(bind.clone()),
                grants,
                ..RouterConfig::default()
            },
        ),
        grant_home: bind.dir(reasonix_config::RootId::Home),
        workspace: root,
        _scratch: scratch,
    }
}

fn surface(name: &str) -> Surface {
    surface_with(name, HostGrants::default().allow_provider_edit())
}

async fn send(app: &Router, method: Method, path: &str, body: &str) -> (u16, serde_json::Value) {
    let request = axum::extract::Request::builder()
        .method(method)
        .uri(path)
        .header(COOKIE, format!("{TOKEN_COOKIE}=tkn"))
        .header(CONTENT_TYPE, "application/json")
        .body(Body::from(body.to_owned()))
        .expect("static request");
    let response = app.clone().oneshot(request).await.expect("router call");
    let status = response.status().as_u16();
    let raw = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .expect("body reads");
    (
        status,
        serde_json::from_slice(&raw).unwrap_or(serde_json::Value::Null),
    )
}

async fn post(app: &Router, path: &str, path_field: &str) -> (u16, serde_json::Value) {
    let body = serde_json::json!({ "path": path_field }).to_string();
    send(app, Method::POST, path, &body).await
}

/// The saved extra roots, straight from the grant record the render reads.
fn saved_extras(surface: &Surface) -> Vec<String> {
    ProjectGrantStore::new(&surface.grant_home)
        .grant(&surface.workspace)
        .expect("the grant record reads")
        .allow_write
}

/// Canonicalize's `\\?\`-prefixed answer is the Win32 file namespace, not a
/// distinct location; the vet machine strips it and so does this fixture.
fn strip_win_namespace(text: &str) -> String {
    if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        return format!(r"\\{rest}");
    }
    text.strip_prefix(r"\\?\")
        .map(String::from)
        .unwrap_or_else(|| text.to_owned())
}

fn holds(extras: &[String], folder: &str) -> bool {
    extras.iter().any(|saved| {
        reasonix_config::same_path(Path::new(&strip_win_namespace(saved)), Path::new(folder))
    })
}

/// A folder beside the crate, so no fixture can overlap temp or the tool
/// caches the vet machine holds.
fn extra_folder() -> (TempDir, String) {
    let dir = Builder::new()
        .prefix("roots-surface-")
        .tempdir_in(".")
        .expect("create extra folder");
    let real = match std::fs::canonicalize(dir.path()) {
        Ok(real) => strip_win_namespace(real.to_string_lossy().as_ref()),
        Err(_) => dir.path().to_string_lossy().into_owned(),
    };
    (dir, real)
}

#[tokio::test]
async fn the_read_answers_the_primary_from_both_faces() {
    let f = surface("roots-read");
    for face in ["/workspace/roots", "/rt/r1/workspace/roots"] {
        let (status, json) = send(&f.app, Method::GET, face, "").await;
        assert_eq!(status, 200, "{face}: {json}");
        assert_eq!(json["primary"], f.workspace, "{face}");
        assert_eq!(json["extra"], serde_json::json!([]), "{face}");
        assert!(
            json.get("pending").is_none(),
            "nothing rebuilds in this build, so pending stays absent: {face}"
        );
    }
}

#[tokio::test]
async fn a_widen_persists_the_vetted_root_and_both_faces_render_it() {
    let f = surface("roots-widen");
    let (_aside, extra) = extra_folder();

    let (status, json) = post(&f.app, "/workspace/roots", &extra).await;
    assert_eq!(status, 200, "{json}");
    assert_eq!(json["primary"], f.workspace);
    let extra_view = json["extra"].as_array().expect("extra is a list");
    assert_eq!(extra_view.len(), 1, "{json}");
    assert!(
        holds(&saved_extras(&f), &extra),
        "the vetted folder is what the grant record saved: {:?}",
        saved_extras(&f)
    );

    for face in ["/workspace/roots", "/rt/r1/workspace/roots"] {
        let (status, json) = send(&f.app, Method::GET, face, "").await;
        assert_eq!(status, 200, "{face}: {json}");
        let listed = json["extra"].as_array().expect("extra is a list");
        assert_eq!(listed.len(), 1, "{face} renders the saved grant: {json}");
        let saved = listed[0].as_str().expect("a path string");
        assert!(
            reasonix_config::same_path(Path::new(&strip_win_namespace(saved)), Path::new(&extra)),
            "{face} lists the folder that was saved: {saved}"
        );
    }
}

#[tokio::test]
async fn a_second_widen_through_the_runtime_face_joins_the_list() {
    let f = surface("roots-widen-prefixed");
    let (_one, first) = extra_folder();
    let (_two, second) = extra_folder();
    let (status, _) = post(&f.app, "/workspace/roots", &first).await;
    assert_eq!(status, 200);

    let (status, json) = post(&f.app, "/rt/r1/workspace/roots", &second).await;
    assert_eq!(status, 200, "{json}");
    let saved = saved_extras(&f);
    assert_eq!(saved.len(), 2, "{saved:?}");
    assert!(holds(&saved, &first) && holds(&saved, &second), "{saved:?}");
    let listed: Vec<String> = json["extra"]
        .as_array()
        .expect("extra is a list")
        .iter()
        .map(|v| v.as_str().unwrap_or("").to_owned())
        .collect();
    assert!(holds(&listed, &second), "{listed:?}");
}

#[tokio::test]
async fn a_folder_inside_the_primary_refuses_with_the_machine_code() {
    let f = surface("roots-covered");
    let inner = Path::new(&f.workspace).join("inner");
    std::fs::create_dir_all(&inner).expect("create the covered folder");
    let (status, json) = post(&f.app, "/workspace/roots", &inner.to_string_lossy()).await;
    assert_eq!(status, 400, "{json}");
    assert_eq!(json["code"], "workspace_roots.covered_by_primary", "{json}");
    assert!(
        saved_extras(&f).is_empty(),
        "a refused folder never reaches the grant record"
    );
}

#[tokio::test]
async fn a_missing_folder_refuses_not_directory() {
    let f = surface("roots-missing");
    let missing = f._scratch.path().join("nowhere");
    let (status, json) = post(&f.app, "/workspace/roots", &missing.to_string_lossy()).await;
    assert_eq!(status, 400, "{json}");
    assert_eq!(json["code"], "workspace_roots.not_directory", "{json}");
}

#[tokio::test]
async fn the_remove_withdraws_a_saved_root_and_repeats_open() {
    let f = surface("roots-remove");
    let (_aside, extra) = extra_folder();
    let (status, _) = post(&f.app, "/workspace/roots", &extra).await;
    assert_eq!(status, 200);

    // Go RemoveWorkspaceRoot: an entry that is not there is already withdrawn,
    // so the withdraw answers 200 again.
    for round in 1..=2 {
        let (status, json) = post(&f.app, "/workspace/roots/remove", &extra).await;
        assert_eq!(status, 200, "round {round}: {json}");
        let listed = json["extra"].as_array().expect("extra is a list");
        assert!(
            listed.is_empty(),
            "round {round} renders the emptied grant: {json}"
        );
        assert!(
            saved_extras(&f).is_empty(),
            "round {round} leaves nothing in the record"
        );
    }
}

#[tokio::test]
async fn a_blank_path_refuses_path_required() {
    let f = surface("roots-blank");
    let (status, json) = post(&f.app, "/workspace/roots", "   ").await;
    assert_eq!(status, 400, "{json}");
    assert_eq!(json["code"], WORKSPACE_ROOTS_PATH_REQUIRED, "{json}");
}

#[tokio::test]
async fn a_wrong_method_answers_the_typed_405() {
    let f = surface("roots-method");
    let (status, json) = send(&f.app, Method::PUT, "/workspace/roots", "").await;
    assert_eq!(status, 405, "{json}");
    assert_eq!(json["code"], "request.method_not_allowed", "{json}");
    let (status, json) = send(&f.app, Method::GET, "/workspace/roots/remove", "").await;
    assert_eq!(status, 405, "{json}");
    assert_eq!(json["code"], "request.method_not_allowed", "{json}");
}

#[tokio::test]
async fn a_window_without_the_provider_grant_refuses_the_widening_on_both_faces() {
    let f = surface_with("roots-gate", HostGrants::default());
    for face in ["/workspace/roots", "/rt/r1/workspace/roots"] {
        let (status, json) = post(&f.app, face, "C:/somewhere").await;
        assert_eq!(status, 403, "{face}: {json}");
        assert_eq!(json["code"], WORKSPACE_ROOTS_EDITING_DISABLED, "{face}");
    }
}
