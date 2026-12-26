//! The three runtime command verbs whose machines already land, driven
//! through the production router (Go `routes.go:82 POST /resume`,
//! `routes.go:71 POST /rewind/file/prepare`, `routes.go:72
//! POST /rewind/file/commit`, all on the per-`Server` mux): the transcript
//! swap and the single-file revert preview/commit pair.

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
use reasonix_serve::refuse::{
    BAD_VALUE, METHOD_NOT_ALLOWED, MISSING_FIELD, REWIND_UNKNOWN_PLAN, SESSION_BAD_PATH,
    SESSION_OUTSIDE, SESSION_PENDING_CLEANUP, SESSION_RUNNING, SESSION_UNKNOWN,
};
use reasonix_serve::router::{RouterConfig, build_router};
use reasonix_session::controller::Controller as _;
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

struct VerbKit;

impl RuntimeKitFactory for VerbKit {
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
        .expect("create command-verbs test temp dir")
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
    /// A listed transcript this runtime does not have open: the swap's subject.
    target: PathBuf,
    /// The transcript the controller names as its own.
    open: PathBuf,
    workspace: PathBuf,
    _scratch: TempDir,
}

/// The hub's own open path with two listed transcripts and the checkpoint
/// store directory the controller writes its turns into.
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
            kit: Arc::new(VerbKit),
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
        workspace,
        _scratch: scratch,
    }
}

const TOKEN: &str = "tkn";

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

fn json_body(body: &serde_json::Value) -> String {
    body.to_string()
}

fn controller(fix: &Surface) -> Arc<reasonix_session::turns::TurnController> {
    fix.hub
        .turn_controller(RuntimeId("r1".to_owned()))
        .expect("the opened runtime has its controller")
}

/// Go `s.resume` (routes.go:82, resume.go:28-38): 204 after the swap, and the
/// controller's conversation is the named transcript's on both mux faces.
#[tokio::test]
async fn resume_swaps_the_transcript_on_both_faces() {
    let fix = surface("n1-resume-swap");
    let body = serde_json::json!({ "path": fix.target.to_string_lossy() });
    for path in ["/rt/r1/resume", "/resume"] {
        let (status, json) = send(&fix.app, Method::POST, path, &json_body(&body)).await;
        assert_eq!(status, StatusCode::NO_CONTENT, "{path}: {json}");
    }
    let ctrl = controller(&fix);
    assert_eq!(
        ctrl.session_path(),
        fix.target.to_string_lossy(),
        "the swap did not re-point the controller"
    );
    assert_eq!(
        ctrl.session().snapshot().len(),
        1,
        "the resumed conversation is not the named transcript's"
    );
}

/// Go refuses a turn in flight with the rotation gate (resume.go:93 over
/// `BeginRuntimeReplacement`), the identity the shell already phrases (
/// `http_error.ts:1`): 409 `session.running`, and the held transcript stays.
#[tokio::test]
async fn resume_refuses_while_a_turn_owns_the_session() {
    let fix = surface("n1-resume-running");
    let ctrl = controller(&fix);
    assert!(ctrl.try_admit(), "the fixture admits its turn");
    let body = serde_json::json!({ "path": fix.target.to_string_lossy() });
    let (status, json) = send(&fix.app, Method::POST, "/rt/r1/resume", &json_body(&body)).await;
    assert_eq!(status, StatusCode::CONFLICT, "{json}");
    assert_eq!(json["code"], SESSION_RUNNING, "{json}");
    assert_eq!(ctrl.session_path(), fix.open.to_string_lossy());
}

/// Go `s.resume` (resume.go:30-32): no path is the missing field, and this
/// family folds a body that does not decode into the same identity (the
/// `/rewind/commit` shape, not Go's unbounded decoder).
#[tokio::test]
async fn resume_refuses_a_blank_path_and_an_unparseable_body() {
    let fix = surface("n1-resume-blank");
    for body in [r#"{"path":""}"#, r#"{"path":"   "}"#, "{"] {
        let (status, json) = send(&fix.app, Method::POST, "/rt/r1/resume", body).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}: {json}");
        assert_eq!(json["code"], MISSING_FIELD, "{body}: {json}");
        assert_eq!(json["params"]["field"], "path", "{body}: {json}");
    }
}

/// Go `sessionFileInDir` (resume.go:41-57): a basename that is not a
/// transcript name answers 400 `session.bad_path` before anything resolves.
#[tokio::test]
async fn resume_refuses_a_name_that_is_not_a_transcript() {
    let fix = surface("n1-resume-bad-name");
    let dir = fix.open.parent().expect("the open has a dir");
    let notes = dir.join("notes.txt");
    std::fs::write(&notes, "x").expect("seed a non-transcript");
    let body = serde_json::json!({ "path": notes.to_string_lossy() });
    let (status, json) = send(&fix.app, Method::POST, "/rt/r1/resume", &json_body(&body)).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{json}");
    assert_eq!(json["code"], SESSION_BAD_PATH, "{json}");
    assert_eq!(
        controller(&fix).session_path(),
        fix.open.to_string_lossy(),
        "the refusal still swapped the transcript"
    );
}

/// Go `sessionFileInDir` (resume.go:82-84): a transcript under the workspace,
/// not under this runtime's session directory, is refused and stays put.
#[tokio::test]
async fn resume_refuses_a_transcript_outside_the_session_dir() {
    let fix = surface("n1-resume-outside");
    let elsewhere = fix
        .workspace
        .join("20261115-080000.000000000-elsewhere.jsonl");
    std::fs::write(&elsewhere, "{\"role\":\"user\",\"content\":\"there\"}\n").expect("seed");
    let body = serde_json::json!({ "path": elsewhere.to_string_lossy() });
    let (status, json) = send(&fix.app, Method::POST, "/rt/r1/resume", &json_body(&body)).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{json}");
    assert_eq!(json["code"], SESSION_OUTSIDE, "{json}");
    assert_eq!(controller(&fix).session_path(), fix.open.to_string_lossy());
}

/// Go `pathUnresolved` (resume.go:178-184): a transcript the list offered
/// before the erase is `session.unknown` at 404 — never Go's fresh pin, which
/// is what the kernel's load half alone would have answered.
#[tokio::test]
async fn resume_refuses_a_transcript_that_is_not_there() {
    let fix = surface("n1-resume-unknown");
    let dir = fix.open.parent().expect("the open has a dir");
    let gone = dir.join("20261114-070000.000000000-erased.jsonl");
    let body = serde_json::json!({ "path": gone.to_string_lossy() });
    let (status, json) = send(&fix.app, Method::POST, "/rt/r1/resume", &json_body(&body)).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{json}");
    assert_eq!(json["code"], SESSION_UNKNOWN, "{json}");
    assert_eq!(controller(&fix).session_path(), fix.open.to_string_lossy());
}

/// Go `resumeInto` (resume.go:94-97): a marked transcript is being swept and
/// refuses with its own identity, 400 `session.pending_cleanup`.
#[tokio::test]
async fn resume_refuses_a_pending_cleanup_transcript() {
    let fix = surface("n1-resume-pending");
    let marker = reasonix_state::store::naming::session_cleanup_pending(&fix.target);
    std::fs::write(&marker, "{}").expect("seed the pending marker");
    let body = serde_json::json!({ "path": fix.target.to_string_lossy() });
    let (status, json) = send(&fix.app, Method::POST, "/rt/r1/resume", &json_body(&body)).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{json}");
    assert_eq!(json["code"], SESSION_PENDING_CLEANUP, "{json}");
    assert_eq!(controller(&fix).session_path(), fix.open.to_string_lossy());
}

/// Go `fileRevertPrepare` (rewind.go:94-107): the bare plan — the
/// `requiresConfirmation` key belongs to the turn-scoped envelope only
/// (HOST-070), and an untracked file is a plan that says it cannot.
#[tokio::test]
async fn file_revert_prepare_answers_the_bare_plan_on_both_faces() {
    let fix = surface("n1-prepare-bare");
    let body = serde_json::json!({ "path": "src/main.rs" });
    for path in ["/rt/r1/rewind/file/prepare", "/rewind/file/prepare"] {
        let (status, json) = send(&fix.app, Method::POST, path, &json_body(&body)).await;
        assert_eq!(status, StatusCode::OK, "{path}: {json}");
        assert!(
            json["planId"].as_str().is_some_and(|id| !id.is_empty()),
            "{path}: {json}"
        );
        assert_eq!(json["scope"], 0, "{path}: {json}");
        assert_eq!(json["canFiles"], false, "{path}: {json}");
        assert_eq!(
            json["disabledReason"], "file is not session-owned",
            "{path}: {json}"
        );
        assert!(
            json.get("requiresConfirmation").is_none(),
            "{path} must not gain the preview's key: {json}"
        );
    }
}

/// Go `fileRevertPrepare` (rewind.go:98-101): a blank or absent path, and a
/// body that does not decode, share the missing field.
#[tokio::test]
async fn file_revert_prepare_refuses_a_blank_path_and_a_bad_body() {
    let fix = surface("n1-prepare-blank");
    for body in [r#"{"path":""}"#, r#"{"path":"  "}"#, r#"{}"#, "{"] {
        let (status, json) = send(&fix.app, Method::POST, "/rt/r1/rewind/file/prepare", body).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}: {json}");
        assert_eq!(json["code"], MISSING_FIELD, "{body}: {json}");
        assert_eq!(json["params"]["field"], "path", "{body}: {json}");
    }
}

/// Go `fileRevertCommit` (rewind.go:115-120): a blank plan id is the missing
/// field; a prepared plan that is not the store's anymore answers the
/// controller's own refusal, not Go's plain-text 500.
#[tokio::test]
async fn file_revert_commit_refuses_a_blank_and_an_unknown_plan() {
    let fix = surface("n1-commit-blank");
    for body in [r#"{"planId":""}"#, r#"{"planId":"  "}"#, "{}", "{"] {
        let (status, json) = send(&fix.app, Method::POST, "/rt/r1/rewind/file/commit", body).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}: {json}");
        assert_eq!(json["code"], MISSING_FIELD, "{body}: {json}");
        assert_eq!(json["params"]["field"], "planId", "{body}: {json}");
    }
    let (status, json) = send(
        &fix.app,
        Method::POST,
        "/rt/r1/rewind/file/commit",
        r#"{"planId":"rp-20261117000000-0000000000000000"}"#,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{json}");
    assert_eq!(json["code"], REWIND_UNKNOWN_PLAN, "{json}");
}

/// Go `fileRevertCommit` (rewind.go:122-125): the two resolution names are
/// the whole accepted set; anything else is the bad value that names both,
/// and an absent one is Go's empty — the default, not a refusal.
#[tokio::test]
async fn file_revert_commit_validates_the_resolution_wording() {
    let fix = surface("n1-commit-resolution");
    for resolution in ["keepCurrent", "theirs", "\"keep_current\"x"] {
        let body = serde_json::json!({"planId": "rp-x", "resolution": resolution});
        let (status, json) = send(
            &fix.app,
            Method::POST,
            "/rt/r1/rewind/file/commit",
            &json_body(&body),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{resolution}: {json}");
        assert_eq!(json["code"], BAD_VALUE, "{resolution}: {json}");
        assert_eq!(
            json["params"]["field"], "resolution",
            "{resolution}: {json}"
        );
    }
    let (status, json) = send(
        &fix.app,
        Method::POST,
        "/rt/r1/rewind/file/commit",
        r#"{"planId":"rp-x","resolution":"keep_current"}"#,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{json}");
    assert_eq!(json["code"], REWIND_UNKNOWN_PLAN, "{json}");
}

/// All three verbs are POST-only on both mux faces; the fallback answers the
/// typed 405 envelope, not an axum default.
#[tokio::test]
async fn the_three_verbs_refuse_a_wrong_method_with_the_envelope() {
    let fix = surface("n1-wrong-method");
    for path in [
        "/rt/r1/resume",
        "/rt/r1/rewind/file/prepare",
        "/rt/r1/rewind/file/commit",
        "/resume",
        "/rewind/file/prepare",
        "/rewind/file/commit",
    ] {
        let (status, json) = send(&fix.app, Method::GET, path, "").await;
        assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED, "{path}: {json}");
        assert_eq!(json["code"], METHOD_NOT_ALLOWED, "{path}: {json}");
    }
}

/// Go `treeWrite` (hub_sync.go:85) switches on `/resume` and the exact
/// `/rewind` only: the swap re-reads the tree after a 204, the file-revert
/// pair never does — the verbs under `/rewind/` are not tree writes.
#[test]
fn resume_is_a_tree_write_and_the_file_revert_pair_is_not() {
    assert!(reasonix_serve::router::tree_write("/resume"));
    assert!(!reasonix_serve::router::tree_write("/rewind/file/prepare"));
    assert!(!reasonix_serve::router::tree_write("/rewind/file/commit"));
    assert!(!reasonix_serve::router::tree_write(
        "/rt/r1/rewind/file/commit"
    ));
}

/// `session_tail.go:18-21` decodes one field: a blank or unparseable body is the
/// missing field, never a copy of whatever happens to be open.
#[tokio::test]
async fn tail_refuses_a_blank_path_and_an_unparseable_body() {
    let fix = surface("n1-tail-blank");
    for body in [r#"{"path":""}"#, r#"{"path":"   "}"#, "{"] {
        let (status, json) = send(&fix.app, Method::POST, "/rt/r1/session/tail", body).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}: {json}");
        assert_eq!(json["code"], MISSING_FIELD, "{body}: {json}");
        assert_eq!(json["params"]["field"], "path", "{body}: {json}");
    }
}

/// The copy shares `sessionFileInDir` with the swap, so the same two identities
/// answer: an untranscript-like name is 400 `session.bad_path`, a real transcript
/// under another folder is 403 `session.outside`.
#[tokio::test]
async fn tail_refuses_a_path_it_may_not_read() {
    let fix = surface("n1-tail-names");
    let dir = fix.open.parent().expect("the open has a dir");
    let notes = dir.join("notes.txt");
    std::fs::write(&notes, "x").expect("seed a non-transcript");
    let body = serde_json::json!({ "path": notes.to_string_lossy() });
    let (status, json) = send(
        &fix.app,
        Method::POST,
        "/rt/r1/session/tail",
        &json_body(&body),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{json}");
    assert_eq!(json["code"], SESSION_BAD_PATH, "{json}");

    let elsewhere = fix.workspace.join("20261115-080000.000000000-there.jsonl");
    std::fs::write(&elsewhere, "{\"role\":\"user\",\"content\":\"there\"}\n").expect("seed");
    let body = serde_json::json!({ "path": elsewhere.to_string_lossy() });
    let (status, json) = send(
        &fix.app,
        Method::POST,
        "/rt/r1/session/tail",
        &json_body(&body),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{json}");
    assert_eq!(json["code"], SESSION_OUTSIDE, "{json}");
}

/// A transcript the list offered before the erase is `session.unknown`, not a fork
/// failure: the caller's next move is to re-list, not to retry.
#[tokio::test]
async fn tail_refuses_a_transcript_that_is_not_there() {
    let fix = surface("n1-tail-gone");
    let dir = fix.open.parent().expect("the open has a dir");
    let gone = dir.join("20261114-070000.000000000-erased.jsonl");
    let body = serde_json::json!({ "path": gone.to_string_lossy() });
    let (status, json) = send(
        &fix.app,
        Method::POST,
        "/rt/r1/session/tail",
        &json_body(&body),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{json}");
    assert_eq!(json["code"], SESSION_UNKNOWN, "{json}");
}

/// The verb gate is the route's, not the path validator's: a GET is the method
/// envelope before any body is read.
#[tokio::test]
async fn tail_refuses_the_wrong_verb_with_the_envelope() {
    let fix = surface("n1-tail-verb");
    let (status, json) = send(&fix.app, Method::GET, "/rt/r1/session/tail", "").await;
    assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED, "{json}");
    assert_eq!(json["code"], METHOD_NOT_ALLOWED, "{json}");
}

// ---------------------------------------------------------------------------
// /branch/at (Go routes.go:65, branch_at.go:18-49)
// ---------------------------------------------------------------------------

/// The codes are asserted as wire strings, not as `refuse::` names: the mount's
/// contract is what `port/sse.ts` and `i18n/kernel.ts` meet, and a rename of the
/// Rust constant must not retire the claim.
const BRANCH_TURN_RUNNING: &str = "conversation_branch.turn_running";
const BRANCH_UNAVAILABLE: &str = "conversation_branch.unavailable";

/// A runtime the hub adopted carries its write side itself, so the runtime face
/// has no controller to cut with — the same arm `command_routes` answers for its
/// siblings, and the same shape this file can reach.
struct HostRuntime;

impl reasonix_session::controller::Controller for HostRuntime {
    fn session_path(&self) -> String {
        String::new()
    }
    fn session_dir(&self) -> String {
        String::new()
    }
    fn workspace_root(&self) -> String {
        String::new()
    }
}

/// Go `branch_at.go:23-26`: a body that does not read, carries no turn, or names a
/// negative one shares the one missing-field refusal. The route requires the turn,
/// so it never reads an absent one as "cut at zero".
#[tokio::test]
async fn branch_at_refuses_a_body_that_names_no_turn() {
    let fix = surface("n1-branch-no-turn");
    for body in [
        r#"{"name":"x"}"#,
        r#"{"turn":null,"name":"x"}"#,
        "{",
        r#"{"turn":-1,"name":"x"}"#,
    ] {
        let (status, json) = send(&fix.app, Method::POST, "/rt/r1/branch/at", body).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}: {json}");
        assert_eq!(json["code"], MISSING_FIELD, "{body}: {json}");
        assert_eq!(json["params"]["field"], "turn", "{body}: {json}");
    }
}

/// The verb gate is the route's: a GET is the method envelope before any body is
/// read. Go registers `/branch/at` on the pane mux (routes.go:65) and the hub's
/// un-prefixed face dispatches to the current runtime, so both faces carry one verb.
#[tokio::test]
async fn branch_at_answers_the_same_way_on_both_faces() {
    let fix = surface("n1-branch-verb");
    let (status, json) = send(&fix.app, Method::GET, "/rt/r1/branch/at", "").await;
    assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED, "{json}");
    assert_eq!(json["code"], METHOD_NOT_ALLOWED, "{json}");
    let (pane_status, pane) = send(&fix.app, Method::POST, "/branch/at", r#"{"turn":0}"#).await;
    let (rt_status, runtime) =
        send(&fix.app, Method::POST, "/rt/r1/branch/at", r#"{"turn":0}"#).await;
    assert_eq!(
        pane_status, rt_status,
        "the pane face and the runtime face are one verb: {pane} vs {runtime}"
    );
    assert_eq!(pane_status, StatusCode::CONFLICT, "{pane}");
    assert_eq!(
        pane["code"], runtime["code"],
        "both faces carry the producer's own identity"
    );
    assert_eq!(pane["code"], BRANCH_UNAVAILABLE, "{pane}");
}

/// The unavailable arm reaches the wire through the mounted controller, and an
/// unanswered cut writes nothing: this runtime has a session folder and no
/// recorded boundary, so the refusal is the producer's, not a stub's.
#[tokio::test]
async fn branch_at_answers_the_producers_unavailable_refusal() {
    let fix = surface("n1-branch-unavailable");
    let dir = fix.open.parent().expect("the open has a dir");
    let before = std::fs::read_dir(dir).expect("session folder").count();
    let (status, json) = send(
        &fix.app,
        Method::POST,
        "/rt/r1/branch/at",
        r#"{"turn":0,"name":"side"}"#,
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{json}");
    assert_eq!(json["code"], BRANCH_UNAVAILABLE, "{json}");
    assert!(
        json["error"].as_str().is_some_and(|text| !text.is_empty()),
        "the refusal carries the sentence the shell falls back to: {json}"
    );
    assert_eq!(
        std::fs::read_dir(dir).expect("folder after").count(),
        before,
        "a refused cut left a transcript behind"
    );
}

/// A host-adopted runtime has no write side for the cut to run on: the refusal is
/// the family's, and it is not the producer's 409.
#[tokio::test]
async fn branch_at_refuses_a_runtime_the_hub_does_not_write() {
    let fix = surface("n1-branch-adopted");
    fix.hub
        .adopt(RuntimeId("r9".to_owned()), Arc::new(HostRuntime), None);
    let (status, json) = send(
        &fix.app,
        Method::POST,
        "/rt/r9/branch/at",
        r#"{"turn":0,"name":"x"}"#,
    )
    .await;
    assert_eq!(
        status,
        StatusCode::INTERNAL_SERVER_ERROR,
        "the un-bound write side answers the family's refusal: {json}"
    );
    assert!(
        json.get("code").is_none(),
        "the arm is the machine-absent shape its siblings share: {json}"
    );
}

/// The busy arm is the identity a frontend has to phrase most carefully, and it is
/// the producer's own: a session whose turn is running cannot be cut, so the two
/// 409s stay apart at the wire as they are in `BranchAtError`.
#[tokio::test]
async fn branch_at_keeps_the_running_turn_apart_from_the_unreachable_point() {
    let fix = surface("n1-branch-busy");
    let ctrl = controller(&fix);
    assert!(
        ctrl.try_admit(),
        "admission stands in for the turn Go's rotation gate holds"
    );
    let (status, json) = send(
        &fix.app,
        Method::POST,
        "/rt/r1/branch/at",
        r#"{"turn":0,"name":"side"}"#,
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{json}");
    assert_eq!(json["code"], BRANCH_TURN_RUNNING, "{json}");
}
