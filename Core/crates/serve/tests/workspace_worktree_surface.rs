//! The worktree surface through the production router (HOST-095): the switch,
//! the source read, and the preparation trio — answered at both runtime faces,
//! the bare face `route_default` serves and the `/rt/{id}/` prefix (Go
//! serve/workspace.go:70-142, workspace_source.go:24-41, workspace_prepare.go:36-166
//! over routes.go:112-115 and commit.go:25).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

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
    METHOD_NOT_ALLOWED, WORKSPACE_CHANGING_DISABLED, WORKSPACE_FOLDER_MISSING, WORKTREE_BUSY,
    WORKTREE_CANCELLED, WORKTREE_FAILED, WORKTREE_OPERATION_UNKNOWN, WORKTREE_REQUEST_INVALID,
    WORKTREE_SOURCE_MISSING, WORKTREE_STALE,
};
use reasonix_serve::router::{RouterConfig, build_router};
use reasonix_session::controller::Controller;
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
    Builder::new()
        .prefix(name)
        .tempdir_in(&base)
        .expect("create worktree surface temp dir")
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
    /// The folder the fixture runtime opened on, as the runtime names it.
    workspace: String,
    /// The managed worktree storage this binding isolates into.
    managed: String,
    _scratch: TempDir,
}

/// The window the desktop host opens for itself, on a project the caller chooses.
///
/// `project` is created when missing, and `repo` makes it a committed Git
/// repository so the isolation arms answer `available` rather than refusing.
/// `under_managed` places the project inside the binding's worktree storage.
fn surface_with(name: &str, grants: HostGrants, project: &str, repo: bool) -> Surface {
    surface_at(name, grants, project, repo, false)
}

fn surface_at(
    name: &str,
    grants: HostGrants,
    project: &str,
    repo: bool,
    under_managed: bool,
) -> Surface {
    let scratch = scratch(name);
    let home = scratch.path().join("home");
    std::fs::create_dir_all(&home).expect("create home");
    let state = scratch.path().join("state");
    std::fs::create_dir_all(&state).expect("create state");
    let bind = binding(&home);
    let managed = bind.delivery_worktree_dir().to_string_lossy().into_owned();
    let project_at = if under_managed {
        Path::new(&managed).join(project)
    } else {
        scratch.path().join(project)
    };
    let workspace = std::path::absolute(project_at)
        .expect("absolute workspace")
        .to_string_lossy()
        .into_owned();
    std::fs::create_dir_all(&workspace).expect("create workspace");
    if repo {
        init_repo(&workspace);
    }
    let hub = Arc::new(Hub::with_options(
        HubPaths {
            state_root: scratch.path().to_path_buf(),
        },
        HubOptions {
            spec: RuntimeSpec {
                model: "deepseek-chat".to_owned(),
                provider_posture: ProviderPosture::Unconfigured,
                workspace_root: workspace.clone(),
                ..RuntimeSpec::default()
            },
            kit: Arc::new(TestKit),
            extension_surfaces: None,
            legacy_migration: None,
            legacy_listings: None,
        },
    ));
    hub.open_runtime(OpenRuntimeRequest {
        root: workspace.clone(),
        ..OpenRuntimeRequest::default()
    })
    .expect("fixture open");
    assert!(
        hub.turn_controller(RuntimeId("r1".to_owned())).is_some(),
        "the fixture runtime must be the face the router serves"
    );
    Surface {
        app: build_router(
            Arc::clone(&hub),
            RouterConfig {
                token: "tkn".to_owned(),
                config_binding: Some(bind),
                grants,
                workspaces: Some(reasonix_serve::workspace_list::WorkspaceListContext {
                    state_root: state,
                    auto_workspace: scratch.path().join("auto"),
                    managed_root: PathBuf::from(&managed),
                    limit: 0,
                }),
                ..RouterConfig::default()
            },
        ),
        hub,
        workspace,
        managed,
        _scratch: scratch,
    }
}

fn window(name: &str) -> Surface {
    surface_with(name, HostGrants::default(), "project", false)
}

fn granted(name: &str) -> Surface {
    surface_with(
        name,
        HostGrants::default().allow_workspace_switch(),
        "project",
        false,
    )
}

/// A granted window whose project is a committed repository on `main`.
fn repository(name: &str) -> Option<Surface> {
    if !reasonix_platform::git::git_available() {
        eprintln!("skipping: git is not installed");
        return None;
    }
    Some(surface_with(
        name,
        HostGrants::default().allow_workspace_switch(),
        "project",
        true,
    ))
}

/// Every fixture path a route in this suite reads, on both faces: the bare face
/// `route_default` serves and the `/rt/{id}/` prefix the window uses.
fn faces(path: &str) -> [String; 2] {
    [path.to_owned(), format!("/rt/r1{path}")]
}

struct Answer {
    status: u16,
    json: Value,
}

async fn call(app: &Router, method: Method, path: &str, body: &str) -> Answer {
    let request = axum::extract::Request::builder()
        .method(method)
        .uri(path)
        .header(COOKIE, format!("{TOKEN_COOKIE}=tkn"))
        .header(CONTENT_TYPE, "application/json")
        .body(Body::from(body.to_owned()))
        .expect("static request");
    let response = app.clone().oneshot(request).await.expect("router call");
    let status = response.status().as_u16();
    let raw = axum::body::to_bytes(response.into_body(), 16 << 20)
        .await
        .expect("body reads");
    Answer {
        status,
        json: serde_json::from_slice(&raw).unwrap_or(Value::Null),
    }
}

async fn get(app: &Router, path: &str) -> Answer {
    call(app, Method::GET, path, "").await
}

async fn post(app: &Router, path: &str, body: &str) -> Answer {
    call(app, Method::POST, path, body).await
}

fn strings(args: &[&str]) -> Vec<String> {
    args.iter().map(|arg| (*arg).to_owned()).collect()
}

/// The fixture project as a repository with one commit on `main`, built through
/// the same hardened substrate the machine itself runs git through.
fn init_repo(dir: &str) {
    let extra = ["commit.gpgsign=false".to_owned()];
    let run = |args: &[&str]| {
        let argv = reasonix_platform::git::args(dir, &extra, &strings(args));
        let out = reasonix_platform::git::run_git(dir, &argv, &[], None)
            .unwrap_or_else(|err| panic!("git {args:?}: {err}"));
        assert!(
            out.ok(),
            "git {args:?}: {}",
            reasonix_platform::git::first_line(&out.stderr)
        );
    };
    run(&["init", "--quiet", "--initial-branch", "main"]);
    run(&["config", "user.name", "Reasonix Test"]);
    run(&["config", "user.email", "reasonix@example.invalid"]);
    run(&["config", "commit.gpgsign", "false"]);
    std::fs::write(Path::new(dir).join("README.md"), "base\n").expect("write README");
    run(&["add", "README.md"]);
    run(&["commit", "--quiet", "-m", "initial"]);
}

fn selection(root: &str, ref_: &str) -> Value {
    serde_json::json!({ "ref": ref_, "sourceRoot": root })
}

fn current_root(f: &Surface) -> String {
    f.hub
        .turn_controller(RuntimeId("r1".to_owned()))
        .expect("the runtime outlives its switch")
        .workspace_root()
}

/// Polls one operation until it reaches a phase nothing rewrites, the way the
/// setup flow reads it. Bounded: a preparation that never settles is a defect,
/// not a test to wait on.
async fn wait_terminal(f: &Surface, path: &str, id: &str) -> Answer {
    let url = format!("{path}/{id}");
    let mut last = Answer {
        status: 0,
        json: Value::Null,
    };
    for _ in 0..120 {
        last = get(&f.app, &url).await;
        let phase = last.json["phase"].as_str().unwrap_or_default();
        if matches!(phase, "ready" | "failed" | "cancelled" | "cleanup_failed") {
            return last;
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    panic!("operation {id} never settled: {}", last.json);
}

// ---------------------------------------------------------------------------
// POST /workspace (Go workspace.go:70-142).
// ---------------------------------------------------------------------------

#[tokio::test]
async fn the_switch_refuses_an_ungranted_window_from_both_faces() {
    let f = window("switch-ungranted");
    for face in faces("/workspace") {
        let answer = post(&f.app, &face, r#"{"path":"/somewhere"}"#).await;
        assert_eq!(answer.status, 403, "{face}: {}", answer.json);
        assert_eq!(
            answer.json["code"], WORKSPACE_CHANGING_DISABLED,
            "{face}: {}",
            answer.json
        );
    }
    assert_eq!(current_root(&f), f.workspace, "nothing moved");
}

#[tokio::test]
async fn a_stale_isolation_request_is_refused_by_name() {
    let f = granted("switch-stale");
    let other = std::path::absolute(f._scratch.path().join("elsewhere"))
        .expect("absolute")
        .to_string_lossy()
        .into_owned();
    // Go workspace.go:91: an isolation request that no longer describes this
    // session, in each of the three ways it can.
    let bodies = [
        // The isolate flag was dropped but the selection is still carried.
        serde_json::json!({"path": f.workspace, "worktree": selection(&f.workspace, "refs/heads/main")})
            .to_string(),
        // Isolate asks for a branch nobody declared.
        serde_json::json!({"path": f.workspace, "isolate": true, "worktree": selection(&f.workspace, "")})
            .to_string(),
        // The selection names another folder than the one the session runs on.
        serde_json::json!({"path": f.workspace, "isolate": true, "worktree": selection(&other, "refs/heads/main")})
            .to_string(),
    ];
    for body in bodies {
        let answer = post(&f.app, "/workspace", &body).await;
        assert_eq!(answer.status, 409, "{body}: {}", answer.json);
        assert_eq!(
            answer.json["code"], WORKTREE_STALE,
            "{body}: {}",
            answer.json
        );
    }
    assert_eq!(current_root(&f), f.workspace, "nothing moved");
}

#[tokio::test]
async fn a_switch_to_a_folder_that_is_not_there_is_refused_by_name() {
    let f = granted("switch-missing");
    let away = std::path::absolute(f._scratch.path().join("no-such-project"))
        .expect("absolute")
        .to_string_lossy()
        .into_owned();
    let answer = post(
        &f.app,
        "/workspace",
        &serde_json::json!({"path": away}).to_string(),
    )
    .await;
    assert_eq!(answer.status, 400, "{}", answer.json);
    assert_eq!(
        answer.json["code"], WORKSPACE_FOLDER_MISSING,
        "{}",
        answer.json
    );
    assert_eq!(current_root(&f), f.workspace, "nothing moved");
}

#[tokio::test]
async fn the_plain_switch_repoints_the_runtime_and_files_the_folder() {
    let f = granted("switch-plain");
    let target = f._scratch.path().join("other-project");
    std::fs::create_dir_all(&target).expect("create the target folder");
    let target = std::path::absolute(&target)
        .expect("absolute")
        .to_string_lossy()
        .into_owned();
    let answer = post(
        &f.app,
        "/workspace",
        &serde_json::json!({"path": target}).to_string(),
    )
    .await;
    assert_eq!(answer.status, 200, "{}", answer.json);
    assert_eq!(answer.json["workspaceRoot"], target, "{}", answer.json);
    // The save is rendered for the scope it writes: the same request's next read
    // answers the folder it moved to, on both faces.
    assert_eq!(current_root(&f), target, "the runtime moved");
    for face in faces("/workspaces") {
        let answer = get(&f.app, &face).await;
        assert_eq!(answer.status, 200, "{face}: {}", answer.json);
        assert_eq!(answer.json["current"], target, "{face}: {}", answer.json);
    }
    // And a second switch back through the same face answers the old folder.
    let back = post(
        &f.app,
        "/rt/r1/workspace",
        &serde_json::json!({"path": f.workspace}).to_string(),
    )
    .await;
    assert_eq!(back.status, 200, "{}", back.json);
    assert_eq!(current_root(&f), f.workspace, "the runtime moved back");
}

#[tokio::test]
async fn an_isolation_request_for_an_unknown_branch_is_refused_by_name() {
    let Some(f) = repository("switch-source-missing") else {
        return;
    };
    let body = serde_json::json!({
        "path": f.workspace,
        "isolate": true,
        "worktree": selection(&f.workspace, "refs/heads/never-named"),
    })
    .to_string();
    let answer = post(&f.app, "/workspace", &body).await;
    assert_eq!(answer.status, 409, "{}", answer.json);
    assert_eq!(
        answer.json["code"], WORKTREE_SOURCE_MISSING,
        "{}",
        answer.json
    );
    assert_eq!(current_root(&f), f.workspace, "nothing moved");
}

// ---------------------------------------------------------------------------
// GET /workspace/worktree-sources (Go workspace_source.go:24-41, commit.go:25).
// ---------------------------------------------------------------------------

#[tokio::test]
async fn the_source_read_reports_unavailable_instead_of_refusing() {
    let f = window("sources-ungranted");
    for face in faces("/workspace/worktree-sources") {
        let answer = get(&f.app, &face).await;
        assert_eq!(answer.status, 200, "{face}: {}", answer.json);
        assert_eq!(answer.json["available"], false, "{face}: {}", answer.json);
        assert_eq!(answer.json["sourceRoot"], f.workspace, "{face}");
        assert_eq!(answer.json["sources"], Value::Array(Vec::new()), "{face}");
    }
}

#[tokio::test]
async fn the_source_read_of_a_plain_folder_offers_nothing() {
    let f = granted("sources-plain");
    let answer = get(&f.app, "/workspace/worktree-sources").await;
    assert_eq!(answer.status, 200, "{}", answer.json);
    assert_eq!(answer.json["available"], false, "{}", answer.json);
    assert_eq!(answer.json["sources"], Value::Array(Vec::new()));
}

#[tokio::test]
async fn the_source_read_lists_the_branches_of_a_repository() {
    let Some(f) = repository("sources-repository") else {
        return;
    };
    for face in faces("/workspace/worktree-sources") {
        let answer = get(&f.app, &face).await;
        assert_eq!(answer.status, 200, "{face}: {}", answer.json);
        assert_eq!(answer.json["available"], true, "{face}: {}", answer.json);
        assert_eq!(answer.json["sourceRoot"], f.workspace, "{face}");
        let sources = answer.json["sources"].as_array().expect("{face}");
        let main = sources
            .iter()
            .find(|source| source["ref"] == "refs/heads/main")
            .unwrap_or_else(|| panic!("{face}: the branch list omits main: {}", answer.json));
        // `name` is deliberately not pinned: the platform read answers the full
        // refname where Go's double TrimPrefix yields the short branch name.
        // HOST-095 records that divergence as owed to the worktree machine.
        assert_eq!(main["remote"], false, "{face}");
        assert_eq!(main["current"], true, "{face}");
    }
}

#[tokio::test]
async fn a_workspace_inside_managed_storage_offers_no_isolation() {
    // Go workspace_source.go:25 keeps `IsManagedPath` ahead of both git reads:
    // a pane already running in a delivery worktree cannot isolate again.
    let f = surface_at(
        "sources-managed",
        HostGrants::default().allow_workspace_switch(),
        "isolated-project",
        true,
        true,
    );
    let answer = get(&f.app, "/workspace/worktree-sources").await;
    assert_eq!(answer.status, 200, "{}", answer.json);
    assert_eq!(answer.json["available"], false, "{}", answer.json);
    assert_eq!(answer.json["sourceRoot"], f.workspace);
    // The kernel's own containment predicate, not a re-derivation of it: the
    // project list reads the same folder as isolated.
    let list = get(&f.app, "/workspaces").await;
    assert_eq!(list.json["isolated"], true, "{}", list.json);
}

// ---------------------------------------------------------------------------
// The preparation trio (Go workspace_prepare.go:36-166, routes.go:113-115).
// ---------------------------------------------------------------------------

#[tokio::test]
async fn the_preparation_trio_refuses_an_ungranted_window_from_both_faces() {
    let f = window("prepare-ungranted");
    for face in faces("/workspace/prepare") {
        let body = format!(
            r#"{{"id":"op-1","selection":{}}}"#,
            selection(&f.workspace, "refs/heads/main")
        );
        let answer = post(&f.app, &face, &body).await;
        assert_eq!(answer.status, 403, "{face}: {}", answer.json);
        assert_eq!(
            answer.json["code"], WORKSPACE_CHANGING_DISABLED,
            "{face}: {}",
            answer.json
        );
        for (verb, path) in [
            (Method::GET, format!("{face}/op-1")),
            (Method::POST, format!("{face}/op-1/cancel")),
        ] {
            let answer = call(&f.app, verb.clone(), &path, "").await;
            assert_eq!(answer.status, 403, "{path}: {}", answer.json);
            assert_eq!(
                answer.json["code"], WORKSPACE_CHANGING_DISABLED,
                "{path}: {}",
                answer.json
            );
        }
    }
}

#[tokio::test]
async fn a_preparation_needs_an_id_and_a_selection() {
    let f = granted("prepare-invalid");
    let good = selection(&f.workspace, "refs/heads/main");
    let long_id = "x".repeat(81);
    let bodies = [
        // No id: nothing to reconcile later.
        serde_json::json!({"selection": good}).to_string(),
        // An id that names a path segment rather than an operation.
        serde_json::json!({"id": "op/1", "selection": good}).to_string(),
        serde_json::json!({"id": "op\\1", "selection": good}).to_string(),
        serde_json::json!({"id": "op1", "selection": {"ref": "", "sourceRoot": f.workspace}})
            .to_string(),
        serde_json::json!({"id": "op1", "selection": {"ref": "refs/heads/main", "sourceRoot": ""}})
            .to_string(),
        serde_json::json!({"id": long_id, "selection": good}).to_string(),
        serde_json::json!({"id": "op1"}).to_string(),
    ];
    for face in faces("/workspace/prepare") {
        for body in &bodies {
            let answer = post(&f.app, &face, body).await;
            assert_eq!(answer.status, 400, "{face} {body}: {}", answer.json);
            assert_eq!(
                answer.json["code"], WORKTREE_REQUEST_INVALID,
                "{face} {body}: {}",
                answer.json
            );
        }
        let answer = post(&f.app, &face, "not json at all").await;
        assert_eq!(answer.status, 400, "{face}: {}", answer.json);
    }
}

#[tokio::test]
async fn an_unnamed_operation_is_not_reconciled() {
    let f = granted("prepare-unknown");
    for face in faces("/workspace/prepare") {
        for (verb, path) in [
            (Method::GET, format!("{face}/never-started")),
            (Method::POST, format!("{face}/never-started/cancel")),
        ] {
            let answer = call(&f.app, verb.clone(), &path, "").await;
            assert_eq!(answer.status, 404, "{path}: {}", answer.json);
            assert_eq!(
                answer.json["code"], WORKTREE_OPERATION_UNKNOWN,
                "{path}: {}",
                answer.json
            );
            assert_eq!(current_root(&f), f.workspace, "{path} started nothing");
        }
    }
}

#[tokio::test]
async fn an_attempt_answers_its_own_status_and_replays_instead_of_restarting() {
    let Some(f) = repository("prepare-replay") else {
        return;
    };
    let read = "/workspace/prepare";
    let body = format!(
        r#"{{"id":"op-1","selection":{}}}"#,
        selection(&f.workspace, "refs/heads/main")
    );
    let started = post(&f.app, read, &body).await;
    assert_eq!(started.status, 200, "{}", started.json);
    assert_eq!(started.json["id"], "op-1");
    assert_eq!(started.json["ref"], "refs/heads/main");
    assert_eq!(started.json["sourceRoot"], f.workspace);
    let started_at = started.json["startedAt"].clone();
    assert!(started_at.is_number(), "{}", started.json);

    // The same id under the same selection is the same attempt, twice read.
    let again = post(&f.app, read, &body).await;
    assert_eq!(again.status, 200, "{}", again.json);
    assert_eq!(
        again.json["startedAt"], started_at,
        "a second attempt began"
    );

    // The same id under another selection is a client guessing at an id.
    let other = std::path::absolute(f._scratch.path().join("elsewhere"))
        .expect("absolute")
        .to_string_lossy()
        .into_owned();
    let clash = format!(
        r#"{{"id":"op-1","selection":{}}}"#,
        selection(&other, "refs/heads/main")
    );
    let answer = post(&f.app, read, &clash).await;
    assert_eq!(answer.status, 409, "{}", answer.json);
    assert_eq!(
        answer.json["code"], WORKTREE_REQUEST_INVALID,
        "{}",
        answer.json
    );

    // One attempt at a time per pane: a second id while the first runs conflicts.
    let second = format!(
        r#"{{"id":"op-2","selection":{}}}"#,
        selection(&f.workspace, "refs/heads/main")
    );
    let answer = post(&f.app, read, &second).await;
    assert_eq!(answer.status, 409, "{}", answer.json);
    assert_eq!(answer.json["code"], WORKTREE_BUSY, "{}", answer.json);
    assert_eq!(
        answer.json["error"],
        "reconcile the existing preparation before starting another",
    );

    let cancelled = post(&f.app, &format!("{read}/op-1/cancel"), "").await;
    assert_eq!(cancelled.status, 200, "{}", cancelled.json);
    wait_terminal(&f, read, "op-1").await;
}

#[tokio::test]
async fn a_preparation_reports_the_cause_it_stopped_on() {
    let f = granted("prepare-stale");
    let read = "/rt/r1/workspace/prepare";
    // The source the operation names is not the folder the session runs on, so
    // the outcome is the machine's own failure identity and never a publication.
    let other = std::path::absolute(f._scratch.path().join("elsewhere"))
        .expect("absolute")
        .to_string_lossy()
        .into_owned();
    let body = format!(
        r#"{{"id":"op-1","selection":{}}}"#,
        selection(&other, "refs/heads/main")
    );
    let started = post(&f.app, read, &body).await;
    assert_eq!(started.status, 200, "{}", started.json);
    let settled = wait_terminal(&f, read, "op-1").await;
    assert_eq!(settled.json["phase"], "failed", "{}", settled.json);
    assert_eq!(settled.json["code"], WORKTREE_FAILED, "{}", settled.json);
    assert_eq!(
        settled.json["detail"], "the source workspace or session has changed",
        "{}",
        settled.json
    );
    assert_eq!(
        current_root(&f),
        f.workspace,
        "a failed attempt moved nothing"
    );
    let leftovers = Path::new(&f.managed)
        .read_dir()
        .map(|entries| entries.count())
        .unwrap_or(0);
    assert_eq!(
        leftovers, 0,
        "a stale attempt left a directory in managed storage"
    );
}

#[tokio::test]
async fn a_cancelled_preparation_never_publishes() {
    let Some(f) = repository("prepare-cancel") else {
        return;
    };
    let read = "/workspace/prepare";
    let body = format!(
        r#"{{"id":"op-1","selection":{}}}"#,
        selection(&f.workspace, "refs/heads/main")
    );
    let started = post(&f.app, read, &body).await;
    assert_eq!(started.status, 200, "{}", started.json);

    let cancelled = post(&f.app, &format!("{read}/op-1/cancel"), "").await;
    assert_eq!(cancelled.status, 200, "{}", cancelled.json);
    // Go's `Cancel`: a live operation moves to the phase a reader sees while the
    // cleanup runs, and never to a terminal one it already answered with.
    assert!(
        matches!(
            cancelled.json["phase"].as_str().unwrap_or_default(),
            "cancelling" | "cancelled"
        ),
        "{}",
        cancelled.json
    );

    let settled = wait_terminal(&f, read, "op-1").await;
    assert_eq!(settled.json["phase"], "cancelled", "{}", settled.json);
    assert_eq!(settled.json["code"], WORKTREE_CANCELLED, "{}", settled.json);
    assert_eq!(
        current_root(&f),
        f.workspace,
        "a cancelled attempt moved nothing"
    );

    // A terminal operation answers the same status again and keeps it.
    let again = get(&f.app, &format!("{read}/op-1")).await;
    assert_eq!(again.status, 200, "{}", again.json);
    assert_eq!(again.json["phase"], "cancelled", "{}", again.json);
    let recalled = post(&f.app, &format!("{read}/op-1/cancel"), "").await;
    assert_eq!(recalled.json["phase"], "cancelled", "{}", recalled.json);
}

#[tokio::test]
async fn a_preparation_publishes_through_the_switch_and_repoints_the_runtime() {
    let Some(f) = repository("prepare-publish") else {
        return;
    };
    let read = "/workspace/prepare";
    let body = format!(
        r#"{{"id":"op-1","selection":{}}}"#,
        selection(&f.workspace, "refs/heads/main")
    );
    let started = post(&f.app, read, &body).await;
    assert_eq!(started.status, 200, "{}", started.json);

    let settled = wait_terminal(&f, read, "op-1").await;
    assert_eq!(settled.json["phase"], "ready", "{}", settled.json);
    let moved = settled.json["workspaceRoot"].as_str().unwrap_or_default();
    assert!(!moved.is_empty(), "ready names no folder: {}", settled.json);
    assert!(
        settled.json["branch"]
            .as_str()
            .unwrap_or_default()
            .starts_with("reasonix/delivery-"),
        "the published status names the branch it created: {}",
        settled.json
    );
    assert!(Path::new(moved).exists(), "{moved} was never created");

    // The two steps are one commit: the published status, the runtime the pane
    // addresses, and the project list all name the same folder.
    assert_eq!(
        current_root(&f),
        moved,
        "the runtime did not follow the commit"
    );
    for face in faces("/workspaces") {
        let answer = get(&f.app, &face).await;
        assert_eq!(answer.json["current"], moved, "{face}: {}", answer.json);
        assert_eq!(answer.json["isolated"], true, "{face}: {}", answer.json);
    }
    // And the isolated pane offers no further isolation, on either face.
    for face in faces("/workspace/worktree-sources") {
        let answer = get(&f.app, &face).await;
        assert_eq!(answer.status, 200, "{face}: {}", answer.json);
        assert_eq!(answer.json["sourceRoot"], moved, "{face}: {}", answer.json);
        assert_eq!(answer.json["available"], false, "{face}: {}", answer.json);
    }
}

// ---------------------------------------------------------------------------
// Method envelope and the busy identity (Go routes.go:112-115).
// ---------------------------------------------------------------------------

#[tokio::test]
async fn a_wrong_method_on_the_worktree_surface_answers_the_typed_405() {
    let f = granted("worktree-405");
    for (verb, path) in [
        (Method::GET, "/workspace".to_owned()),
        (Method::PUT, "/workspace".to_owned()),
        (Method::DELETE, "/workspace/prepare".to_owned()),
        (Method::POST, "/workspace/prepare/op-1".to_owned()),
        (Method::GET, "/workspace/prepare/op-1/cancel".to_owned()),
        (Method::POST, "/workspace/worktree-sources".to_owned()),
        (Method::GET, "/rt/r1/workspace".to_owned()),
        (
            Method::DELETE,
            "/rt/r1/workspace/worktree-sources".to_owned(),
        ),
    ] {
        let answer = call(&f.app, verb.clone(), &path, "").await;
        assert_eq!(answer.status, 405, "{verb} {path}: {}", answer.json);
        assert_eq!(
            answer.json["code"], METHOD_NOT_ALLOWED,
            "{verb} {path}: {}",
            answer.json
        );
    }
}
