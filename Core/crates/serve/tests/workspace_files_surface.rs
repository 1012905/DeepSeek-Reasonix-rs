//! The workspace file surface through the production router (HOST-094): the
//! project list, the explorer listing, the read/save pair with its 2 MiB cap and
//! stale-write 409, the preview pair with its sandboxed headers, and the image
//! route — answered at both runtime faces, the bare face `route_default` serves
//! and the `/rt/{id}/` prefix (Go serve/workspace_files.go, workspace_preview.go,
//! workspace_image.go, workspace.go:39-65 over routes.go:111, :117-121).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::http::header::{CACHE_CONTROL, CONTENT_TYPE, COOKIE, ETAG, IF_NONE_MATCH};
use axum::http::{HeaderMap, Method};
use reasonix_agent::sink::Sink;
use reasonix_config::RootEnv;
use reasonix_config::paths::DirEnv;
use reasonix_contract::eventwire::event::Event;
use reasonix_contract::memory_recall::MemoryRecallAudit;
use reasonix_serve::gate::TOKEN_COOKIE;
use reasonix_serve::host_grants::HostGrants;
use reasonix_serve::refuse::{
    WORKSPACE_FILE_CHANGED, WORKSPACE_FILE_INVALID, WORKSPACE_FILE_MISSING,
    WORKSPACE_FILE_UNREADABLE, WORKSPACE_PATH_OUTSIDE_TREE, WORKSPACE_PREVIEW_DENIED,
    WORKSPACE_PREVIEW_NOT_TEXT, WORKSPACE_PREVIEW_TOO_LARGE, WORKSPACE_PREVIEW_UNSUPPORTED,
    WORKSPACE_ROOT_NOT_GRANTED,
};
use reasonix_serve::router::{RouterConfig, build_router};
use reasonix_serve::workspace_list::{WorkspaceListContext, add_remembered_workspace};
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
        .expect("create files surface temp dir")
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
    /// The injected list context; `/workspaces` answers the list filed here and
    /// never the real process's remembered projects.
    list_ctx: WorkspaceListContext,
    _scratch: TempDir,
}

/// The window the desktop host opens for itself: switching and provider editing
/// are both on, which is what makes `/workspaces` flags and the granted-read
/// routes answerable through the same dispatch.
fn surface(name: &str) -> Surface {
    surface_with(name, HostGrants::default().allow_provider_edit())
}

fn surface_with(name: &str, grants: HostGrants) -> Surface {
    let scratch = scratch(name);
    let home = scratch.path().join("home");
    std::fs::create_dir_all(&home).expect("create home");
    let workspace = scratch.path().join("project");
    std::fs::create_dir_all(&workspace).expect("create workspace");
    let state = scratch.path().join("state");
    std::fs::create_dir_all(&state).expect("create state");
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
    let list_ctx = WorkspaceListContext {
        state_root: state,
        auto_workspace: scratch.path().join("auto"),
        managed_root: scratch.path().join("worktrees"),
        limit: 0,
    };
    Surface {
        app: build_router(
            hub,
            RouterConfig {
                token: "tkn".to_owned(),
                config_binding: Some(bind),
                grants,
                workspaces: Some(list_ctx.clone()),
                ..RouterConfig::default()
            },
        ),
        workspace: root,
        list_ctx,
        _scratch: scratch,
    }
}

/// A folder beside the crate, so no fixture can overlap temp or the tool
/// caches the vet machine holds (the HOST-091 fixture's rule).
fn extra_folder() -> (TempDir, String) {
    let dir = Builder::new()
        .prefix("files-surface-")
        .tempdir_in(".")
        .expect("create extra folder");
    let real = std::path::absolute(dir.path())
        .expect("absolute extra")
        .to_string_lossy()
        .into_owned();
    (dir, real)
}

/// Percent-encode a query value; a Windows folder spells itself with colons,
/// backslashes, and spaces, and this test's URLs must survive that.
fn enc(value: &str) -> String {
    let mut out = String::new();
    for byte in value.as_bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' | b'/' => {
                out.push(*byte as char)
            }
            other => out.push_str(&format!("%{other:02X}")),
        }
    }
    out
}

struct Answer {
    status: u16,
    json: Value,
    headers: HeaderMap,
    bytes: Vec<u8>,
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
    let headers = response.headers().clone();
    let raw = axum::body::to_bytes(response.into_body(), 16 << 20)
        .await
        .expect("body reads");
    Answer {
        status,
        json: serde_json::from_slice(&raw).unwrap_or(Value::Null),
        headers,
        bytes: raw.to_vec(),
    }
}

async fn get(app: &Router, path: &str) -> Answer {
    call(app, Method::GET, path, "").await
}

fn header(answer: &Answer, name: &'static str) -> String {
    answer
        .headers
        .get(name)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
        .to_owned()
}

fn revision_of(data: &[u8]) -> String {
    use sha2::Digest as _;
    format!("{:x}", sha2::Sha256::digest(data))
}

async fn put(app: &Router, path: &str, body: &Value) -> Answer {
    call(app, Method::PUT, path, &body.to_string()).await
}

// ---------------------------------------------------------------------------
// GET /workspaces (Go workspace.go:39-65).
// ---------------------------------------------------------------------------

#[tokio::test]
async fn the_project_list_answers_the_runtime_state_from_both_faces() {
    let f = surface_with("list-flags", HostGrants::default().allow_workspace_switch());
    let other = f._scratch.path().join("other-project");
    std::fs::create_dir_all(&other).expect("create the remembered folder");
    add_remembered_workspace(&f.list_ctx, &other.to_string_lossy()).expect("remember it");

    for face in ["/workspaces", "/rt/r1/workspaces"] {
        let answer = get(&f.app, face).await;
        assert_eq!(answer.status, 200, "{face}: {}", answer.json);
        assert_eq!(answer.json["current"], f.workspace, "{face}");
        assert_eq!(answer.json["canSwitch"], true, "{face}: the host asked");
        let recents = answer.json["recents"].as_array().expect("{face}");
        assert_eq!(
            recents.len(),
            1,
            "{face}: only the other is recent: {}",
            answer.json
        );
        assert_eq!(
            recents[0]["path"],
            other.to_string_lossy().as_ref(),
            "{face}"
        );
        assert!(
            !recents[0]["name"].as_str().unwrap_or("").is_empty(),
            "{face} names the remembered folder"
        );
        assert!(
            answer.json.get("isolated").is_none(),
            "{face}: an unmanaged checkout omits the flag: {}",
            answer.json
        );
    }
}

#[tokio::test]
async fn a_window_without_the_switch_grant_reports_it_false() {
    let f = surface_with("list-ungifted", HostGrants::default());
    let answer = get(&f.app, "/workspaces").await;
    assert_eq!(answer.status, 200, "{}", answer.json);
    assert_eq!(answer.json["canSwitch"], false);
    assert_eq!(
        answer.json["canIsolate"], false,
        "isolation never outlives the switch it rides"
    );
}

#[tokio::test]
async fn the_project_list_revalidates_on_its_own_etag() {
    let f = surface("list-etag");
    let first = get(&f.app, "/workspaces").await;
    assert_eq!(first.status, 200);
    assert_eq!(
        header(&first, "cache-control"),
        "private, max-age=0, must-revalidate"
    );
    let etag = header(&first, "etag");
    assert!(
        etag.starts_with('"') && etag.ends_with('"'),
        "a strong ETag: {etag}"
    );

    let request = axum::extract::Request::builder()
        .method(Method::GET)
        .uri("/workspaces")
        .header(COOKIE, format!("{TOKEN_COOKIE}=tkn"))
        .header(IF_NONE_MATCH, etag.clone())
        .body(Body::empty())
        .expect("static request");
    let revalidated = f.app.clone().oneshot(request).await.expect("router call");
    assert_eq!(revalidated.status(), 304);
    assert!(
        revalidated.headers().get(ETAG).is_none()
            && revalidated.headers().get(CACHE_CONTROL).is_none(),
        "the match answers bare, as Go's writeJSONCached does: {:?}",
        revalidated.headers()
    );
}

// ---------------------------------------------------------------------------
// GET /workspace/files (Go workspace_files.go:60-94).
// ---------------------------------------------------------------------------

#[tokio::test]
async fn the_listing_sorts_entries_and_hides_dot_names_until_asked() {
    let f = surface("listing-folder");
    std::fs::write(Path::new(&f.workspace).join("b.txt"), "b").expect("write b");
    std::fs::write(Path::new(&f.workspace).join("a.txt"), "a").expect("write a");
    std::fs::write(Path::new(&f.workspace).join(".hidden"), "h").expect("write hidden");
    std::fs::create_dir_all(Path::new(&f.workspace).join("src")).expect("create src");

    for face in ["/workspace/files", "/rt/r1/workspace/files"] {
        let answer = get(&f.app, face).await;
        assert_eq!(answer.status, 200, "{face}: {}", answer.json);
        assert_eq!(
            answer.json["files"],
            serde_json::json!(["a.txt", "b.txt"]),
            "{face}: sorted, and the dot name stays hidden"
        );
        assert_eq!(answer.json["directories"], serde_json::json!(["src"]));
    }

    let answer = get(&f.app, "/workspace/files?hidden=1").await;
    assert_eq!(answer.status, 200, "{}", answer.json);
    assert_eq!(
        answer.json["files"],
        serde_json::json!([".hidden", "a.txt", "b.txt"]),
        "hidden=1 shows what the default hides"
    );
}

#[tokio::test]
async fn a_search_walks_the_tree_and_skips_the_dependency_folders() {
    let f = surface("listing-search");
    std::fs::create_dir_all(Path::new(&f.workspace).join("src")).expect("create src");
    std::fs::create_dir_all(Path::new(&f.workspace).join("node_modules")).expect("create nm");
    std::fs::write(Path::new(&f.workspace).join("src/main.rs"), "m").expect("write main");
    std::fs::write(Path::new(&f.workspace).join("node_modules/main.js"), "junk")
        .expect("write junk");

    let answer = get(&f.app, "/workspace/files?q=main").await;
    assert_eq!(answer.status, 200, "{}", answer.json);
    assert_eq!(
        answer.json["files"],
        serde_json::json!(["src/main.rs"]),
        "the dependency tree is never a hit"
    );

    // A subfolder listing answers for that folder (Go requested-path arm).
    let answer = get(&f.app, "/workspace/files?path=src").await;
    assert_eq!(answer.status, 200, "{}", answer.json);
    assert_eq!(answer.json["files"], serde_json::json!(["src/main.rs"]));
}

#[tokio::test]
async fn a_listing_path_that_climbs_out_is_refused_as_outside_tree() {
    let f = surface("listing-escape");
    let answer = get(&f.app, "/workspace/files?path=../sibling").await;
    assert_eq!(answer.status, 400, "{}", answer.json);
    assert_eq!(answer.json["code"], WORKSPACE_PATH_OUTSIDE_TREE);

    let answer = get(&f.app, "/workspace/files?path=nowhere").await;
    assert_eq!(answer.status, 404, "{}", answer.json);
    assert_eq!(answer.json["code"], WORKSPACE_FILE_MISSING);
}

// ---------------------------------------------------------------------------
// GET/PUT /workspace/file (Go workspace_files.go:96-166).
// ---------------------------------------------------------------------------

#[tokio::test]
async fn the_read_answers_content_a_revision_and_a_version_from_both_faces() {
    let f = surface("file-read");
    std::fs::write(Path::new(&f.workspace).join("hello.txt"), "hi").expect("write hello");

    for face in [
        "/workspace/file?path=hello.txt",
        "/rt/r1/workspace/file?path=hello.txt",
    ] {
        let answer = get(&f.app, face).await;
        assert_eq!(answer.status, 200, "{face}: {}", answer.json);
        assert_eq!(answer.json["path"], "hello.txt", "{face}");
        assert_eq!(answer.json["content"], "hi", "{face}");
        assert_eq!(
            answer.json["revision"],
            revision_of(b"hi"),
            "{face}: the token is the sha256 of the bytes, Go fileRevision"
        );
        assert!(
            !answer.json["observedVersion"]
                .as_str()
                .unwrap_or("")
                .is_empty(),
            "{face}: the (mtime, size) version rides the read"
        );
        assert!(
            answer.json.get("root").is_none() && answer.json.get("readOnly").is_none(),
            "{face}: a workspace file is not marked as a grant's: {}",
            answer.json
        );
    }
}

#[tokio::test]
async fn the_text_ceiling_reads_at_the_limit_and_refuses_over_it() {
    let f = surface("file-cap");
    let exact = vec![b'a'; 2 << 20];
    std::fs::write(Path::new(&f.workspace).join("at-limit.txt"), &exact).expect("write at-limit");
    let over = vec![b'a'; (2 << 20) + 1];
    std::fs::write(Path::new(&f.workspace).join("over.txt"), &over).expect("write over");

    let answer = get(&f.app, "/workspace/file?path=at-limit.txt").await;
    assert_eq!(
        answer.status, 200,
        "at 2 MiB the read answers: {}",
        answer.json["code"]
    );
    assert_eq!(
        answer.json["content"].as_str().expect("text body").len(),
        2 << 20,
        "the whole capped body arrives"
    );

    let answer = get(&f.app, "/workspace/file?path=over.txt").await;
    assert_eq!(
        answer.status, 400,
        "one past the cap is refused: {}",
        answer.json
    );
    assert_eq!(answer.json["code"], WORKSPACE_FILE_UNREADABLE);

    // The refusal is about this file, not the route: a normal read follows.
    let answer = get(&f.app, "/workspace/file?path=at-limit.txt").await;
    assert_eq!(answer.status, 200);
}

#[tokio::test]
async fn a_saved_revision_writes_and_answers_the_next_token() {
    let f = surface("file-save");
    std::fs::write(Path::new(&f.workspace).join("note.txt"), "old").expect("write note");

    let answer = put(
        &f.app,
        "/workspace/file",
        &serde_json::json!({
            "path": "note.txt",
            "content": "new",
            "revision": revision_of(b"old"),
        }),
    )
    .await;
    assert_eq!(answer.status, 200, "{}", answer.json);
    assert_eq!(answer.json["content"], "new");
    assert_eq!(answer.json["revision"], revision_of(b"new"));
    assert_eq!(
        std::fs::read(Path::new(&f.workspace).join("note.txt")).expect("read back"),
        b"new",
        "the bytes on disk are the save's"
    );
    // The prefixed face round-trips through the same handler.
    let answer = get(&f.app, "/rt/r1/workspace/file?path=note.txt").await;
    assert_eq!(
        answer.json["content"], "new",
        "both faces read the same file"
    );
}

#[tokio::test]
async fn a_stale_revision_refuses_the_save_as_a_conflict() {
    let f = surface("file-stale");
    std::fs::write(Path::new(&f.workspace).join("note.txt"), "current").expect("write note");

    let answer = put(
        &f.app,
        "/workspace/file",
        &serde_json::json!({
            "path": "note.txt",
            "content": "mine",
            "revision": "0000000000000000000000000000000000000000000000000000000000000000",
        }),
    )
    .await;
    assert_eq!(
        answer.status, 409,
        "the lost edit is named: {}",
        answer.json
    );
    assert_eq!(answer.json["code"], WORKSPACE_FILE_CHANGED);
    assert_eq!(
        std::fs::read_to_string(Path::new(&f.workspace).join("note.txt")).expect("read back"),
        "current",
        "a refused save writes nothing"
    );
}

#[tokio::test]
async fn a_body_that_is_not_a_file_and_a_path_that_climbs_are_refused_by_name() {
    let f = surface("file-bad-write");
    std::fs::write(Path::new(&f.workspace).join("keep.txt"), "keep").expect("write keep");

    let answer = call(&f.app, Method::PUT, "/workspace/file", "not json").await;
    assert_eq!(answer.status, 400, "{}", answer.json);
    assert_eq!(answer.json["code"], WORKSPACE_FILE_INVALID);

    let answer = put(
        &f.app,
        "/workspace/file",
        &serde_json::json!({"path": "../escape.txt", "content": "x", "revision": ""}),
    )
    .await;
    assert_eq!(answer.status, 400, "{}", answer.json);
    assert_eq!(answer.json["code"], WORKSPACE_PATH_OUTSIDE_TREE);
    assert!(
        !Path::new(&f.workspace).join("../escape.txt").exists(),
        "the refused save created nothing outside"
    );
}

// ---------------------------------------------------------------------------
// Granted reads (Go workspace_image.go:64-81 readRoot).
// ---------------------------------------------------------------------------

#[tokio::test]
async fn a_granted_folder_reads_read_only_and_a_save_never_writes_it() {
    let f = surface("file-grant");
    let (_aside, extra) = extra_folder();
    std::fs::write(Path::new(&extra).join("note.txt"), "from grant").expect("write grant note");
    std::fs::write(Path::new(&f.workspace).join("note.txt"), "workspace copy")
        .expect("write workspace note");

    let answer = post_form(&f.app, "/workspace/roots", &extra).await;
    assert_eq!(answer.status, 200, "the widen lands: {}", answer.json);

    let answer = get(
        &f.app,
        &format!("/workspace/file?path=note.txt&root={}", enc(&extra)),
    )
    .await;
    assert_eq!(answer.status, 200, "{}", answer.json);
    assert_eq!(answer.json["content"], "from grant");
    assert_eq!(answer.json["readOnly"], true, "the granted read is marked");
    assert!(
        reasonix_config::same_path(
            Path::new(answer.json["root"].as_str().unwrap()),
            Path::new(&extra)
        ),
        "the read names the granted folder: {}",
        answer.json["root"]
    );

    // Go's write handler targets the workspace root and nothing else: even a
    // body carrying the grant's folder and its revision writes the workspace.
    let answer = put(
        &f.app,
        "/workspace/file",
        &serde_json::json!({
            "path": "note.txt",
            "content": "over the grant",
            "revision": revision_of(b"from grant"),
            "root": extra,
            "readOnly": true,
        }),
    )
    .await;
    assert_eq!(
        answer.status, 409,
        "the grant's token does not authorize the workspace copy: {}",
        answer.json
    );
    assert_eq!(answer.json["code"], WORKSPACE_FILE_CHANGED);

    let answer = put(
        &f.app,
        "/workspace/file",
        &serde_json::json!({
            "path": "note.txt",
            "content": "the workspace's own",
            "revision": revision_of(b"workspace copy"),
            "root": extra,
        }),
    )
    .await;
    assert_eq!(answer.status, 200, "{}", answer.json);
    assert_eq!(
        std::fs::read_to_string(Path::new(&extra).join("note.txt")).expect("re-read grant file"),
        "from grant",
        "the save always writes the workspace; the granted file is untouched"
    );
}

#[tokio::test]
async fn an_ungranted_folder_refuses_the_read_by_name() {
    let f = surface("file-ungranted");
    let (_aside, extra) = extra_folder();
    let answer = get(
        &f.app,
        &format!("/workspace/file?path=whatever.txt&root={}", enc(&extra)),
    )
    .await;
    assert_eq!(answer.status, 403, "{}", answer.json);
    assert_eq!(answer.json["code"], WORKSPACE_ROOT_NOT_GRANTED);
    assert_eq!(
        answer.json["params"]["root"], extra,
        "the refusal names the folder"
    );
}

#[tokio::test]
async fn a_path_that_leaves_the_workspace_refuses_through_the_seam() {
    let f = surface("file-escape");
    #[cfg(windows)]
    let absolute = "C:\\Windows\\win.ini";
    #[cfg(not(windows))]
    let absolute = "/etc/passwd";
    let answer = get(&f.app, &format!("/workspace/file?path={}", enc(absolute))).await;
    assert_eq!(answer.status, 400, "{}", answer.json);
    assert_eq!(answer.json["code"], WORKSPACE_PATH_OUTSIDE_TREE);

    let answer = get(&f.app, "/workspace/file?path=../outside.txt").await;
    assert_eq!(answer.status, 400, "{}", answer.json);
    assert_eq!(answer.json["code"], WORKSPACE_PATH_OUTSIDE_TREE);

    let answer = get(&f.app, "/workspace/file?path=nowhere.txt").await;
    assert_eq!(answer.status, 404, "{}", answer.json);
    assert_eq!(answer.json["code"], WORKSPACE_FILE_MISSING);
}

// ---------------------------------------------------------------------------
// The preview pair (Go workspace_preview.go).
// ---------------------------------------------------------------------------

#[tokio::test]
async fn the_preview_info_describes_the_file_without_caching_it() {
    let f = surface("preview-info");
    std::fs::write(Path::new(&f.workspace).join("page.md"), "# h1").expect("write page");
    std::fs::write(Path::new(&f.workspace).join("book.zip"), *b"PK").expect("write zip");

    for face in [
        "/workspace/preview/info?path=page.md",
        "/rt/r1/workspace/preview/info?path=page.md",
    ] {
        let answer = get(&f.app, face).await;
        assert_eq!(answer.status, 200, "{face}: {}", answer.json);
        assert_eq!(answer.json["ref"]["path"], "page.md", "{face}");
        assert_eq!(answer.json["kind"], "markdown", "{face}: the name decides");
        assert_eq!(answer.json["size"], 4, "{face}");
        assert_eq!(answer.json["limit"], 2 << 20, "{face}");
        assert_eq!(answer.json["readOnly"], false, "{face}");
        assert!(
            !answer.json["version"].as_str().unwrap_or("").is_empty(),
            "{face}"
        );
        assert_eq!(header(&answer, "cache-control"), "no-store", "{face}");
    }

    let answer = get(&f.app, "/workspace/preview/info?path=book.zip").await;
    assert_eq!(answer.status, 200, "info describes it: {}", answer.json);
    assert_eq!(answer.json["kind"], "unsupported");
    assert_eq!(answer.json["limit"], 0);
}

#[tokio::test]
async fn the_preview_content_arrives_as_a_sandboxed_download() {
    let f = surface("preview-content");
    std::fs::write(Path::new(&f.workspace).join("view.html"), "<i>x</i>").expect("write html");

    let info = get(&f.app, "/workspace/preview/info?path=view.html").await;
    assert_eq!(info.status, 200, "{}", info.json);

    let answer = get(&f.app, "/workspace/preview/content?path=view.html").await;
    assert_eq!(answer.status, 200, "{}", answer.json);
    assert_eq!(answer.bytes, b"<i>x</i>");
    assert_eq!(header(&answer, "content-type"), "application/octet-stream");
    assert_eq!(header(&answer, "content-disposition"), "attachment");
    assert_eq!(header(&answer, "x-content-type-options"), "nosniff");
    assert_eq!(
        header(&answer, "content-security-policy"),
        "default-src 'none'; sandbox",
        "the exact sandboxed CSP Go emits at workspace_preview.go:61"
    );
    assert_eq!(header(&answer, "cache-control"), "no-store");
    assert_eq!(
        header(&answer, "x-preview-version"),
        info.json["version"].as_str().unwrap(),
        "the version the info route reported is the one the content answers"
    );
}

#[tokio::test]
async fn each_preview_cause_arrives_with_its_own_identity() {
    let f = surface("preview-causes");
    std::fs::write(
        Path::new(&f.workspace).join("big.txt"),
        vec![b'a'; (2 << 20) + 1],
    )
    .expect("write over-cap text");
    std::fs::write(
        Path::new(&f.workspace).join("bytes.txt"),
        [b'a', 0xFF, 0x00],
    )
    .expect("write non-text");
    std::fs::write(Path::new(&f.workspace).join("book.zip"), *b"PK").expect("write zip");

    // 413: the ceiling is shown as size, never as absence.
    let answer = get(&f.app, "/workspace/preview/content?path=big.txt").await;
    assert_eq!(answer.status, 413, "{}", answer.json);
    assert_eq!(answer.json["code"], WORKSPACE_PREVIEW_TOO_LARGE);

    // 415: binary bytes under a text name are not text.
    let answer = get(&f.app, "/workspace/preview/content?path=bytes.txt").await;
    assert_eq!(answer.status, 415, "{}", answer.json);
    assert_eq!(answer.json["code"], WORKSPACE_PREVIEW_NOT_TEXT);

    // 415: a format with no preview is refused by name.
    let answer = get(&f.app, "/workspace/preview/content?path=book.zip").await;
    assert_eq!(answer.status, 415, "{}", answer.json);
    assert_eq!(answer.json["code"], WORKSPACE_PREVIEW_UNSUPPORTED);

    // 404: a file that is not there.
    let answer = get(&f.app, "/workspace/preview/info?path=nope.txt").await;
    assert_eq!(answer.status, 404, "{}", answer.json);
    assert_eq!(answer.json["code"], WORKSPACE_FILE_MISSING);

    // 403: the service's confinement is what refuses an escaping name.
    #[cfg(windows)]
    let escape = "C:\\Windows\\win.ini";
    #[cfg(not(windows))]
    let escape = "../../etc/passwd";
    let answer = get(
        &f.app,
        &format!("/workspace/preview/info?path={}", enc(escape)),
    )
    .await;
    assert_eq!(answer.status, 403, "{}", answer.json);
    assert_eq!(answer.json["code"], WORKSPACE_PREVIEW_DENIED);
}

// ---------------------------------------------------------------------------
// GET /workspace/image (Go workspace_image.go).
// ---------------------------------------------------------------------------

#[tokio::test]
async fn the_image_route_serves_the_extension_table_sandboxed() {
    let f = surface("image-read");
    std::fs::write(
        Path::new(&f.workspace).join("dot.png"),
        [0x89, b'P', b'N', b'G'],
    )
    .expect("write png");
    std::fs::write(Path::new(&f.workspace).join("page.txt"), "text").expect("write txt");

    for face in [
        "/workspace/image?path=dot.png",
        "/rt/r1/workspace/image?path=dot.png",
    ] {
        let answer = get(&f.app, face).await;
        assert_eq!(answer.status, 200, "{face}: {}", answer.json);
        assert_eq!(answer.bytes, [0x89, b'P', b'N', b'G'], "{face}");
        assert_eq!(
            header(&answer, "content-type"),
            "image/png",
            "{face}: the name decides"
        );
        assert_eq!(
            header(&answer, "content-security-policy"),
            "default-src 'none'; style-src 'unsafe-inline'; sandbox",
            "{face}: the exact sandboxed CSP Go emits at workspace_image.go:54"
        );
        assert_eq!(
            header(&answer, "x-content-type-options"),
            "nosniff",
            "{face}"
        );
        assert_eq!(header(&answer, "cache-control"), "no-cache", "{face}");
    }

    let answer = get(&f.app, "/workspace/image?path=page.txt").await;
    assert_eq!(answer.status, 400, "{}", answer.json);
    assert_eq!(answer.json["code"], WORKSPACE_FILE_UNREADABLE);

    let answer = get(&f.app, "/workspace/image?path=missing.png").await;
    assert_eq!(answer.status, 404, "{}", answer.json);
    assert_eq!(answer.json["code"], WORKSPACE_FILE_MISSING);
}

#[tokio::test]
async fn a_wrong_method_on_the_file_surface_answers_the_typed_405() {
    let f = surface("files-method");
    for path in [
        "/workspaces",
        "/workspace/files",
        "/workspace/preview/info",
        "/workspace/preview/content",
        "/workspace/image",
    ] {
        let answer = call(&f.app, Method::POST, path, "").await;
        assert_eq!(answer.status, 405, "{path}: {}", answer.json);
        assert_eq!(answer.json["code"], "request.method_not_allowed", "{path}");
    }
    // /workspace/file owns two verbs; anything else on it is still refused.
    let answer = call(&f.app, Method::DELETE, "/workspace/file", "").await;
    assert_eq!(answer.status, 405, "{}", answer.json);
    assert_eq!(answer.json["code"], "request.method_not_allowed");
}

async fn post_form(app: &Router, path: &str, target: &str) -> Answer {
    let body = serde_json::json!({ "path": target }).to_string();
    call(app, Method::POST, path, &body).await
}
