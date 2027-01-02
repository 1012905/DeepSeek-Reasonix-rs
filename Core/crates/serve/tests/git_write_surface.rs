//! The bundle-1 git writes through the production router: `POST /changes/stage`,
//! `POST /changes/discard`, `GET`+`POST /git/push`, `GET /git/repos`,
//! `GET /workspace/git/log`, `POST /workspace/branch/switch` (Go
//! `serve/commit.go:15-26`, `serve/changes.go:85/:196`, `serve/branch.go:43`,
//! `serve/git_push.go:14-42`), answered at both runtime faces.
//!
//! Every refusal is asserted by its dotted code, never by the sentence beside it,
//! because the shell phrases the code and a reworded kernel must stay green.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::extract::Request;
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
use reasonix_serve::reach::mark_device_reach;
use reasonix_serve::refuse::{DEVICE_HOST_ONLY, METHOD_NOT_ALLOWED};
use reasonix_serve::router::{RouterConfig, build_router};
use reasonix_session::fanout::{BroadcasterHandle, Subscription, SubscriptionMode};
use reasonix_session::hub::{
    Hub, HubOptions, HubPaths, ProviderPosture, RuntimeKit, RuntimeKitFactory, RuntimeSpec,
};
use reasonix_session::model::{OpenRuntimeRequest, RuntimeId};
use serde_json::{Value, json};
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

/// Scratch outside every checkout: a folder under the worktree would be inside
/// this repository, and `Repo::open` resolves the enclosing work tree.
fn scratch(name: &str) -> TempDir {
    let base = std::env::temp_dir();
    std::fs::create_dir_all(&base).expect("create temp base");
    Builder::new()
        .prefix(name)
        .tempdir_in(&base)
        .expect("create git write surface temp dir")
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
    home: PathBuf,
    workspace: String,
    _scratch: TempDir,
}

/// One runtime opened on a fresh folder; a repository when `repo`, committed on
/// `main` with one tracked `README.md`.
fn surface(name: &str, repo: bool) -> Surface {
    let scratch = scratch(name);
    let home = scratch.path().join("home");
    std::fs::create_dir_all(&home).expect("create home");
    let workspace = std::path::absolute(scratch.path().join("project"))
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
                config_binding: Some(binding(&home)),
                grants: HostGrants::default(),
                ..RouterConfig::default()
            },
        ),
        home,
        workspace,
        _scratch: scratch,
    }
}

/// Go `serve/git_push.go:27/:40` refuses a push from a workspace the person has
/// not trusted; the grant record is the same one `/schedules` reads.
fn trust(f: &Surface) {
    let grant_home = binding(&f.home).dir(reasonix_config::RootId::Home);
    ProjectGrantStore::new(&grant_home)
        .set_trust(&f.workspace, reasonix_config::WorkspaceTrust::Trusted)
        .expect("trust the fixture workspace");
}

fn init_repo(dir: &str) {
    let extra = ["commit.gpgsign=false".to_owned()];
    git_run(
        dir,
        &extra,
        &["init", "--quiet", "--initial-branch", "main"],
    );
    git_run(dir, &extra, &["config", "user.name", "Reasonix Test"]);
    git_run(
        dir,
        &extra,
        &["config", "user.email", "reasonix@example.invalid"],
    );
    git_run(dir, &extra, &["config", "commit.gpgsign", "false"]);
    // A checkout restores the committed bytes, which an operator's global
    // core.autocrlf would otherwise rewrite: the asserted bytes are the blob's.
    git_run(dir, &extra, &["config", "core.autocrlf", "false"]);
    std::fs::write(Path::new(dir).join("README.md"), "base\n").expect("write README");
    git_run(dir, &extra, &["add", "README.md"]);
    git_run(dir, &extra, &["commit", "--quiet", "-m", "initial"]);
}

fn git_run(dir: &str, extra: &[String], args: &[&str]) -> reasonix_platform::git::Spawned {
    let argv = reasonix_platform::git::args(dir, extra, &strings(args));
    let out = reasonix_platform::git::run_git(dir, &argv, &[], None)
        .unwrap_or_else(|err| panic!("git {args:?}: {err}"));
    assert!(
        out.ok(),
        "git {args:?}: {}",
        reasonix_platform::git::first_line(&out.stderr)
    );
    out
}

fn strings(args: &[&str]) -> Vec<String> {
    args.iter().map(|arg| (*arg).to_owned()).collect()
}

fn head(f: &Surface) -> String {
    let extra: [String; 0] = [];
    let argv = reasonix_platform::git::args(&f.workspace, &extra, &strings(&["rev-parse", "HEAD"]));
    let out = reasonix_platform::git::run_git(&f.workspace, &argv, &[], None).expect("rev-parse");
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

/// Every path, on both faces: the bare one `route_default` serves and the
/// `/rt/{id}/` prefix the window uses. Reaching a route through the built router
/// on both faces is the mutation control — a registration that left the merged
/// family answers neither.
fn faces(path: &str) -> [String; 2] {
    [path.to_owned(), format!("/rt/r1{path}")]
}

async fn send(
    app: &Router,
    method: Method,
    path: &str,
    raw: &str,
    device: bool,
) -> (u16, Vec<u8>, Value) {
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
    let status = response.status().as_u16();
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .expect("body reads")
        .to_vec();
    let json = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    (status, bytes, json)
}

async fn get(app: &Router, path: &str) -> (u16, Value) {
    let (status, _, json) = send(app, Method::GET, path, "", false).await;
    (status, json)
}

async fn post(app: &Router, path: &str, body: Value) -> (u16, Value) {
    let (status, _, json) = send(app, Method::POST, path, &body.to_string(), false).await;
    (status, json)
}

/// The refusal's identity is the dotted code the shell already phrases.
fn code(json: &Value) -> &str {
    json["code"].as_str().unwrap_or_default()
}

/// Go `commit.go:60-76`: staging answers 204 and moves the index; `unstage` is
/// the same registration returning the change to the work tree, and `all` takes
/// every unstaged change at once.
#[tokio::test]
async fn staging_and_unstaging_move_the_index_on_both_faces() {
    if !reasonix_platform::git::git_available() {
        eprintln!("skipping: git is not installed");
        return;
    }
    let f = surface("tmpserve-gitwrite-stage", true);
    std::fs::write(Path::new(&f.workspace).join("notes.txt"), "created\n").expect("write note");
    std::fs::write(Path::new(&f.workspace).join("README.md"), "base\nchanged\n")
        .expect("rewrite README");
    for face in faces("/changes/stage") {
        let (status, json) = post(&f.app, &face, json!({ "paths": ["notes.txt"] })).await;
        assert_eq!(status, 204, "{face}: {json}");
    }
    let (status, json) = get(&f.app, "/changes").await;
    assert_eq!(status, 200, "{json}");
    let staged = json["changes"]
        .as_array()
        .expect("list")
        .iter()
        .find(|change| change["path"] == "notes.txt")
        .expect("the staged note is still listed");
    assert_eq!(staged["staged"], true, "{staged}");
    assert_eq!(staged["status"], "A", "{staged}");

    for face in faces("/changes/stage") {
        let (status, json) = post(
            &f.app,
            &face,
            json!({ "paths": ["notes.txt"], "unstage": true }),
        )
        .await;
        assert_eq!(status, 204, "{face}: {json}");
    }
    let (status, json) = get(&f.app, "/changes").await;
    assert_eq!(status, 200, "{json}");
    let unstaged = json["changes"]
        .as_array()
        .expect("list")
        .iter()
        .find(|change| change["path"] == "notes.txt")
        .expect("unstaging keeps the change listed");
    assert_eq!(unstaged["unstaged"], true, "{unstaged}");
    assert!(unstaged.get("staged").is_none(), "{unstaged}");

    let (status, json) = post(
        &f.app,
        "/changes/stage",
        json!({ "all": true, "paths": ["ignored-by-all"] }),
    )
    .await;
    assert_eq!(status, 204, "{json}");
    let (status, json) = get(&f.app, "/changes").await;
    assert_eq!(status, 200, "{json}");
    for change in json["changes"].as_array().expect("list") {
        assert_eq!(change["staged"], true, "all staged every change: {change}");
    }
}

/// Go gives each write family its own bad-body identity (`stage.bad_request`,
/// `discard.bad_request`, `push.bad_request`, `branch.bad_request`), because a
/// reader is told different things about a malformed stage than a malformed push.
#[tokio::test]
async fn a_write_body_that_is_not_json_names_its_own_family() {
    let f = surface("tmpserve-gitwrite-body", true);
    for (path, want) in [
        ("/changes/stage", "stage.bad_request"),
        ("/changes/discard", "discard.bad_request"),
        ("/git/push", "push.bad_request"),
        ("/workspace/branch/switch", "branch.bad_request"),
    ] {
        for face in faces(path) {
            let (status, json) = post_raw(&f.app, &face, "{ not json").await;
            assert_eq!(status, 400, "{face}: {json}");
            assert_eq!(code(&json), want, "{face}: {json}");
        }
    }
    // An empty body is the same refusal: nothing was decoded, so nothing ran.
    for (path, want) in [
        ("/changes/stage", "stage.bad_request"),
        ("/workspace/branch/switch", "branch.bad_request"),
    ] {
        let (status, json) = post_raw(&f.app, path, "").await;
        assert_eq!(status, 400, "{path}: {json}");
        assert_eq!(code(&json), want, "{path}: {json}");
    }
}

async fn post_raw(app: &Router, path: &str, raw: &str) -> (u16, Value) {
    let (status, _, json) = send(app, Method::POST, path, raw, false).await;
    (status, json)
}

/// Go `changes.go:93-116` + `commit.go:119-148`: a discard puts one tracked file
/// back as the last commit has it, and what it cannot put back carries its own
/// code — an untracked file has nothing to go back to.
#[tokio::test]
async fn discard_returns_one_file_and_refuses_what_it_cannot() {
    if !reasonix_platform::git::git_available() {
        eprintln!("skipping: git is not installed");
        return;
    }
    let f = surface("tmpserve-gitwrite-discard", true);
    std::fs::write(Path::new(&f.workspace).join("scratch.txt"), "new\n").expect("write scratch");
    for face in faces("/changes/discard") {
        // Each face starts from a dirty file: after the first put the committed
        // bytes back, the second has nothing to discard and would say so.
        std::fs::write(Path::new(&f.workspace).join("README.md"), "garbage\n")
            .expect("rewrite README");
        let (status, json) = post(&f.app, &face, json!({ "path": "README.md" })).await;
        assert_eq!(status, 204, "{face}: {json}");
    }
    assert_eq!(
        std::fs::read_to_string(Path::new(&f.workspace).join("README.md")).expect("read README"),
        "base\n",
        "the discard put the committed bytes back"
    );

    for (path, want, status) in [
        (
            json!({ "path": "scratch.txt" }),
            "discard.not_discardable",
            409u16,
        ),
        (
            json!({ "path": "missing.txt" }),
            "discard.unknown_path",
            400,
        ),
        (json!({ "path": "../outside" }), "discard.unknown_path", 400),
        (json!({}), "discard.unknown_path", 400),
    ] {
        let (got, json) = post(&f.app, "/changes/discard", path.clone()).await;
        assert_eq!(got, status, "{path}: {json}");
        assert_eq!(code(&json), want, "{path}: {json}");
    }
}

/// Go `commit.go:37/:67/:123` and `git_push.go:57`: an unlisted `repo` name is
/// refused with `git.repo_unknown` before the write runs, so a name is never a
/// probe for a folder outside the workspace.
#[tokio::test]
async fn an_unlisted_repository_name_refuses_before_any_write_runs() {
    if !reasonix_platform::git::git_available() {
        eprintln!("skipping: git is not installed");
        return;
    }
    let f = surface("tmpserve-gitwrite-repo", true);
    std::fs::write(Path::new(&f.workspace).join("README.md"), "base\nchanged\n")
        .expect("rewrite README");
    trust(&f);
    for (path, body) in [
        (
            "/changes/stage",
            json!({ "repo": "nowhere", "paths": ["README.md"] }),
        ),
        (
            "/changes/discard",
            json!({ "repo": "nowhere", "path": "README.md" }),
        ),
        ("/git/push", json!({ "repo": "nowhere", "plan": {} })),
    ] {
        for face in faces(path) {
            let (status, json) = post(&f.app, &face, body.clone()).await;
            assert_eq!(status, 404, "{face}: {json}");
            assert_eq!(code(&json), "git.repo_unknown", "{face}: {json}");
        }
    }
    let (status, json) = get(&f.app, "/git/push?repo=nowhere").await;
    assert_eq!(status, 404, "{json}");
    assert_eq!(code(&json), "git.repo_unknown", "{json}");
    let (status, json) = get(&f.app, "/workspace/git/log?repo=nowhere").await;
    assert_eq!(status, 404, "{json}");
    assert_eq!(code(&json), "git.repo_unknown", "{json}");
    for face in faces("/commit/propose?repo=nowhere") {
        let (status, json) = post(&f.app, &face, json!({})).await;
        assert_eq!(status, 404, "{face}: {json}");
        assert_eq!(code(&json), "git.repo_unknown", "{face}: {json}");
    }
    // The workspace's own repository is untouched by the refused writes.
    let (status, json) = get(&f.app, "/changes").await;
    assert_eq!(status, 200, "{json}");
    assert_eq!(
        json["changes"]
            .as_array()
            .expect("list")
            .iter()
            .filter(|change| change["path"] == "README.md" && change["staged"] == true)
            .count(),
        0,
        "nothing staged through a refused name: {json}"
    );
}

/// Go `commit.go:120`, `git_push.go:15/:29`: the destroy-and-send arms are the
/// ones a paired device never reaches. Staging and the branch switch are not in
/// that table, so they answer their own codes instead.
#[tokio::test]
async fn a_paired_device_never_reaches_a_git_write() {
    let f = surface("tmpserve-gitwrite-device", true);
    for (method, path) in [
        (Method::GET, "/rt/r1/git/push"),
        (Method::POST, "/rt/r1/git/push"),
        (Method::POST, "/rt/r1/changes/discard"),
    ] {
        let (status, _, json) = send(&f.app, method.clone(), path, "{}", true).await;
        assert_eq!(status, 404, "{method} {path}: {json}");
        assert_eq!(code(&json), DEVICE_HOST_ONLY, "{method} {path}: {json}");
    }
    // The same workspace's window-side writes are unaffected by the gate.
    let (status, json) = post(&f.app, "/changes/stage", json!({ "paths": [] })).await;
    assert_ne!(code(&json), DEVICE_HOST_ONLY, "{status} {json}");
}

/// Go `git_push.go:56` answers the trust refusal before any other arm, and
/// before the repository is even resolved.
#[tokio::test]
async fn the_push_verbs_refuse_an_untrusted_workspace() {
    let f = surface("tmpserve-gitwrite-untrusted", true);
    for face in faces("/git/push") {
        let (status, json) = get(&f.app, &face).await;
        assert_eq!(status, 403, "{face}: {json}");
        assert_eq!(code(&json), "push.workspace_untrusted", "{face}: {json}");
    }
    for face in faces("/git/push") {
        let (status, json) = post(&f.app, &face, json!({ "plan": {} })).await;
        assert_eq!(status, 403, "{face}: {json}");
        assert_eq!(code(&json), "push.workspace_untrusted", "{face}: {json}");
    }
}

/// Go `git_push.go:14-25` writes the plan; `:63-77` names why nothing was sent.
/// A stale plan is `push.plan_changed`, not a silent re-read of the live one.
#[tokio::test]
async fn the_push_preview_names_the_plan_and_the_send_refuses_a_moved_one() {
    if !reasonix_platform::git::git_available() {
        eprintln!("skipping: git is not installed");
        return;
    }
    let f = surface("tmpserve-gitwrite-push", true);
    let extra: [String; 0] = [];
    git_run(
        &f.workspace,
        &extra,
        &["remote", "add", "origin", "https://example.invalid/o/r.git"],
    );
    git_run(
        &f.workspace,
        &extra,
        &["config", "branch.main.remote", "origin"],
    );
    git_run(
        &f.workspace,
        &extra,
        &["config", "branch.main.merge", "refs/heads/main"],
    );
    trust(&f);
    let (status, json) = get(&f.app, "/git/push").await;
    assert_eq!(status, 200, "{json}");
    assert_eq!(json["remote"], "origin", "{json}");
    assert_eq!(json["branch"], "main", "{json}");
    assert_eq!(json["upstreamBranch"], "main", "{json}");
    assert_eq!(json["scheme"], "https", "{json}");
    assert_eq!(json["host"], "example.invalid", "{json}");
    assert_eq!(json["url"], "https://example.invalid/o/r.git", "{json}");
    assert_eq!(json["head"], head(&f), "{json}");
    assert_eq!(json["ahead"], 1, "{json}");
    assert_eq!(json["behind"], 0, "{json}");

    let mut stale = json.clone();
    stale["head"] = json!("0000000000000000000000000000000000000000");
    for face in faces("/git/push") {
        let (status, body) = post(&f.app, &face, json!({ "plan": stale })).await;
        assert_eq!(status, 409, "{face}: {body}");
        assert_eq!(code(&body), "push.plan_changed", "{face}: {body}");
    }

    // A branch with no upstream has no plan to confirm, on either verb.
    let bare = surface("tmpserve-gitwrite-push-bare", true);
    trust(&bare);
    for face in faces("/git/push") {
        let (status, json) = get(&bare.app, &face).await;
        assert_eq!(status, 409, "{face}: {json}");
        assert_eq!(code(&json), "push.no_upstream", "{face}: {json}");
    }
    let (status, json) = post(&bare.app, "/git/push", json!({ "plan": {} })).await;
    assert_eq!(status, 409, "{json}");
    assert_eq!(code(&json), "push.no_upstream", "{json}");

    // A remote whose transport no push may use is refused before anything runs.
    let helper = surface("tmpserve-gitwrite-push-helper", true);
    git_run(
        &helper.workspace,
        &extra,
        &["remote", "add", "origin", "fd::3"],
    );
    git_run(
        &helper.workspace,
        &extra,
        &["config", "branch.main.remote", "origin"],
    );
    git_run(
        &helper.workspace,
        &extra,
        &["config", "branch.main.merge", "refs/heads/main"],
    );
    trust(&helper);
    let (status, json) = get(&helper.app, "/git/push").await;
    assert_eq!(status, 403, "{json}");
    assert_eq!(code(&json), "push.protocol_not_allowed", "{json}");
}

/// A detached HEAD has no branch to name in a plan (Go `push.detached_head`),
/// and a folder that is no repository is `commit.no_repository` on every write
/// arm that needs one (Go `git_push.go:59`, `commit.go:73/:92/:136`).
#[tokio::test]
async fn a_detached_head_and_a_plain_folder_each_name_themselves() {
    if !reasonix_platform::git::git_available() {
        eprintln!("skipping: git is not installed");
        return;
    }
    let f = surface("tmpserve-gitwrite-detached", true);
    let extra: [String; 0] = [];
    git_run(
        &f.workspace,
        &extra,
        &["remote", "add", "origin", "https://example.invalid/o/r.git"],
    );
    git_run(&f.workspace, &extra, &["checkout", "--detach", "HEAD"]);
    trust(&f);
    let (status, json) = get(&f.app, "/git/push").await;
    assert_eq!(status, 409, "{json}");
    assert_eq!(code(&json), "push.detached_head", "{json}");

    let plain = surface("tmpserve-gitwrite-plain", false);
    trust(&plain);
    for face in faces("/git/push") {
        let (status, json) = get(&plain.app, &face).await;
        assert_eq!(status, 409, "{face}: {json}");
        assert_eq!(code(&json), "commit.no_repository", "{face}: {json}");
    }
    let (status, json) = post(
        &plain.app,
        "/workspace/branch/switch",
        json!({ "name": "main" }),
    )
    .await;
    assert_eq!(status, 409, "{json}");
    assert_eq!(code(&json), "branch.no_repository", "{json}");
    for path in ["/changes/stage", "/changes/discard", "/commit"] {
        let body = if path.ends_with("stage") {
            json!({ "paths": ["README.md"] })
        } else if path.ends_with("discard") {
            json!({ "path": "README.md" })
        } else {
            json!({ "message": "note", "fingerprint": "fp" })
        };
        for face in faces(path) {
            let (status, json) = post(&plain.app, &face, body.clone()).await;
            assert_eq!(status, 409, "{face} {body}: {json}");
            assert_eq!(code(&json), "commit.no_repository", "{face}: {json}");
        }
    }
    let (status, json) = get(&plain.app, "/workspace/git/log").await;
    assert_eq!(status, 200, "{json}");
    assert_eq!(json["repo"], false, "{json}");
    assert_eq!(json["commits"].as_array().expect("list").len(), 0, "{json}");
    for face in faces("/commit/propose") {
        let (status, json) = post(&plain.app, &face, json!({})).await;
        assert_eq!(status, 409, "{face}: {json}");
        assert_eq!(code(&json), "commit.no_repository", "{face}: {json}");
    }
}

/// Go `changes.go:85-107`: a limit that is not a positive number is refused with
/// `request.bad_value` before any git runs, the default page is 100, and the
/// page itself says whether the history goes on.
#[tokio::test]
async fn the_history_page_answers_the_log_and_bounds_its_limit() {
    if !reasonix_platform::git::git_available() {
        eprintln!("skipping: git is not installed");
        return;
    }
    let f = surface("tmpserve-gitwrite-log", true);
    let extra: [String; 0] = [];
    for i in 0..3 {
        std::fs::write(
            Path::new(&f.workspace).join(format!("f{i}.md")),
            format!("commit {i}\n"),
        )
        .expect("write file");
        git_run(&f.workspace, &extra, &["add", "."]);
        git_run(
            &f.workspace,
            &extra,
            &["commit", "--quiet", "-m", &format!("step {i}")],
        );
    }
    for face in faces("/workspace/git/log") {
        let (status, json) = get(&f.app, &face).await;
        assert_eq!(status, 200, "{face}: {json}");
        assert_eq!(json["repo"], true, "{face}: {json}");
        assert_eq!(json["truncated"], false, "{face}: {json}");
        let commits = json["commits"].as_array().expect("list");
        assert_eq!(
            commits.len(),
            4,
            "three steps and the initial commit: {json}"
        );
        assert_eq!(commits[0]["subject"], "step 2", "{json}");
        assert_eq!(
            commits[0]["refs"].as_array().expect("refs").len(),
            1,
            "{json}"
        );
        assert!(
            commits[0]["id"]
                .as_str()
                .is_some_and(|id| id.len() >= 7 && id.chars().all(|c| c.is_ascii_hexdigit())),
            "the page carries a full-ish object id: {json}"
        );
        assert_ne!(commits[0]["id"], commits[3]["id"], "{json}");
        assert_eq!(commits[3]["subject"], "initial", "{json}");
        assert!(
            commits[3]["parents"]
                .as_array()
                .expect("parents")
                .is_empty(),
            "{json}"
        );
    }
    let (status, json) = get(&f.app, "/workspace/git/log?limit=2").await;
    assert_eq!(status, 200, "{json}");
    assert_eq!(json["commits"].as_array().expect("list").len(), 2, "{json}");
    assert_eq!(json["truncated"], true, "a bound page says so: {json}");
    for raw in ["0", "-3", "abc", "1_000"] {
        let (status, json) = get(&f.app, &format!("/workspace/git/log?limit={raw}")).await;
        assert_eq!(status, 400, "limit {raw}: {json}");
        assert_eq!(code(&json), "request.bad_value", "limit {raw}: {json}");
    }
    // One commit past the bound still answers a page, not an error.
    let (status, json) = get(&f.app, "/workspace/git/log?limit=999999").await;
    assert_eq!(status, 200, "{json}");
    assert_eq!(json["commits"].as_array().expect("list").len(), 4, "{json}");
}

/// Go `changes.go:178-219`: the listing carries each repository's folder below
/// the workspace and its identity, and an empty listing is an empty list.
#[tokio::test]
async fn the_repository_listing_names_each_repository_of_the_workspace() {
    if !reasonix_platform::git::git_available() {
        eprintln!("skipping: git is not installed");
        return;
    }
    let f = surface("tmpserve-gitwrite-repos", false);
    let nested = Path::new(&f.workspace).join("api");
    std::fs::create_dir_all(&nested).expect("create nested");
    let nested_text = nested.to_string_lossy().into_owned();
    init_repo(&nested_text);
    for face in faces("/git/repos") {
        let (status, json) = get(&f.app, &face).await;
        assert_eq!(status, 200, "{face}: {json}");
        assert_eq!(json["truncated"], false, "{face}: {json}");
        let rows = json["repos"].as_array().expect("list");
        assert_eq!(rows.len(), 1, "{json}");
        assert_eq!(rows[0]["dir"], "api", "{json}");
        assert_eq!(rows[0]["name"], "api", "{json}");
        assert_eq!(rows[0]["branch"], "main", "{json}");
        assert_eq!(rows[0]["detached"], false, "{json}");
    }
    let plain = surface("tmpserve-gitwrite-repos-plain", false);
    let (status, json) = get(&plain.app, "/git/repos").await;
    assert_eq!(status, 200, "{json}");
    assert_eq!(
        json["repos"].as_array().expect("a list, not a null").len(),
        0,
        "{json}"
    );
    let own = surface("tmpserve-gitwrite-repos-own", true);
    let (status, json) = get(&own.app, "/git/repos").await;
    assert_eq!(status, 200, "{json}");
    let rows = json["repos"].as_array().expect("list");
    assert_eq!(rows.len(), 1, "{json}");
    assert_eq!(
        rows[0]["dir"], "",
        "the workspace itself lists as empty: {json}"
    );
    assert_eq!(rows[0]["name"], "project", "{json}");
}

/// Go `branch.go:43-60`: the switch answers the work tree's identity as it now
/// stands, so the caller that asked updates its branch reading from one round
/// trip. It moves the workspace's own repository, never a `repo=` one.
#[tokio::test]
async fn switching_a_branch_moves_the_work_tree_and_answers_the_identity() {
    if !reasonix_platform::git::git_available() {
        eprintln!("skipping: git is not installed");
        return;
    }
    let f = surface("tmpserve-gitwrite-switch", true);
    let extra: [String; 0] = [];
    git_run(&f.workspace, &extra, &["branch", "other"]);
    for face in faces("/workspace/branch/switch") {
        let (status, json) = post(&f.app, &face, json!({ "name": "other" })).await;
        assert_eq!(status, 200, "{face}: {json}");
        assert_eq!(json["repo"], true, "{face}: {json}");
        assert_eq!(json["branch"], "other", "{face}: {json}");
        assert_eq!(json["detached"], false, "{face}: {json}");
        assert_eq!(json["name"], "project", "{face}: {json}");
        assert!(
            json.get("absent").is_none(),
            "a repository says no cause: {json}"
        );
    }
    let (status, json) = get(&f.app, "/workspace/git").await;
    assert_eq!(status, 200, "{json}");
    assert_eq!(json["branch"], "other", "the tree moved: {json}");
    let (status, json) = get(&f.app, "/workspace/branches").await;
    assert_eq!(status, 200, "{json}");
    let currents = json["branches"]
        .as_array()
        .expect("list")
        .iter()
        .filter(|branch| branch["current"] == true)
        .count();
    assert_eq!(currents, 1, "one branch is current: {json}");
}

/// Go `branch.go:64-83` keeps the switch refusals apart: a name no branch
/// answers to is a bad request or a 404, and a tree that would lose work is a
/// conflict the shell says differently from either.
#[tokio::test]
async fn a_branch_that_cannot_be_checked_out_carries_its_own_code() {
    if !reasonix_platform::git::git_available() {
        eprintln!("skipping: git is not installed");
        return;
    }
    let f = surface("tmpserve-gitwrite-branch", true);
    let extra: [String; 0] = [];
    git_run(&f.workspace, &extra, &["branch", "other"]);
    for (body, want, status) in [
        (
            json!({ "name": "no-such-branch" }),
            "branch.unknown",
            409u16,
        ),
        (json!({ "name": "bad name" }), "branch.bad_name", 400),
        (json!({ "name": "" }), "branch.bad_name", 400),
        (json!({ "name": "-x" }), "branch.bad_name", 400),
        (json!({}), "branch.bad_name", 400),
    ] {
        let (got, json) = post(&f.app, "/workspace/branch/switch", body.clone()).await;
        assert_eq!(got, status, "{body}: {json}");
        assert_eq!(code(&json), want, "{body}: {json}");
    }
    let (status, json) = post(
        &f.app,
        "/workspace/branch/switch",
        json!({ "name": "bad name" }),
    )
    .await;
    assert_eq!(status, 400, "{json}");
    assert_eq!(json["params"]["name"], "bad name", "{json}");
    let (status, json) = get(&f.app, "/workspace/git").await;
    assert_eq!(status, 200, "{json}");
    assert_eq!(json["branch"], "main", "a refused switch left HEAD: {json}");

    // A branch another linked worktree holds is `branch.in_use`, because the
    // caller has to stop that worktree rather than retry here.
    let aside = Path::new(&f.workspace)
        .parent()
        .expect("scratch")
        .join("wt");
    let aside_text = std::path::absolute(&aside)
        .expect("absolute aside")
        .to_string_lossy()
        .into_owned();
    git_run(
        &f.workspace,
        &extra,
        &["worktree", "add", "--quiet", &aside_text, "other"],
    );
    let (status, json) = post(
        &f.app,
        "/workspace/branch/switch",
        json!({ "name": "other" }),
    )
    .await;
    assert_eq!(status, 409, "{json}");
    assert_eq!(code(&json), "branch.in_use", "{json}");
    let (status, json) = get(&f.app, "/workspace/git").await;
    assert_eq!(status, 200, "{json}");
    assert_eq!(
        json["branch"], "main",
        "the linked worktree that holds the branch refused the switch: {json}"
    );
}

/// A modified tracked file whose content differs in the target branch would be
/// overwritten, so the switch refuses it as a conflict (Go `branch.local_changes`).
#[tokio::test]
async fn a_switch_that_would_overwrite_work_is_a_conflict() {
    if !reasonix_platform::git::git_available() {
        eprintln!("skipping: git is not installed");
        return;
    }
    let f = surface("tmpserve-gitwrite-dirty", true);
    let extra: [String; 0] = [];
    git_run(&f.workspace, &extra, &["checkout", "-b", "other"]);
    std::fs::write(Path::new(&f.workspace).join("README.md"), "other\n").expect("write other");
    git_run(
        &f.workspace,
        &extra,
        &["commit", "--quiet", "-am", "other reads"],
    );
    git_run(&f.workspace, &extra, &["checkout", "main"]);
    std::fs::write(Path::new(&f.workspace).join("README.md"), "local\n").expect("write local");
    let (status, json) = post(
        &f.app,
        "/workspace/branch/switch",
        json!({ "name": "other" }),
    )
    .await;
    assert_eq!(status, 409, "{json}");
    assert_eq!(code(&json), "branch.local_changes", "{json}");
    assert_eq!(
        std::fs::read_to_string(Path::new(&f.workspace).join("README.md")).expect("read README"),
        "local\n",
        "a refused switch keeps the work"
    );
}

/// The eight are new registrations on a family of GETs: a wrong verb answers the
/// frozen 405 envelope, and the two push verbs keep their own.
#[tokio::test]
async fn a_wrong_verb_answers_the_typed_envelope_on_the_new_routes() {
    let f = surface("tmpserve-gitwrite-verb", false);
    for path in [
        "/changes/stage",
        "/changes/discard",
        "/workspace/branch/switch",
        "/commit/propose",
        "/commit",
    ] {
        for face in faces(path) {
            let (status, json) = get(&f.app, &face).await;
            assert_eq!(status, 405, "{face}: {json}");
            assert_eq!(code(&json), METHOD_NOT_ALLOWED, "{face}: {json}");
        }
    }
    for path in ["/git/repos", "/workspace/git/log"] {
        for face in faces(path) {
            let (status, json) = post(&f.app, &face, json!({})).await;
            assert_eq!(status, 405, "{face}: {json}");
            assert_eq!(code(&json), METHOD_NOT_ALLOWED, "{face}: {json}");
        }
    }
    // `POST /git/push` is the send arm, so only a third verb is wrong there.
    for face in faces("/git/push") {
        let (status, _, json) = send(&f.app, Method::DELETE, &face, "", false).await;
        assert_eq!(status, 405, "{face}: {json}");
        assert_eq!(code(&json), METHOD_NOT_ALLOWED, "{face}: {json}");
    }
}

/// `POST /commit/propose` (Go `commit.go:35-43` over `refuseCommit:85-115`): the
/// staged set is the answer, and the absent drafter is reported rather than hidden
/// — `draftFailure: "no_model"` beside a real file list. A clean index is the 409
/// instead of an empty proposal, and the body never decides either.
#[tokio::test]
async fn a_proposal_reads_the_index_and_names_why_no_message_came() {
    if !reasonix_platform::git::git_available() {
        eprintln!("skipping: git is not installed");
        return;
    }
    let f = surface("tmpserve-gitwrite-propose", true);
    let before = head(&f);
    for face in faces("/commit/propose") {
        let (status, json) = post(&f.app, &face, json!({})).await;
        assert_eq!(status, 409, "{face}: {json}");
        assert_eq!(code(&json), "commit.nothing_staged", "{face}: {json}");
    }
    std::fs::write(Path::new(&f.workspace).join("notes.txt"), "created\n").expect("write note");
    let (status, json) = post(&f.app, "/changes/stage", json!({ "paths": ["notes.txt"] })).await;
    assert_eq!(status, 204, "{json}");
    for face in faces("/commit/propose") {
        let (status, _, json) = send(&f.app, Method::POST, &face, "not json", false).await;
        assert_eq!(status, 200, "{face}: {json}");
        assert_eq!(json["message"], "", "{json}");
        assert_eq!(json["draftFailure"], "no_model", "{json}");
        assert_eq!(json["files"][0]["path"], "notes.txt", "{json}");
        assert_eq!(json["files"][0]["status"], "A", "{json}");
        assert_eq!(json["truncated"], false, "{json}");
        assert_eq!(json["contentSecrets"], false, "{json}");
        assert!(
            json["fingerprint"].as_str().is_some_and(|v| !v.is_empty()),
            "{json}"
        );
    }
    assert_eq!(head(&f), before, "a proposal commits nothing");
}

/// `POST /commit` (Go `commit.go:45-58` over `refuseCommit:85-115`): the message
/// arms answer before the index is read, the confirmation is re-read rather than
/// trusted, and the hash in the body is the ref git holds once the write lands.
#[tokio::test]
async fn a_confirmed_commit_answers_every_arm_and_moves_the_ref() {
    if !reasonix_platform::git::git_available() {
        eprintln!("skipping: git is not installed");
        return;
    }
    let bound = reasonix_platform::git::gitcommit::MAX_MESSAGE_BYTES;
    let f = surface("tmpserve-gitwrite-commit", true);
    let opened = head(&f);
    for face in faces("/commit") {
        let (status, json) = post_raw(&f.app, &face, "not json").await;
        assert_eq!(status, 400, "{face}: {json}");
        assert_eq!(code(&json), "commit.bad_request", "{face}: {json}");
    }
    let (status, json) = post(
        &f.app,
        "/commit",
        json!({ "repo": "elsewhere", "message": "note", "fingerprint": "fp" }),
    )
    .await;
    assert_eq!(status, 404, "{json}");
    assert_eq!(code(&json), "git.repo_unknown", "{json}");
    // Go bounds the body at twice the message bound, so an oversized read never
    // reaches git and answers the decode arm rather than the 413.
    let (status, json) = post(
        &f.app,
        "/commit",
        json!({ "message": "a".repeat(2 * bound + 16), "fingerprint": "fp" }),
    )
    .await;
    assert_eq!(status, 400, "{json}");
    assert_eq!(code(&json), "commit.bad_request", "{json}");
    for (message, want) in [
        ("   ", "commit.empty_message"),
        ("keep\u{200e}this", "commit.message_invalid"),
    ] {
        for face in faces("/commit") {
            let (status, json) = post(
                &f.app,
                &face,
                json!({ "message": message, "fingerprint": "fp" }),
            )
            .await;
            assert_eq!(status, 400, "{face}: {json}");
            assert_eq!(code(&json), want, "{face}: {json}");
        }
    }
    for face in faces("/commit") {
        let (status, json) = post(
            &f.app,
            &face,
            json!({ "message": "a".repeat(bound + 1), "fingerprint": "fp" }),
        )
        .await;
        assert_eq!(status, 413, "{face}: {json}");
        assert_eq!(code(&json), "commit.message_too_long", "{face}: {json}");
        // The Studio sentence interpolates the bound, so it has to be sent.
        assert_eq!(json["params"]["max_bytes"], bound, "{json}");
    }
    let (status, json) = post(
        &f.app,
        "/commit",
        json!({ "message": "note", "fingerprint": "fp" }),
    )
    .await;
    assert_eq!(status, 409, "{json}");
    assert_eq!(code(&json), "commit.nothing_staged", "{json}");

    std::fs::write(Path::new(&f.workspace).join("notes.txt"), "created\n").expect("write note");
    let (status, json) = post(&f.app, "/changes/stage", json!({ "paths": ["notes.txt"] })).await;
    assert_eq!(status, 204, "{json}");
    for face in faces("/commit") {
        let (status, json) = post(
            &f.app,
            &face,
            json!({ "message": "notes file", "fingerprint": "stale" }),
        )
        .await;
        assert_eq!(status, 409, "{face}: {json}");
        assert_eq!(code(&json), "commit.staged_changed", "{face}: {json}");
    }
    assert_eq!(head(&f), opened, "a refused commit moves nothing");

    let (status, proposal) = post(&f.app, "/commit/propose", json!({})).await;
    assert_eq!(status, 200, "{proposal}");
    let fingerprint = proposal["fingerprint"].as_str().expect("fingerprint");
    let (status, json) = post(
        &f.app,
        "/commit",
        json!({ "message": "notes file", "fingerprint": fingerprint }),
    )
    .await;
    assert_eq!(status, 200, "{json}");
    assert_eq!(json["hash"], head(&f), "the body names git's own ref");
    assert_eq!(json["subject"], "notes file", "{json}");

    // A dotenv name warns on its own, and the acknowledgement is what releases it.
    std::fs::write(Path::new(&f.workspace).join(".env"), "MODE=dev\n").expect("write env");
    let (status, json) = post(&f.app, "/changes/stage", json!({ "paths": [".env"] })).await;
    assert_eq!(status, 204, "{json}");
    let (status, proposal) = post(&f.app, "/commit/propose", json!({})).await;
    assert_eq!(status, 200, "{proposal}");
    let fingerprint = proposal["fingerprint"]
        .as_str()
        .expect("fingerprint")
        .to_owned();
    let (status, json) = post(
        &f.app,
        "/commit",
        json!({ "message": "env file", "fingerprint": fingerprint }),
    )
    .await;
    assert_eq!(status, 409, "{json}");
    assert_eq!(code(&json), "commit.secrets_staged", "{json}");
    assert_eq!(json["params"]["files"][0], ".env", "{json}");
    let before_ack = head(&f);
    let (status, json) = post(
        &f.app,
        "/commit",
        json!({
            "message": "env file",
            "fingerprint": fingerprint,
            "acknowledgeSecrets": true,
        }),
    )
    .await;
    assert_eq!(status, 200, "{json}");
    assert_eq!(
        json["hash"],
        head(&f),
        "the acknowledgement records the commit"
    );
    assert_ne!(head(&f), before_ack, "{json}");
    assert_ne!(head(&f), opened, "both commits landed");
}
