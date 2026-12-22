//! The schedules family through the production router (SESS-109): the board,
//! the preview/create confirmation, the per-schedule verbs, and the machine
//! gate, answered at both runtime faces with Go's ten routes and their typed
//! refusal identities. The board is the session machine's; these cases prove
//! the mount projects it — bodies, statuses, codes, and the grant split.

use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};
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
use reasonix_serve::router::{RouterConfig, build_router};
use reasonix_session::fanout::{BroadcasterHandle, Subscription, SubscriptionMode};
use reasonix_session::hub::{
    Hub, HubOptions, HubPaths, ProviderPosture, RuntimeKit, RuntimeKitFactory, RuntimeSpec,
};
use reasonix_session::model::{OpenRuntimeRequest, RuntimeId};
use serde_json::json;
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

/// The board answers a folder in the spelling the draft machine canonicalises,
/// and `std::path::absolute` leaves `..` standing on Unix, so the base is
/// cleaned here: one spelling on every platform, before any `..` is carried in.
fn scratch(name: &str) -> TempDir {
    let base = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../target/test-tmp");
    std::fs::create_dir_all(&base).expect("create test-tmp base");
    let base = reasonix_config::paths::clean_path(&base);
    Builder::new()
        .prefix(name)
        .tempdir_in(&base)
        .expect("create schedule surface temp dir")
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

const USER_CONFIG: &str = "default_model = \"vendor/m\"\n\
    [[providers]]\n\
    name = \"vendor\"\n\
    kind = \"openai\"\n\
    base_url = \"https://api.vendor.test/v1\"\n\
    model = \"m\"\n";

struct Surface {
    app: Router,
    workspace: String,
    _scratch: TempDir,
}

/// One open runtime over a temp home: the user config names `vendor/m`, and
/// `trust` decides whether the fixture workspace is a trusted project.
fn surface_with(name: &str, grants: HostGrants, extra_config: &str, trust: bool) -> Surface {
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
    let config_path = bind.user_config_load_path();
    std::fs::create_dir_all(config_path.parent().expect("config parent"))
        .expect("create config dir");
    std::fs::write(&config_path, format!("{USER_CONFIG}{extra_config}"))
        .expect("write user config");
    if trust {
        let grant_home = bind.dir(reasonix_config::RootId::Home);
        ProjectGrantStore::new(&grant_home)
            .set_trust(&root, reasonix_config::WorkspaceTrust::Trusted)
            .expect("trust the fixture workspace");
    }
    let hub = Arc::new(Hub::with_options(
        HubPaths {
            state_root: scratch.path().to_path_buf(),
        },
        HubOptions {
            spec: RuntimeSpec {
                model: "vendor/m".to_owned(),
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
    .expect("open the fixture runtime");
    assert!(
        hub.turn_controller(RuntimeId("r1".to_owned())).is_some(),
        "the fixture runtime must be the face the router serves"
    );
    Surface {
        app: build_router(
            hub,
            RouterConfig {
                token: "tkn".to_owned(),
                config_binding: Some(bind),
                grants,
                ..RouterConfig::default()
            },
        ),
        workspace: root,
        _scratch: scratch,
    }
}

fn surface(name: &str) -> Surface {
    surface_with(name, HostGrants::default().allow_provider_edit(), "", true)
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

async fn post_json(app: &Router, path: &str, body: &serde_json::Value) -> (u16, serde_json::Value) {
    send(app, Method::POST, path, &body.to_string()).await
}

fn draft(f: &Surface, extra: serde_json::Value) -> serde_json::Value {
    json!({
        "label": "nightly tidy",
        "everySec": 3600,
        "workspace": f.workspace,
        "prompt": "run the checks",
        "model": "",
    })
    .merge(extra)
}

trait MergeValue {
    fn merge(self, extra: serde_json::Value) -> serde_json::Value;
}

impl MergeValue for serde_json::Value {
    fn merge(self, extra: serde_json::Value) -> serde_json::Value {
        let mut map = self.as_object().expect("object body").clone();
        for (key, value) in extra.as_object().expect("object extra") {
            map.insert(key.clone(), value.clone());
        }
        serde_json::Value::Object(map)
    }
}

/// Preview then create with the token the preview handed back.
async fn create(f: &Surface, extra: serde_json::Value) -> (u16, serde_json::Value) {
    let body = draft(f, extra);
    let (status, preview) = post_json(&f.app, "/schedules/preview", &body).await;
    assert_eq!(status, 200, "the fixture preview must succeed: {preview}");
    let confirm = preview["confirm"]
        .as_str()
        .expect("a confirm token")
        .to_owned();
    let body = body.merge(json!({ "confirm": confirm }));
    post_json(&f.app, "/schedules", &body).await
}

/// The preview answers the folder after the draft machine canonicalises it, and
/// `std::path::absolute` folds `..` on Windows only: the fixture's root is
/// pinned to one spelling so every platform sees a shape break, not just CI.
#[test]
fn the_temp_root_carries_no_parent_step() {
    let dir = scratch("sched-shape");
    assert!(
        !dir.path()
            .components()
            .any(|part| matches!(part, Component::ParentDir)),
        "the preview canonicalises the folder, so the fixture root must be one spelling: {:?}",
        dir.path()
    );
}

#[tokio::test]
async fn the_board_answers_the_default_policy_from_both_faces() {
    let f = surface("sched-board");
    for face in ["/schedules", "/rt/r1/schedules"] {
        let (status, json) = send(&f.app, Method::GET, face, "").await;
        assert_eq!(status, 200, "{face}: {json}");
        assert_eq!(json["policy"]["minIntervalMinutes"], 60, "{face}");
        assert_eq!(json["policy"]["maxSchedules"], 8, "{face}");
        assert_eq!(json["policy"]["globalTokensDay"], 1_200_000, "{face}");
        assert_eq!(json["policy"]["expiryDays"], 30, "{face}");
        assert_eq!(
            json["schedules"].as_array().expect("list").len(),
            0,
            "{face}"
        );
        assert_eq!(json["runs"].as_array().expect("list").len(), 0, "{face}");
        assert!(!json["pausedAll"].as_bool().expect("flag"), "{face}");
        let folders = json["folders"].as_array().expect("folders");
        assert_eq!(folders.len(), 1, "{face} renders the trusted project");
        assert_eq!(folders[0]["path"], f.workspace, "{face}");
        assert!(
            json.get("current").is_none(),
            "a trusted open project is already a folder: {face}"
        );
    }
}

#[tokio::test]
async fn an_untrusted_open_project_renders_current_and_its_decision() {
    let f = surface_with("sched-current", HostGrants::default(), "", false);
    let (status, json) = send(&f.app, Method::GET, "/schedules", "").await;
    assert_eq!(status, 200, "{json}");
    assert!(json["folders"].as_array().expect("folders").is_empty());
    let current = &json["current"];
    assert_eq!(current["path"], f.workspace, "{json}");
    assert_eq!(current["trust"], "", "undecided is the empty spelling");
    assert_eq!(current["trustable"], true, "{json}");
}

#[tokio::test]
async fn the_preview_answers_the_confirmation_facts() {
    let f = surface("sched-preview");
    let now = chrono::Utc::now().timestamp();
    let (status, json) = post_json(&f.app, "/schedules/preview", &draft(&f, json!({}))).await;
    assert_eq!(status, 200, "{json}");
    assert_eq!(
        json["model"], "vendor/m",
        "an empty model pins the default: {json}"
    );
    assert_eq!(json["workspace"], f.workspace);
    assert_eq!(json["prompt"], "run the checks");
    assert_eq!(json["perRunTokens"], 250_000);
    assert_eq!(json["perRunSteps"], 40);
    assert_eq!(json["perRunWallSec"], 900);
    assert_eq!(json["perDayMax"], 1_000_000);
    assert_eq!(json["lifetimeTokens"], 3_000_000);
    let token = json["confirm"].as_str().expect("a confirm token");
    assert!(
        token.len() == 64 && token.chars().all(|c| c.is_ascii_hexdigit()),
        "the token is a sha256 in hex: {token}"
    );
    let first = json["firstRunUnix"].as_i64().expect("first run");
    assert!(
        first >= now + 3600 - 10 && first <= now + 3600 + 10,
        "{json}"
    );
    let expiry = json["expiresAtUnix"].as_i64().expect("expiry");
    assert!(
        expiry >= now + 30 * 86_400 - 10 && expiry <= now + 30 * 86_400 + 10,
        "{json}"
    );
}

#[tokio::test]
async fn the_preview_refuses_both_and_neither_trigger_by_name() {
    let f = surface("sched-trigger");
    let (status, json) = post_json(
        &f.app,
        "/schedules/preview",
        &draft(&f, json!({ "atUnix": 1_800_000_000_i64 })),
    )
    .await;
    assert_eq!(status, 400, "{json}");
    assert_eq!(json["code"], "schedule.bad_trigger", "{json}");
    let (status, json) = post_json(
        &f.app,
        "/schedules/preview",
        &draft(&f, json!({ "everySec": 0 })),
    )
    .await;
    assert_eq!(status, 400, "{json}");
    assert_eq!(json["code"], "schedule.bad_trigger", "{json}");
}

#[tokio::test]
async fn a_draft_for_an_untrusted_folder_is_refused_by_name() {
    let f = surface("sched-folder");
    let aside = f._scratch.path().join("elsewhere");
    std::fs::create_dir_all(&aside).expect("create the untrusted folder");
    let (status, json) = post_json(
        &f.app,
        "/schedules/preview",
        &draft(&f, json!({ "workspace": aside.to_string_lossy() })),
    )
    .await;
    assert_eq!(status, 400, "{json}");
    assert_eq!(json["code"], "schedule.workspace_unknown", "{json}");
}

#[tokio::test]
async fn a_draft_with_an_unconfigured_model_is_refused_by_name() {
    let f = surface("sched-model");
    let (status, json) = post_json(
        &f.app,
        "/schedules/preview",
        &draft(&f, json!({ "model": "ghost/x" })),
    )
    .await;
    assert_eq!(status, 400, "{json}");
    assert_eq!(json["code"], "schedule.model_unconfigured", "{json}");
}

#[tokio::test]
async fn a_creation_without_confirmation_is_refused_by_name() {
    let f = surface("sched-confirm");
    let (status, json) = post_json(&f.app, "/schedules", &draft(&f, json!({}))).await;
    assert_eq!(status, 409, "{json}");
    assert_eq!(json["code"], "schedule.confirmation_required", "{json}");
    let (status, json) = post_json(
        &f.app,
        "/schedules",
        &draft(&f, json!({ "confirm": "0".repeat(64) })),
    )
    .await;
    assert_eq!(status, 409, "{json}");
    assert_eq!(json["code"], "schedule.digest_mismatch", "{json}");
    let (status, board) = send(&f.app, Method::GET, "/schedules", "").await;
    assert_eq!(status, 200);
    assert!(
        board["schedules"].as_array().expect("list").is_empty(),
        "a refused creation stores nothing: {board}"
    );
}

#[tokio::test]
async fn the_previewed_confirmation_creates_a_schedule_the_board_lists() {
    let f = surface("sched-create");
    let (status, json) = create(&f, json!({})).await;
    assert_eq!(status, 200, "{json}");
    assert_eq!(json["label"], "nightly tidy");
    assert_eq!(json["status"], "active", "{json}");
    assert_eq!(json["model"], "vendor/m");
    assert_eq!(json["everySec"], 3600);
    let id = json["id"].as_str().expect("an id").to_owned();

    let (status, board) = send(&f.app, Method::GET, "/schedules", "").await;
    assert_eq!(status, 200);
    let listed = board["schedules"].as_array().expect("list");
    assert_eq!(listed.len(), 1, "{board}");
    assert_eq!(listed[0]["id"], id);
}

#[tokio::test]
async fn an_interval_under_the_minimum_refuses_by_name() {
    let f = surface("sched-interval");
    let (status, json) = create(&f, json!({ "everySec": 300 })).await;
    assert_eq!(status, 400, "{json}");
    assert_eq!(json["code"], "schedule.interval_too_short", "{json}");
}

#[tokio::test]
async fn user_overrides_move_the_policy_and_the_limit() {
    let f = surface_with(
        "sched-overrides",
        HostGrants::default().allow_provider_edit(),
        "[schedule]\nmax_schedules = 1\nmin_interval_minutes = 45\n",
        true,
    );
    let (status, board) = send(&f.app, Method::GET, "/schedules", "").await;
    assert_eq!(status, 200, "{board}");
    assert_eq!(board["policy"]["maxSchedules"], 1, "{board}");
    assert_eq!(board["policy"]["minIntervalMinutes"], 45, "{board}");

    let (status, _) = create(&f, json!({})).await;
    assert_eq!(status, 200, "the first creation fills the limit");
    let (status, json) = create(&f, json!({ "label": "second" })).await;
    assert_eq!(status, 409, "{json}");
    assert_eq!(json["code"], "schedule.limit_reached", "{json}");
}

#[tokio::test]
async fn the_mutations_render_the_board_and_carry_their_own_identities() {
    let f = surface("sched-mutate");
    let (status, view) = create(&f, json!({})).await;
    assert_eq!(status, 200, "{view}");
    let id = view["id"].as_str().expect("an id").to_owned();
    let expires = view["expiresAtUnix"].as_i64().expect("expiry");

    let (status, board) = send(&f.app, Method::POST, &format!("/schedules/{id}/pause"), "").await;
    assert_eq!(status, 200, "{board}");
    assert_eq!(board["schedules"][0]["status"], "paused", "{board}");
    assert_eq!(board["schedules"][0]["pausedReason"], "user", "{board}");
    assert!(
        board.get("policy").is_some(),
        "the mutation answer is the re-rendered board: {board}"
    );

    let (status, board) = send(&f.app, Method::POST, &format!("/schedules/{id}/resume"), "").await;
    assert_eq!(status, 200, "{board}");
    assert_eq!(board["schedules"][0]["status"], "active", "{board}");

    let (status, board) = send(&f.app, Method::POST, &format!("/schedules/{id}/renew"), "").await;
    assert_eq!(status, 200, "{board}");
    let renewed = board["schedules"][0]["expiresAtUnix"]
        .as_i64()
        .expect("expiry");
    // Go `Renew` re-anchors the expiry at now+policy.Expiry; the store clock
    // cuts to whole seconds, so a renewal in the creating second reads equal.
    assert!(renewed >= expires, "a renewal never shortens the expiry");
    assert!(
        renewed >= chrono::Utc::now().timestamp() + 30 * 86_400 - 10,
        "{board}"
    );

    let (status, json) = send(&f.app, Method::POST, "/schedules/nope/pause", "").await;
    assert_eq!(status, 404, "{json}");
    assert_eq!(json["code"], "schedule.not_found", "{json}");
    let (status, json) = send(&f.app, Method::POST, "/schedules/nope/renew", "").await;
    assert_eq!(status, 404, "{json}");
    assert_eq!(json["code"], "schedule.not_found", "{json}");
    let (status, json) = send(&f.app, Method::POST, "/schedules/nope/delete", "").await;
    assert_eq!(status, 404, "{json}");
    assert_eq!(json["code"], "schedule.not_found", "{json}");

    let (status, board) = send(&f.app, Method::POST, &format!("/schedules/{id}/delete"), "").await;
    assert_eq!(status, 200, "{board}");
    assert!(board["schedules"].as_array().expect("list").is_empty());
    let (status, board) = send(&f.app, Method::POST, &format!("/schedules/{id}/delete"), "").await;
    assert_eq!(status, 404, "{board}");
}

#[tokio::test]
async fn pause_all_and_resume_all_render_the_gated_board() {
    let f = surface("sched-switch");
    let (status, _) = create(&f, json!({})).await;
    assert_eq!(status, 200);
    for (verb, paused) in [("pause-all", true), ("resume-all", false)] {
        let (status, board) = send(&f.app, Method::POST, &format!("/schedules/{verb}"), "").await;
        assert_eq!(status, 200, "{verb}: {board}");
        assert_eq!(board["pausedAll"], paused, "{verb}: {board}");
        if paused {
            assert_eq!(board["pausedReason"], "user", "{board}");
        }
    }
}

#[tokio::test]
async fn result_requires_the_trigger_and_refuses_unknown_by_name() {
    let f = surface("sched-result");
    let (status, json) = send(&f.app, Method::GET, "/schedules/result", "").await;
    assert_eq!(status, 400, "{json}");
    assert_eq!(json["code"], "request.missing_field", "{json}");
    assert_eq!(json["params"]["field"], "trigger", "{json}");
    let (status, json) = send(&f.app, Method::GET, "/schedules/result?trigger=nope", "").await;
    assert_eq!(status, 404, "{json}");
    assert_eq!(json["code"], "schedule.not_found", "{json}");
}

#[tokio::test]
async fn a_window_without_the_grant_refuses_the_widening_on_both_faces() {
    let f = surface_with("sched-gate", HostGrants::default(), "", true);
    for face in ["/schedules", "/rt/r1/schedules"] {
        let (status, json) = post_json(&f.app, face, &draft(&f, json!({ "confirm": "x" }))).await;
        assert_eq!(status, 403, "{face}: {json}");
        assert_eq!(json["code"], "schedule.editing_disabled", "{face}");
        assert_eq!(
            json["error"], "scheduled runs are not editable by this client",
            "{face}"
        );
        let (status, json) = send(&f.app, Method::POST, &format!("{face}/resume-all"), "").await;
        assert_eq!(status, 403, "{face}: {json}");
        assert_eq!(json["code"], "schedule.editing_disabled", "{face}");
        let (status, json) = send(&f.app, Method::POST, &format!("{face}/nope/resume"), "").await;
        assert_eq!(
            status, 403,
            "{face}: {json} — the gate runs before the store"
        );
        assert_eq!(json["code"], "schedule.editing_disabled", "{face}");
        let (status, json) = send(&f.app, Method::POST, &format!("{face}/nope/renew"), "").await;
        assert_eq!(status, 403, "{face}: {json}");
        assert_eq!(json["code"], "schedule.editing_disabled", "{face}");
    }
    let (status, _) = send(&f.app, Method::GET, "/schedules", "").await;
    assert_eq!(status, 200, "the board is a read");
    let (status, _) = post_json(&f.app, "/schedules/preview", &draft(&f, json!({}))).await;
    assert_eq!(status, 200, "a preview widens nothing");
    let (status, _) = send(&f.app, Method::POST, "/schedules/pause-all", "").await;
    assert_eq!(
        status, 200,
        "pausing narrows, so it stays open to any reader"
    );
    let (status, json) = send(&f.app, Method::POST, "/schedules/nope/pause", "").await;
    assert_eq!(status, 404, "the pause reaches the store: {json}");
    let (status, json) = send(&f.app, Method::POST, "/schedules/nope/delete", "").await;
    assert_eq!(status, 404, "the delete reaches the store: {json}");
}

#[tokio::test]
async fn a_wrong_method_and_an_oversize_body_are_refused_by_name() {
    let f = surface("sched-method");
    for (method, path) in [
        (Method::GET, "/schedules/preview"),
        (Method::DELETE, "/schedules"),
        (Method::GET, "/schedules/x/pause"),
        (Method::POST, "/schedules/result"),
    ] {
        let (status, json) = send(&f.app, method.clone(), path, "").await;
        assert_eq!(status, 405, "{method} {path}: {json}");
        assert_eq!(json["code"], "request.method_not_allowed", "{path}");
    }
    let big = format!("{{\"prompt\":\"{}\"}}", "x".repeat(32 * 1024 + 16));
    let (status, json) = send(&f.app, Method::POST, "/schedules/preview", &big).await;
    assert_eq!(status, 400, "{json}");
    assert_eq!(json["code"], "request.bad_body", "{json}");
    let (status, json) = post_json(&f.app, "/schedules/preview", &json!({"label": 7})).await;
    assert_eq!(status, 400, "{json}");
    assert_eq!(json["code"], "request.bad_body", "{json}");
}
