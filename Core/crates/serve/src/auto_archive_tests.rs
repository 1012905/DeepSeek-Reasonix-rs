//! The idle-archiving pane through the production router (HOST-076). The read
//! answers the user file with its default resolved, the write persists to that
//! file and starts one sweep off the request, and the sweep is the machine's
//! first production caller.
//!
//! Every case is pinned by what lands on disk — the config bytes and which
//! sidecars came back archived — because a pane that answers the request it was
//! handed while writing nothing is exactly the failure this family has to miss.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, SystemTime};

use axum::Router;
use axum::body::Body;
use axum::extract::Request;
use axum::http::Method;
use axum::http::StatusCode;
use axum::http::header::CONTENT_TYPE;
use reasonix_config::RootEnv;
use reasonix_session::controller::Controller;
use reasonix_session::hub::{Hub, HubPaths};
use reasonix_session::model::RuntimeId;
use reasonix_session::paths::session_dir_for;
use reasonix_state::sessionstore::branch::{ensure_branch_meta, load_branch_meta};
use reasonix_state::workspacelist;
use serde_json::Value;
use tempfile::TempDir;
use tower::ServiceExt as _;

use crate::auth::AuthGate;
use crate::refuse::{
    AUTO_ARCHIVE_OUT_OF_RANGE, AUTO_ARCHIVE_SAVE_FAILED, BAD_BODY, CONFIG_UNAVAILABLE,
    METHOD_NOT_ALLOWED,
};
use crate::router::{RouterConfig, build_router_with_auth};
use crate::test_support::tempdir;

/// A hub over a remembered workspace, a user config to write, and a counter for
/// the tree-change announcement the host pins.
struct Surface {
    app: Router,
    hub: Arc<Hub>,
    config: PathBuf,
    workspace: PathBuf,
    announced: Arc<AtomicUsize>,
    _home: TempDir,
}

/// A controller holding one transcript, so the sweep has a conversation it must
/// keep for a reason the store cannot see.
struct Held {
    session_path: String,
}

impl Controller for Held {
    fn session_path(&self) -> String {
        self.session_path.clone()
    }
    fn session_dir(&self) -> String {
        self.session_path.clone()
    }
    fn workspace_root(&self) -> String {
        String::new()
    }
}

fn surface(fixture: &str) -> Surface {
    let home = tempdir();
    let binding = RootEnv::for_home(&home.path().to_string_lossy());
    let config = binding.user_config_path();
    std::fs::create_dir_all(config.parent().expect("a home has a parent")).expect("temp home");
    std::fs::write(&config, fixture).expect("fixture config");
    let state_root = home.path().join("state");
    let workspace = home.path().join("work");
    std::fs::create_dir_all(&workspace).expect("workspace dir");
    workspacelist::update(&workspacelist::workspaces_file(&state_root), true, |list| {
        list.paths = vec![workspace.to_string_lossy().into_owned()];
        Ok::<(), std::io::Error>(())
    })
    .expect("workspaces saved");
    let hub = Arc::new(Hub::new(HubPaths { state_root }));
    let announced = Arc::new(AtomicUsize::new(0));
    let tally = announced.clone();
    let app = build_router_with_auth(
        hub.clone(),
        RouterConfig {
            config_path: Some(config.clone()),
            config_binding: Some(binding),
            on_tree_changed: Some(Arc::new(move || {
                tally.fetch_add(1, Ordering::SeqCst);
            })),
            ..RouterConfig::default()
        },
        Arc::new(AuthGate::none("tkn").expect("an open gate is constructible")),
    );
    Surface {
        app,
        hub,
        config,
        workspace,
        announced,
        _home: home,
    }
}

async fn call(app: &Router, method: Method, path: &str, raw: &str) -> (StatusCode, Value) {
    // An auth-off serve still holds every mutation to the launch token
    // (`mutation_gate_middleware`), so the pane's writes carry it the way the
    // shell's do; a read needs none.
    let request = Request::builder()
        .method(method)
        .uri(path)
        .header(CONTENT_TYPE, "application/json")
        .header(
            axum::http::header::COOKIE,
            format!("{}=tkn", crate::gate::TOKEN_COOKIE),
        )
        .body(Body::from(raw.to_owned()))
        .expect("static request");
    let response = app.clone().oneshot(request).await.expect("router call");
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .expect("body");
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

/// A conversation the sweep finds idle: one record and an epoch mtime. The
/// sidecar is ensured rather than written, so it takes the reference's stamp
/// from that mtime; a hand-assigned zero is what `save_branch_meta_after`
/// rewrites to the current instant, which would read as freshly used.
fn idle_transcript(surface: &Surface, name: &str) -> PathBuf {
    let dir = session_dir_for(
        &surface.hub.paths().state_root,
        &surface.workspace.to_string_lossy(),
    );
    std::fs::create_dir_all(&dir).expect("session dir");
    let path = dir.join(name);
    std::fs::write(&path, b"{\"role\":\"user\",\"content\":\"ask\"}\n").expect("transcript");
    std::fs::set_times(
        &path,
        std::fs::FileTimes::new().set_modified(SystemTime::UNIX_EPOCH),
    )
    .expect("age the transcript");
    ensure_branch_meta(&path).expect("sidecar written");
    path
}

fn archived(path: &Path) -> bool {
    load_branch_meta(path)
        .expect("sidecar read")
        .is_some_and(|meta| meta.archived)
}

/// The sweep runs off the request, so a case waits for the disk to say it did.
/// Reading the sidecar is the verdict either way; this only gives the blocking
/// task its turn.
async fn until<F: Fn() -> bool>(pred: F) -> bool {
    for _ in 0..400 {
        if pred() {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    pred()
}

fn config_text(surface: &Surface) -> String {
    std::fs::read_to_string(&surface.config).expect("user config reads back")
}

#[tokio::test]
async fn the_read_answers_the_users_resolved_section_field_for_field() {
    let surface = surface("[auto_archive]\nenabled = true\ndays = 14\n");
    let (status, body) = call(&surface.app, Method::GET, "/auto-archive", "").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["enabled"], Value::Bool(true));
    assert_eq!(body["days"], Value::from(14));
    assert_eq!(body["defaultDays"], Value::from(30));
    assert_eq!(
        body["path"],
        Value::String(surface.config.display().to_string())
    );
    assert_eq!(
        body.as_object().expect("an object").len(),
        4,
        "the shell's mirror declares four keys: {body}"
    );
}

#[tokio::test]
async fn a_blank_period_answers_the_built_in_default() {
    let surface = surface("[auto_archive]\nenabled = true\n");
    let (_, body) = call(&surface.app, Method::GET, "/auto-archive", "").await;
    assert_eq!(body["days"], Value::from(30));
    assert_eq!(body["defaultDays"], Value::from(30));
}

#[tokio::test]
async fn an_unset_section_answers_off() {
    let surface = surface("default_model = \"deepseek-chat\"\n");
    let (_, body) = call(&surface.app, Method::GET, "/auto-archive", "").await;
    assert_eq!(body["enabled"], Value::Bool(false));
    assert_eq!(body["days"], Value::from(30));
}

/// The route reads the user file and nothing else, so a workspace file cannot
/// move the pane. The layering half of the same rule — a project delta cannot
/// set the section either — is pinned in `reasonix-config`'s render and delta
/// tests, since no request carries a project here.
#[tokio::test]
async fn a_workspace_file_cannot_move_the_answer() {
    let surface = surface("default_model = \"deepseek-chat\"\n");
    std::fs::write(
        surface.workspace.join("reasonix.toml"),
        "[auto_archive]\nenabled = true\ndays = 1\n",
    )
    .expect("project config");
    let (_, body) = call(&surface.app, Method::GET, "/auto-archive", "").await;
    assert_eq!(body["enabled"], Value::Bool(false));
    assert_eq!(body["days"], Value::from(30));
}

#[tokio::test]
async fn the_write_lands_in_the_user_file_and_answers_the_fresh_read() {
    let surface = surface("default_model = \"deepseek-chat\"\n");
    let (status, body) = call(
        &surface.app,
        Method::POST,
        "/auto-archive",
        r#"{"enabled":true,"days":7}"#,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let text = config_text(&surface);
    assert!(
        text.contains("[auto_archive]"),
        "the section never reached the file:\n{text}"
    );
    assert!(text.contains("enabled = true"), "the switch lost:\n{text}");
    assert!(text.contains("days = 7"), "the period lost:\n{text}");
    assert_eq!(body["enabled"], Value::Bool(true));
    assert_eq!(body["days"], Value::from(7));
}

#[tokio::test]
async fn a_period_the_section_refuses_answers_the_typed_refusal_and_writes_nothing() {
    for days in ["3651", "-1"] {
        let surface = surface("[auto_archive]\nenabled = true\ndays = 9\n");
        let before = config_text(&surface);
        let (status, body) = call(
            &surface.app,
            Method::POST,
            "/auto-archive",
            &format!(r#"{{"enabled":true,"days":{days}}}"#),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "days {days}");
        assert_eq!(
            body["code"],
            Value::String(AUTO_ARCHIVE_OUT_OF_RANGE.into())
        );
        assert_eq!(
            config_text(&surface),
            before,
            "a refused value must leave the file as it was"
        );
        assert_eq!(surface.hub.pins_synced(), false);
    }
}

#[tokio::test]
async fn a_body_over_the_cap_or_not_json_answers_the_bad_body_refusal() {
    let surface = surface("default_model = \"deepseek-chat\"\n");
    let before = config_text(&surface);
    let oversized = format!(r#"{{"enabled":true,"note":"{}"}}"#, "x".repeat(5 << 10));
    let (status, body) = call(&surface.app, Method::POST, "/auto-archive", &oversized).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["code"], Value::String(BAD_BODY.into()));

    for raw in ["not json at all", "[1,2]", ""] {
        let (status, body) = call(&surface.app, Method::POST, "/auto-archive", raw).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "body {raw:?}");
        assert_eq!(body["code"], Value::String(BAD_BODY.into()), "body {raw:?}");
    }
    assert_eq!(config_text(&surface), before, "nothing was written");
}

#[tokio::test]
async fn the_pane_refuses_a_method_it_does_not_serve() {
    let surface = surface("");
    for method in [Method::PUT, Method::DELETE, Method::PATCH] {
        let (status, body) = call(&surface.app, method.clone(), "/auto-archive", "").await;
        assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED, "{method}");
        assert_eq!(
            body["code"],
            Value::String(METHOD_NOT_ALLOWED.into()),
            "{method}"
        );
    }
}

/// The gate that kept this machine from ever running: an enabled sweep with no
/// pin report archives nothing, whatever the sidecars say about idleness.
#[tokio::test]
async fn an_enabled_sweep_archives_nothing_until_a_window_reports_its_pins() {
    let surface = surface("default_model = \"deepseek-chat\"\n");
    let idle = idle_transcript(&surface, "idle.jsonl");

    let (status, _) = call(
        &surface.app,
        Method::POST,
        "/auto-archive",
        r#"{"enabled":true,"days":1}"#,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(!surface.hub.pins_synced(), "no window has spoken");
    // Give any spawned pass its turn, then read the disk.
    assert!(
        !until(|| archived(&idle)).await,
        "an unreported pin list must archive nothing"
    );
    assert_eq!(surface.announced.load(Ordering::SeqCst), 0);
}

/// The same fixture once the pins route has run: the idle conversation moves,
/// the one a runtime holds does not, and the tree change is announced.
#[tokio::test]
async fn after_the_pin_replay_the_pass_archives_the_idle_conversation_and_keeps_the_held_one() {
    let surface = surface("default_model = \"deepseek-chat\"\n");
    let idle = idle_transcript(&surface, "idle.jsonl");
    let held = idle_transcript(&surface, "held.jsonl");
    surface.hub.adopt(
        RuntimeId("r1".into()),
        Arc::new(Held {
            session_path: held.to_string_lossy().into_owned(),
        }),
        None,
    );

    let (status, _) = call(
        &surface.app,
        Method::POST,
        "/tree/sessions/pins",
        r#"{"paths":[]}"#,
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert!(surface.hub.pins_synced(), "the replay armed the sweep");
    // The tree-write middleware announces a 2xx to /tree/*; this case measures
    // only what the sweep itself reports.
    surface.announced.store(0, Ordering::SeqCst);

    let (status, _) = call(
        &surface.app,
        Method::POST,
        "/auto-archive",
        r#"{"enabled":true,"days":1}"#,
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    assert!(
        until(|| archived(&idle)).await,
        "the idle conversation never reached the archive"
    );
    assert!(
        !archived(&held),
        "the conversation an open runtime holds was archived under it"
    );
    assert!(
        until(|| surface.announced.load(Ordering::SeqCst) > 0).await,
        "a pass that moved a conversation announced no tree change"
    );
}

/// A pass that moves nothing says nothing: the announcement is the sweep's
/// report of an actual change, not a side effect of the pane being used.
#[tokio::test]
async fn a_pass_that_archives_nothing_announces_nothing() {
    let surface = surface("default_model = \"deepseek-chat\"\n");
    let (status, _) = call(
        &surface.app,
        Method::POST,
        "/tree/sessions/pins",
        r#"{"paths":[]}"#,
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    surface.announced.store(0, Ordering::SeqCst);

    let (status, _) = call(
        &surface.app,
        Method::POST,
        "/auto-archive",
        r#"{"enabled":true,"days":1}"#,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    // The sweep ran over an empty store. Give the blocking task its turn and
    // more; the announcement is only owed for a conversation that moved.
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert_eq!(surface.announced.load(Ordering::SeqCst), 0);
}

/// One mapper, one code per identity. `Rejected` has no producer today —
/// `set_auto_archive` refuses only the range — so its arm is a guard pin shown
/// here rather than through a request nobody can send.
#[tokio::test]
async fn each_refusal_identity_maps_to_its_own_code() {
    let over_range = reason(super::refuse_for(super::AutoArchiveRefusal::OutOfRange(
        "auto archive days must be between 1 and 3650".to_owned(),
    )))
    .await;
    assert_eq!(over_range.0, StatusCode::BAD_REQUEST);
    assert_eq!(over_range.1, AUTO_ARCHIVE_OUT_OF_RANGE);
    assert_eq!(
        over_range.2,
        Value::String("auto archive days must be between 1 and 3650".to_owned()),
        "the shell's sentence interpolates the cause, so it has to ride"
    );

    let rejected = reason(super::refuse_for(super::AutoArchiveRefusal::Rejected(
        "some other mutator identity".to_owned(),
    )))
    .await;
    assert_eq!(rejected.0, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(rejected.1, AUTO_ARCHIVE_SAVE_FAILED);

    // A save with no resolved path is not the disk refusing: the writer that
    // knows says so, and the family's own code would blame the pane.
    let unwritten = reason(super::refuse_for(super::AutoArchiveRefusal::Write(
        reasonix_config::SaveError::EmptyPath,
    )))
    .await;
    assert_eq!(unwritten.0, StatusCode::NOT_IMPLEMENTED);
    assert_eq!(unwritten.1, CONFIG_UNAVAILABLE);

    assert_ne!(over_range.1, rejected.1);
    assert_ne!(rejected.1, unwritten.1);
}

/// A refusal read back as its status, its dotted code, and its detail.
async fn reason(response: axum::response::Response) -> (StatusCode, String, Value) {
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .expect("body");
    let value: Value = serde_json::from_slice(&bytes).expect("a refusal is JSON");
    (
        status,
        value["code"].as_str().unwrap_or_default().to_owned(),
        value["params"]["detail"].clone(),
    )
}
