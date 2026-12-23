//! The six workspace git reads through the production router: `GET /changes`,
//! `/changes/diff`, `/git/commit`, `/git/commit/diff`, `/workspace/git`,
//! `/workspace/branches` (Go `serve/changes.go`, `serve/branch.go`,
//! `serve/git_commit_detail.go` over the registrations in `serve/commit.go:20-25`),
//! answered at both runtime faces.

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
use reasonix_serve::router::{RouterConfig, build_router};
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

/// Scratch outside every checkout: a folder under the worktree would be inside
/// this repository, and `Repo::open` resolves the enclosing work tree.
fn scratch(name: &str) -> TempDir {
    let base = std::env::temp_dir();
    std::fs::create_dir_all(&base).expect("create temp base");
    Builder::new()
        .prefix(name)
        .tempdir_in(&base)
        .expect("create git read surface temp dir")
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
    _scratch: TempDir,
}

/// One runtime opened on `project`, made a committed repository when `repo`.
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
        workspace,
        _scratch: scratch,
    }
}

/// A repository with one committed `README.md` on `main`, driven through the same
/// hardened substrate the reads themselves use.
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
        out
    };
    run(&["init", "--quiet", "--initial-branch", "main"]);
    run(&["config", "user.name", "Reasonix Test"]);
    run(&["config", "user.email", "reasonix@example.invalid"]);
    run(&["config", "commit.gpgsign", "false"]);
    std::fs::write(Path::new(dir).join("README.md"), "base\n").expect("write README");
    run(&["add", "README.md"]);
    run(&["commit", "--quiet", "-m", "initial"]);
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

/// Every fixture path, on both faces: the bare one `route_default` serves and the
/// `/rt/{id}/` prefix the window uses.
fn faces(path: &str) -> [String; 2] {
    [path.to_owned(), format!("/rt/r1{path}")]
}

async fn get(app: &Router, path: &str) -> (u16, Value) {
    let request = axum::extract::Request::builder()
        .method(Method::GET)
        .uri(path)
        .header(COOKIE, format!("{TOKEN_COOKIE}=tkn"))
        .header(CONTENT_TYPE, "application/json")
        .body(Body::empty())
        .expect("static request");
    let response = app.clone().oneshot(request).await.expect("router call");
    let status = response.status().as_u16();
    let raw = axum::body::to_bytes(response.into_body(), 16 << 20)
        .await
        .expect("body reads");
    (status, serde_json::from_slice(&raw).unwrap_or(Value::Null))
}

async fn post(app: &Router, path: &str) -> (u16, Value) {
    let request = axum::extract::Request::builder()
        .method(Method::POST)
        .uri(path)
        .header(COOKIE, format!("{TOKEN_COOKIE}=tkn"))
        .header(CONTENT_TYPE, "application/json")
        .body(Body::empty())
        .expect("static request");
    let response = app.clone().oneshot(request).await.expect("router call");
    let status = response.status().as_u16();
    let raw = axum::body::to_bytes(response.into_body(), 16 << 20)
        .await
        .expect("body reads");
    (status, serde_json::from_slice(&raw).unwrap_or(Value::Null))
}

/// A refusal's identity is the dotted code the shell already phrases, never a
/// sentence a reader has to match.
fn code(json: &Value) -> &str {
    json["code"].as_str().unwrap_or_default()
}

/// The six reads answer from the tree, not from an event log: a new untracked
/// path and a modified tracked one both show, with git's own counts.
#[tokio::test]
async fn the_reads_answer_the_working_tree_on_both_faces() {
    if !reasonix_platform::git::git_available() {
        eprintln!("skipping: git is not installed");
        return;
    }
    let f = surface("tmpserve-gitreads-dirty", true);
    std::fs::write(Path::new(&f.workspace).join("notes.txt"), "created\n").expect("write note");
    std::fs::write(Path::new(&f.workspace).join("README.md"), "base\nchanged\n")
        .expect("rewrite README");
    for path in faces("/changes") {
        let (status, json) = get(&f.app, &path).await;
        assert_eq!(status, 200, "{path}");
        assert_eq!(json["repo"], true, "{json}");
        let mut by_path: BTreeMap<String, &Value> = BTreeMap::new();
        for change in json["changes"].as_array().expect("changes is a list") {
            by_path.insert(change["path"].as_str().expect("path").to_owned(), change);
        }
        assert_eq!(
            by_path.keys().cloned().collect::<Vec<_>>(),
            vec!["README.md".to_owned(), "notes.txt".to_owned()],
            "{json}"
        );
        assert_eq!(by_path["notes.txt"]["status"], "??", "{json}");
        assert_eq!(by_path["notes.txt"]["unstaged"], true, "{json}");
        assert_eq!(by_path["README.md"]["status"], "M", "{json}");
        assert!(
            by_path["README.md"].get("staged").is_none(),
            "a working-tree edit stages nothing: {json}"
        );
        assert_eq!(by_path["README.md"]["insertions"], 1, "{json}");
        assert_eq!(by_path["README.md"]["deletions"], 0, "{json}");
    }
    for path in faces("/changes/diff?path=README.md") {
        let (status, json) = get(&f.app, &path).await;
        assert_eq!(status, 200, "{path}");
        assert_eq!(json["path"], "README.md", "{json}");
        assert_eq!(json["truncated"], false, "{json}");
        assert!(
            json["diff"]
                .as_str()
                .is_some_and(|diff| diff.contains("+changed")),
            "{json}"
        );
    }
    for path in faces("/workspace/git") {
        let (status, json) = get(&f.app, &path).await;
        assert_eq!(status, 200, "{path}");
        assert_eq!(json["repo"], true, "{json}");
        assert_eq!(json["branch"], "main", "{json}");
        assert_eq!(json["detached"], false, "{json}");
        assert_eq!(json["name"], "project", "{json}");
        assert_eq!(json["added"], 1, "{json}");
        assert_eq!(json["removed"], 0, "{json}");
        assert_eq!(json["untracked"], 1, "{json}");
        assert!(
            json.get("absent").is_none(),
            "a repository says no cause: {json}"
        );
    }
    for path in faces("/workspace/branches") {
        let (status, json) = get(&f.app, &path).await;
        assert_eq!(status, 200, "{path}");
        assert_eq!(json["repo"], true, "{json}");
        let branches = json["branches"].as_array().expect("branches is a list");
        assert_eq!(branches.len(), 1, "{json}");
        assert_eq!(branches[0]["name"], "main", "{json}");
        assert_eq!(branches[0]["current"], true, "{json}");
    }
    let id = head(&f);
    for path in faces(&format!("/git/commit?id={id}")) {
        let (status, json) = get(&f.app, &path).await;
        assert_eq!(status, 200, "{path}");
        assert_eq!(json["repo"], true, "{json}");
        assert_eq!(json["truncated"], false, "{json}");
        let files = json["files"].as_array().expect("files is a list");
        assert_eq!(files.len(), 1, "{json}");
        assert_eq!(files[0]["path"], "README.md", "{json}");
        assert_eq!(files[0]["status"], "A", "{json}");
        assert_eq!(files[0]["insertions"], 1, "{json}");
    }
    for path in faces(&format!("/git/commit/diff?id={id}&path=README.md")) {
        let (status, json) = get(&f.app, &path).await;
        assert_eq!(status, 200, "{path}");
        assert_eq!(json["path"], "README.md", "{json}");
        assert!(
            json["diff"]
                .as_str()
                .is_some_and(|diff| diff.contains("+base")),
            "{json}"
        );
    }
}

/// A folder that is not a repository is a fallback signal, not a failure: every
/// read answers `repo:false`, and the identity read says why.
#[tokio::test]
async fn a_plain_folder_answers_repo_false_rather_than_failing() {
    if !reasonix_platform::git::git_available() {
        eprintln!("skipping: git is not installed");
        return;
    }
    let f = surface("tmpserve-gitreads-plain", false);
    for path in [
        "/changes",
        "/workspace/branches",
        "/workspace/git",
        "/git/commit?id=0123456789abcdef0123456789abcdef01234567",
    ] {
        for face in faces(path) {
            let (status, json) = get(&f.app, &face).await;
            assert_eq!(status, 200, "{face}");
            assert_eq!(json["repo"], false, "{face}: {json}");
        }
    }
    let (status, json) = get(&f.app, "/changes").await;
    assert_eq!(status, 200);
    assert_eq!(json["changes"].as_array().expect("list").len(), 0, "{json}");
    let (status, json) = get(&f.app, "/workspace/branches").await;
    assert_eq!(status, 200);
    assert_eq!(
        json["branches"].as_array().expect("list").len(),
        0,
        "{json}"
    );
    let (status, json) = get(&f.app, "/workspace/git").await;
    assert_eq!(status, 200);
    assert_eq!(json["absent"], "refused", "git said no: {json}");
    assert_eq!(json["branch"], "", "{json}");
}

/// A `repo=` word only names what this workspace's discovery listed: an unlisted
/// one is refused at the door, and no read runs for it.
#[tokio::test]
async fn an_unlisted_repository_name_refuses_before_anything_runs() {
    if !reasonix_platform::git::git_available() {
        eprintln!("skipping: git is not installed");
        return;
    }
    let f = surface("tmpserve-gitreads-repo", true);
    for path in [
        "/changes?repo=nowhere",
        "/changes/diff?repo=nowhere&path=README.md",
        "/git/commit?repo=nowhere&id=0123456789abcdef0123456789abcdef01234567",
        "/git/commit/diff?repo=nowhere&id=0123456789abcdef0123456789abcdef01234567&path=README.md",
        "/workspace/git?repo=nowhere",
        "/workspace/branches?repo=nowhere",
    ] {
        let (status, json) = get(&f.app, path).await;
        assert_eq!(status, 404, "{path}: {json}");
        assert_eq!(code(&json), "git.repo_unknown", "{path}: {json}");
    }
    // The workspace's own repository still answers after the refusals: the name
    // was refused, not the runtime's settled identity.
    let (status, json) = get(&f.app, "/changes").await;
    assert_eq!(status, 200);
    assert_eq!(json["repo"], true, "{json}");
}

/// A commit id and a working-tree path each carry their own identity, because a
/// frontend says different things for a typo and for a commit that is not here.
#[tokio::test]
async fn a_bad_id_a_missing_commit_and_a_traversal_each_carry_their_code() {
    if !reasonix_platform::git::git_available() {
        eprintln!("skipping: git is not installed");
        return;
    }
    let f = surface("tmpserve-gitreads-refuse", true);
    for path in [
        "/git/commit?id=not-an-id",
        "/git/commit/diff?id=not-an-id&path=README.md",
    ] {
        let (status, json) = get(&f.app, path).await;
        assert_eq!(status, 400, "{path}: {json}");
        assert_eq!(code(&json), "git.commit_bad_id", "{path}: {json}");
    }
    let missing = "0123456789abcdef0123456789abcdef01234567";
    for (path, wants_id) in [
        (format!("/git/commit?id={missing}"), true),
        (
            format!("/git/commit/diff?id={missing}&path=README.md"),
            false,
        ),
    ] {
        let (status, json) = get(&f.app, &path).await;
        assert_eq!(status, 404, "{path}: {json}");
        assert_eq!(code(&json), "git.commit_unknown", "{path}: {json}");
        if wants_id {
            assert_eq!(json["params"]["id"], missing, "{json}");
        }
    }
    for path in [
        "/changes/diff?path=../elsewhere",
        &format!("/git/commit/diff?id={}&path=../elsewhere", head(&f)),
    ] {
        let (status, json) = get(&f.app, path).await;
        assert_eq!(status, 400, "{path}: {json}");
        assert_eq!(code(&json), "changes.path_outside_tree", "{path}: {json}");
    }
}

/// The six are GETs: a wrong verb answers the frozen 405 envelope rather than a
/// handler or an axum default.
#[tokio::test]
async fn a_wrong_verb_answers_the_typed_envelope() {
    let f = surface("tmpserve-gitreads-verb", false);
    for path in [
        "/changes",
        "/changes/diff",
        "/git/commit",
        "/git/commit/diff",
        "/workspace/git",
        "/workspace/branches",
    ] {
        let (status, json) = post(&f.app, path).await;
        assert_eq!(status, 405, "{path}");
        assert_eq!(code(&json), "request.method_not_allowed", "{path}: {json}");
    }
}
