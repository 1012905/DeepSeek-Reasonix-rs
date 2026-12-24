//! The two session-runtime reads whose machine already lands, driven through the
//! production router (Go `routes.go:86 GET /checkpoints` and `routes.go:128
//! POST /delete-session`, both on the bare per-`Server` mux): the rewind
//! picker's list and the named erase.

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
use reasonix_serve::refuse::{METHOD_NOT_ALLOWED, MISSING_FIELD, SESSION_ACTIVE, SESSION_BAD_NAME};
use reasonix_serve::router::{RouterConfig, build_router};
use reasonix_session::fanout::BroadcasterHandle;
use reasonix_session::hub::{
    Hub, HubOptions, HubPaths, ProviderPosture, RuntimeKit, RuntimeKitFactory, RuntimeSpec,
};
use reasonix_session::model::{OpenRuntimeRequest, RuntimeId};
use reasonix_session::paths::session_dir_for;
use tempfile::TempDir;
use tower::ServiceExt as _;

struct NullSink;

impl Sink for NullSink {
    fn emit(&self, _event: Event) {}
    fn record_memory_recall(&self, _audit: MemoryRecallAudit) {}
}

struct ListKit;

impl RuntimeKitFactory for ListKit {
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
        .expect("create session-reads test temp dir")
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
    hub: Arc<Hub>,
    /// A listed transcript this runtime does not have open: the erase's subject.
    target: PathBuf,
    /// The transcript the controller names as its own.
    open: PathBuf,
    _scratch: TempDir,
}

/// The hub's own open path with two listed transcripts and the checkpoint store
/// directory the controller writes its turns into.
fn surface(name: &str) -> Surface {
    let scratch = scratch(name);
    let home = scratch.path().join("home");
    std::fs::create_dir_all(&home).expect("create home");
    let workspace = scratch.path().join("proj");
    std::fs::create_dir_all(&workspace).expect("create workspace");
    let state_root = scratch.path().join("state");
    std::fs::create_dir_all(&state_root).expect("create state root");
    let root = std::path::absolute(&workspace)
        .expect("absolute workspace")
        .to_string_lossy()
        .into_owned();
    let dir = session_dir_for(&state_root, &root);
    std::fs::create_dir_all(dir.join("session.ckpt")).expect("create session dir");
    let open = dir.join("20261117-120000.000000000-here.jsonl");
    let target = dir.join("20261116-090000.000000000-gone.jsonl");
    std::fs::write(&open, "{\"role\":\"user\",\"content\":\"here\"}\n").expect("seed open");
    std::fs::write(&target, "{\"role\":\"user\",\"content\":\"gone\"}\n").expect("seed target");

    let hub = Arc::new(Hub::with_options(
        HubPaths {
            state_root: state_root.clone(),
        },
        HubOptions {
            spec: RuntimeSpec {
                model: String::new(),
                provider_posture: ProviderPosture::Unconfigured,
                workspace_root: root.clone(),
                ..RuntimeSpec::default()
            },
            kit: Arc::new(ListKit),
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
    // The erase is confined to what the hub lists, so the fixture has to be one
    // it actually lists rather than one that merely has files under its root.
    std::fs::write(
        reasonix_state::workspacelist::workspaces_file(&state_root),
        serde_json::json!({ "paths": [root.clone()], "launch": root.clone() }).to_string(),
    )
    .expect("seed the remembered list");
    assert!(
        hub.listed_session_paths().contains_key(&canonical(&target)),
        "the fixture names a transcript the hub does not list"
    );
    hub.turn_controller(RuntimeId("r1".to_owned()))
        .expect("the opened runtime has its controller")
        .set_session_path(&open.to_string_lossy());
    let app = build_router(
        hub.clone(),
        RouterConfig {
            token: TOKEN.to_owned(),
            config_binding: Some(binding(&home)),
            ..RouterConfig::default()
        },
    );
    Surface {
        app,
        hub,
        target,
        open,
        _scratch: scratch,
    }
}

const TOKEN: &str = "tkn";

fn canonical(path: &Path) -> String {
    reasonix_state::sessionstore::session::canonical_session_path(&path.to_string_lossy())
}

async fn send(
    app: &Router,
    method: Method,
    path: &str,
    body: &str,
) -> (StatusCode, serde_json::Value) {
    let request = axum::extract::Request::builder()
        .method(method)
        .uri(path)
        .header(COOKIE, format!("{TOKEN_COOKIE}={TOKEN}"))
        .header(CONTENT_TYPE, "application/json")
        .body(Body::from(body.to_owned()))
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

fn controller(fix: &Surface) -> Arc<reasonix_session::turns::TurnController> {
    fix.hub
        .turn_controller(RuntimeId("r1".to_owned()))
        .expect("the opened runtime has its controller")
}

/// Go `checkpoints` (serve.go:670-684): the picker's list, projected to the five
/// keys the shell's `Checkpoint` reads, on both faces of the runtime mux.
#[tokio::test]
async fn checkpoints_answers_the_projected_list_on_both_faces() {
    let fix = surface("s1-checkpoints");
    let store = controller(&fix)
        .checkpoint_store()
        .expect("the hub pins a state root, so the runtime has a store");
    let turn = store.next_turn();
    store.begin(turn, "seed prompt", 7).expect("seed a turn");
    for path in ["/rt/r1/checkpoints", "/checkpoints"] {
        let (status, json) = send(&fix.app, Method::GET, path, "").await;
        assert_eq!(status, StatusCode::OK, "{path}: {json}");
        let rows = json.as_array().expect("the list is an array");
        assert_eq!(rows.len(), 1, "{path}: {json}");
        assert_eq!(rows[0]["turn"], serde_json::json!(turn), "{path}: {json}");
        assert_eq!(rows[0]["prompt"], "seed prompt", "{path}: {json}");
        assert_eq!(rows[0]["msgIndex"], 7, "{path}: {json}");
        assert_eq!(rows[0]["files"], 0, "{path}: {json}");
        assert!(
            rows[0].get("forkCopied").is_none(),
            "an unmarked checkpoint carries no key (Go's omitempty): {json}"
        );
    }
}

/// A store with no turns is an empty list, never a refusal (Go writes `[]`).
#[tokio::test]
async fn checkpoints_answers_an_empty_list_when_the_store_holds_nothing() {
    let fix = surface("s1-checkpoints-empty");
    let (status, json) = send(&fix.app, Method::GET, "/rt/r1/checkpoints", "").await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json, serde_json::json!([]));
}

/// Go `deleteSession` (serve.go:810): the name is joined to the directory this
/// runtime saves in, and 204 answers only after the erase.
#[tokio::test]
async fn delete_session_erases_the_named_transcript_on_both_faces() {
    for path in ["/rt/r1/delete-session", "/delete-session"] {
        let fix = surface(&format!("s1-delete-{}", path.replace('/', "_")));
        let name = fix
            .target
            .file_stem()
            .unwrap()
            .to_string_lossy()
            .into_owned();
        let (status, json) = send(
            &fix.app,
            Method::POST,
            path,
            &format!(r#"{{"name":"{name}"}}"#),
        )
        .await;
        assert_eq!(status, StatusCode::NO_CONTENT, "{path}: {json}");
        assert!(!fix.target.exists(), "{path} left the transcript on disk");
        assert!(fix.open.exists(), "{path} erased the open transcript too");
    }
}

/// Go `deleteSession`'s name arms: an empty name is the missing field, and a
/// name spelling a path is refused before anything is resolved.
#[tokio::test]
async fn delete_session_refuses_a_blank_name_and_a_name_that_spells_a_path() {
    let fix = surface("s1-delete-names");
    let (status, json) = send(
        &fix.app,
        Method::POST,
        "/rt/r1/delete-session",
        r#"{"name":"  "}"#,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{json}");
    assert_eq!(json["code"], MISSING_FIELD, "{json}");
    for name in [
        "../20261116-090000.000000000-gone",
        "a/b",
        // Spelled for the JSON literal, not the Rust one: the shell's payload is
        // a JSON string, so a Windows separator needs its doubled escape.
        "a\\\\b",
        ".",
        "..",
    ] {
        let (status, json) = send(
            &fix.app,
            Method::POST,
            "/rt/r1/delete-session",
            &format!(r#"{{"name":"{name}"}}"#),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{name}: {json}");
        assert_eq!(json["code"], SESSION_BAD_NAME, "{name}: {json}");
        assert!(fix.target.exists(), "{name} reached the disk");
    }
}

/// The guard is the seam's identity, not a string match: a resume can name this
/// runtime's transcript under a spelling that points at the same file, and a
/// missed match would close the pane and erase the file it is writing.
#[tokio::test]
async fn delete_session_refuses_the_open_transcript_under_another_spelling() {
    let fix = surface("s1-delete-alias");
    let alias = another_spelling(&fix.open);
    controller(&fix).set_session_path(&alias);
    let name = fix.open.file_stem().unwrap().to_string_lossy().into_owned();
    let (status, json) = send(
        &fix.app,
        Method::POST,
        "/rt/r1/delete-session",
        &format!(r#"{{"name":"{name}"}}"#),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{alias}: {json}");
    assert_eq!(json["code"], SESSION_ACTIVE, "{alias}: {json}");
    assert!(fix.open.exists(), "{alias} erased the open transcript");
}

/// The same transcript under a spelling a lexical compare misses: the verbatim
/// long-path prefix on Windows, a symlink on unix.
fn another_spelling(path: &Path) -> String {
    #[cfg(windows)]
    {
        format!(r"\\?\{}", path.display())
    }
    #[cfg(not(windows))]
    {
        let link = path.with_extension("link.jsonl");
        std::os::unix::fs::symlink(path, &link).expect("seed the alias symlink");
        link.to_string_lossy().into_owned()
    }
}

/// Go answers the transcript the runtime holds open with `busy.session_active`
/// rather than closing its own pane, so the erase of another conversation stays
/// the only one this verb performs.
#[tokio::test]
async fn delete_session_refuses_the_transcript_this_runtime_has_open() {
    let fix = surface("s1-delete-active");
    let name = fix.open.file_stem().unwrap().to_string_lossy().into_owned();
    let (status, json) = send(
        &fix.app,
        Method::POST,
        "/rt/r1/delete-session",
        &format!(r#"{{"name":"{name}"}}"#),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{json}");
    assert_eq!(json["code"], SESSION_ACTIVE, "{json}");
    assert!(fix.open.exists());
}

/// A name the hub does not list is refused by the seam's own confinement, and a
/// body that will not parse is the shared bad-body identity.
#[tokio::test]
async fn delete_session_refuses_an_unlisted_name_and_a_malformed_body() {
    let fix = surface("s1-delete-unlisted");
    let (status, json) = send(
        &fix.app,
        Method::POST,
        "/rt/r1/delete-session",
        r#"{"name":"20261115-080000.000000000-absent"}"#,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{json}");
    assert_eq!(json["code"], "session.outside_workspace", "{json}");
    let (status, _) = send(&fix.app, Method::POST, "/rt/r1/delete-session", "{").await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

/// `/checkpoints` is GET-only and `/delete-session` POST-only; the fallback on
/// each is the typed 405 envelope, not an axum default.
#[tokio::test]
async fn both_reads_refuse_a_wrong_method_with_the_envelope() {
    let fix = surface("s1-wrong-method");
    for (method, path) in [
        (Method::POST, "/rt/r1/checkpoints"),
        (Method::GET, "/rt/r1/delete-session"),
    ] {
        let (status, json) = send(&fix.app, method.clone(), path, "").await;
        assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED, "{path}: {json}");
        assert_eq!(json["code"], METHOD_NOT_ALLOWED, "{path}: {json}");
    }
}

/// `/delete-session` is a tree write, so the hub's re-read rides it exactly as
/// Go's `hub_sync.go:86` predicate says.
#[test]
fn delete_session_is_a_tree_write_and_checkpoints_is_not() {
    assert!(reasonix_serve::router::tree_write("/delete-session"));
    assert!(!reasonix_serve::router::tree_write("/checkpoints"));
}
