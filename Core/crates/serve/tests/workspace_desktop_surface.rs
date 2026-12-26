//! The pane's two machine-facing opens through the production router: `POST
//! /workspace/editor` and `POST /workspace/open-document` (Go serve/editor.go,
//! serve/open_document.go over routes.go:122-123). Every arm here is one the
//! kernel reaches by reading live state — the user config, the workspace folder,
//! the project grant record — so no answer is a retyped constant.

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
use reasonix_contract::eventwire::event::Event;
use reasonix_contract::memory_recall::MemoryRecallAudit;
use reasonix_serve::gate::TOKEN_COOKIE;
use reasonix_serve::host_grants::HostGrants;
use reasonix_serve::refuse::{
    BAD_BODY, DOCUMENT_NO_WINDOW, DOCUMENT_NOT_ALLOWED_TYPE, DOCUMENT_NOT_FILE, DOCUMENT_NOT_FOUND,
    DOCUMENT_OUTSIDE_ROOTS, EDITOR_LAUNCH_FAILED, EDITOR_NO_WINDOW, EDITOR_NOT_INSTALLED,
    METHOD_NOT_ALLOWED,
};
use reasonix_serve::router::{RouterConfig, build_router};
use reasonix_serve::workspace_list::WorkspaceListContext;
use reasonix_session::fanout::{BroadcasterHandle, Subscription, SubscriptionMode};
use reasonix_session::hub::{
    Hub, HubOptions, HubPaths, ProviderPosture, RuntimeKit, RuntimeKitFactory, RuntimeSpec,
};
use reasonix_session::model::{OpenRuntimeRequest, RuntimeId};
use serde_json::Value;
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
        .expect("create desktop temp dir")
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
    workspace: String,
    config: PathBuf,
    _scratch: TempDir,
}

/// The window's own desktop surface is the only thing switched here: an editor
/// and a document open act on the machine behind the window, so a host that
/// opened nothing must refuse before either handler reads a disk.
fn surface(name: &str, grants: HostGrants) -> Surface {
    let scratch = scratch(name);
    let home = scratch.path().join("home");
    std::fs::create_dir_all(&home).expect("create home");
    let workspace = scratch.path().join("project");
    std::fs::create_dir_all(&workspace).expect("create workspace");
    let config = scratch.path().join("config.toml");
    std::fs::write(&config, "[desktop]\neditor = \"\"\n").expect("seed config");
    let root = std::path::absolute(&workspace)
        .expect("absolute workspace")
        .to_string_lossy()
        .into_owned();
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
    let app = build_router(
        hub,
        RouterConfig {
            token: "tkn".to_owned(),
            config_path: Some(config.clone()),
            config_binding: Some(binding(&home)),
            grants,
            workspaces: Some(WorkspaceListContext {
                state_root: scratch.path().join("state"),
                auto_workspace: scratch.path().join("auto"),
                managed_root: scratch.path().join("worktrees"),
                limit: 0,
            }),
            ..RouterConfig::default()
        },
    );
    Surface {
        app,
        workspace: root,
        config,
        _scratch: scratch,
    }
}

fn window() -> HostGrants {
    HostGrants::default().allow_local_desktop()
}

struct Answer {
    status: u16,
    json: Value,
}

async fn post(app: &Router, path: &str, body: &str) -> Answer {
    let request = axum::extract::Request::builder()
        .method(Method::POST)
        .uri(path)
        .header(COOKIE, format!("{TOKEN_COOKIE}=tkn"))
        .header(CONTENT_TYPE, "application/json")
        .body(Body::from(body.to_owned()))
        .expect("static request");
    call(app, request).await
}

async fn get(app: &Router, path: &str) -> Answer {
    let request = axum::extract::Request::builder()
        .method(Method::GET)
        .uri(path)
        .header(COOKIE, format!("{TOKEN_COOKIE}=tkn"))
        .body(Body::empty())
        .expect("static request");
    call(app, request).await
}

async fn call(app: &Router, request: axum::extract::Request) -> Answer {
    let response = app.clone().oneshot(request).await.expect("router call");
    let status = response.status().as_u16();
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .expect("body reads");
    Answer {
        status,
        json: serde_json::from_slice(&bytes).unwrap_or_default(),
    }
}

/// A folder beside the crate, so no fixture overlaps temp or the tool caches the
/// vet machine holds (the HOST-091 fixture's rule).
fn extra_folder() -> (TempDir, String) {
    let dir = Builder::new()
        .prefix("desktop-extra-")
        .tempdir_in(".")
        .expect("create extra folder");
    let real = std::path::absolute(dir.path())
        .expect("absolute extra")
        .to_string_lossy()
        .into_owned();
    (dir, real)
}

/// Go `editor.go:28` and `open_document.go:38` both gate on `localDesktop`, and
/// this build carries that gate in `GRANT_ROUTES` rather than in the handler.
#[tokio::test]
async fn a_host_that_opened_no_desktop_refuses_both_before_reading_anything() {
    let f = surface("desktop-ungated", HostGrants::default());

    let answer = post(&f.app, "/workspace/editor", "").await;
    assert_eq!(answer.status, 403, "{}", answer.json);
    assert_eq!(answer.json["code"], EDITOR_NO_WINDOW);

    let answer = post(&f.app, "/workspace/open-document", r#"{"path":"a.md"}"#).await;
    assert_eq!(answer.status, 403, "{}", answer.json);
    assert_eq!(answer.json["code"], DOCUMENT_NO_WINDOW);
}

/// The other half of that arm: with the surface open the guard stands aside and
/// the handler's own answer arrives, so a row cannot gate past its grant.
#[tokio::test]
async fn the_open_surface_reaches_the_handlers_it_gates() {
    let f = surface("desktop-gated", window());
    // Nothing is installed under this name, so the editor arm stops at the search
    // and never starts a program; either answer still proves the guard let it in.
    let absent = std::path::absolute(Path::new(&f.workspace).join("absent-editor.exe"))
        .expect("absolute editor name")
        .to_string_lossy()
        .into_owned();
    std::fs::write(&f.config, format!("[desktop]\neditor = {absent:?}\n")).expect("write config");

    let answer = post(&f.app, "/workspace/editor", "").await;
    assert_eq!(
        answer.status, 404,
        "the guard kept the window out: {}",
        answer.json
    );
    assert_eq!(answer.json["code"], EDITOR_NOT_INSTALLED);

    let answer = post(&f.app, "/workspace/open-document", r#"{"path":""}"#).await;
    assert_eq!(answer.status, 400, "{}", answer.json);
    assert_eq!(answer.json["code"], BAD_BODY);
}

/// Go reads `DesktopEditor()` inside the handler, so the config is request state
/// rather than boot state: the same request changes answer when the file does.
#[tokio::test]
async fn the_editor_open_reads_the_config_and_the_folder_of_the_moment() {
    let f = surface("editor-live", window());
    let missing = std::path::absolute(Path::new(&f.workspace).join("no-such-editor.exe"))
        .expect("absolute editor name")
        .to_string_lossy()
        .into_owned();
    std::fs::write(&f.config, format!("[desktop]\neditor = {missing:?}\n")).expect("write config");

    let answer = post(&f.app, "/workspace/editor", "").await;
    assert_eq!(answer.status, 404, "{}", answer.json);
    assert_eq!(answer.json["code"], EDITOR_NOT_INSTALLED);
    assert!(
        answer.json["error"]
            .as_str()
            .is_some_and(|text| text.contains("no-such-editor.exe")),
        "the refusal carries the name that is not an executable: {}",
        answer.json["error"]
    );

    // A program that is here, onto a workspace that is gone: the search succeeds
    // and the launch refuses for the folder, which is a different identity.
    std::fs::write(&f.config, format!("[desktop]\neditor = {:?}\n", f.config))
        .expect("point config");
    std::fs::remove_dir_all(&f.workspace).expect("remove workspace");
    let answer = post(&f.app, "/workspace/editor", "").await;
    assert_eq!(answer.status, 500, "{}", answer.json);
    assert_eq!(answer.json["code"], EDITOR_LAUNCH_FAILED);
    assert_eq!(
        answer.json["params"]["error"], answer.json["error"],
        "the shell's sentence interpolates params.error"
    );
    assert_ne!(
        answer.json["code"], EDITOR_NOT_INSTALLED,
        "a found editor is not a missing one"
    );
}

/// Go's four document statuses, each from a filesystem it reads at the moment of
/// the request, and none of them reaching an opener.
#[tokio::test]
async fn each_document_cause_answers_its_own_code() {
    let f = surface("document-causes", window());
    std::fs::create_dir_all(Path::new(&f.workspace).join("docs")).expect("create docs");
    std::fs::write(Path::new(&f.workspace).join("tool.exe"), b"MZ").expect("write tool");
    let evil = Path::new(&f.workspace).join("..").join("project-evil");
    std::fs::create_dir_all(&evil).expect("create sibling");
    std::fs::write(evil.join("note.md"), "# outside").expect("write sibling note");

    let answer = post(&f.app, "/workspace/open-document", "{}").await;
    assert_eq!(answer.status, 400, "no path at all: {}", answer.json);
    assert_eq!(answer.json["code"], BAD_BODY);

    let answer = post(&f.app, "/workspace/open-document", "not json").await;
    assert_eq!(answer.status, 400, "an unreadable body: {}", answer.json);
    assert_eq!(answer.json["code"], BAD_BODY);

    let answer = post(&f.app, "/workspace/open-document", r#"{"path":"gone.md"}"#).await;
    assert_eq!(answer.status, 404, "{}", answer.json);
    assert_eq!(answer.json["code"], DOCUMENT_NOT_FOUND);

    let answer = post(&f.app, "/workspace/open-document", r#"{"path":"docs"}"#).await;
    assert_eq!(answer.status, 400, "{}", answer.json);
    assert_eq!(answer.json["code"], DOCUMENT_NOT_FILE);

    let answer = post(&f.app, "/workspace/open-document", r#"{"path":"tool.exe"}"#).await;
    assert_eq!(answer.status, 400, "{}", answer.json);
    assert_eq!(answer.json["code"], DOCUMENT_NOT_ALLOWED_TYPE);
    assert_eq!(answer.json["params"]["ext"], ".exe");

    // The sibling is refused by the roots gate, not by the type table it never
    // reached: the posted name is absolute, so no workspace join hides it.
    let answer = post(
        &f.app,
        "/workspace/open-document",
        &format!(
            "{{\"path\":{:?}}}",
            std::path::absolute(evil.join("note.md"))
                .expect("absolute sibling")
                .to_string_lossy()
        ),
    )
    .await;
    assert_eq!(answer.status, 403, "{}", answer.json);
    assert_eq!(answer.json["code"], DOCUMENT_OUTSIDE_ROOTS);
}

/// Go's roots list is the controller's live grant record, so the same posted file
/// changes cause once the folder is granted — the proof the confinement reads
/// state instead of a constant.
#[tokio::test]
async fn a_granted_folder_moves_the_document_past_the_roots_gate() {
    let f = surface("document-grant", window().allow_provider_edit());
    let (_aside, extra) = extra_folder();
    std::fs::write(Path::new(&extra).join("setup.exe"), b"MZ").expect("write extra tool");
    let paper = Path::new(&extra)
        .join("setup.exe")
        .to_string_lossy()
        .into_owned();

    let answer = post(
        &f.app,
        "/workspace/open-document",
        &format!(r#"{{"path":"{}"}}"#, paper.replace('\\', "\\\\")),
    )
    .await;
    assert_eq!(answer.status, 403, "before the grant: {}", answer.json);
    assert_eq!(answer.json["code"], DOCUMENT_OUTSIDE_ROOTS);

    let widen = post_form(&f.app, "/workspace/roots", &extra).await;
    assert_eq!(widen.status, 200, "the widen lands: {}", widen.json);

    let answer = post(
        &f.app,
        "/workspace/open-document",
        &format!(r#"{{"path":"{}"}}"#, paper.replace('\\', "\\\\")),
    )
    .await;
    assert_eq!(answer.status, 400, "after the grant: {}", answer.json);
    assert_eq!(
        answer.json["code"], DOCUMENT_NOT_ALLOWED_TYPE,
        "the granted folder is inside the roots, so the type table judges"
    );
}

/// A verb the mount does not carry answers the frozen 405 envelope, not a handler
/// that only sees POST.
#[tokio::test]
async fn both_opens_refuse_the_wrong_verb_with_the_envelope() {
    let f = surface("desktop-verb", window());
    for path in ["/workspace/editor", "/workspace/open-document"] {
        let answer = get(&f.app, path).await;
        assert_eq!(answer.status, 405, "{path}: {}", answer.json);
        assert_eq!(answer.json["code"], METHOD_NOT_ALLOWED, "{path}");
    }
}

async fn post_form(app: &Router, path: &str, value: &str) -> Answer {
    post(
        app,
        path,
        &format!(r#"{{"path":"{}"}}"#, value.replace('\\', "\\\\")),
    )
    .await
}
