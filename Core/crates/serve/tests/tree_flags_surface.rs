//! The session-tree flag family against the production router (HOST-056,
//! HOST-071): the pin, the viewed mark, the archive flag, the transcript
//! export and the pin replay the Studio window drives. Each flag success
//! answers 204 with no body (`port/hub.ts` posts them as `post<void>`), the
//! export answers 200 with the `{name, content}` the save dialog is handed,
//! and every refusal carries one dotted code. Nothing here needs a provider:
//! the seam is sidecar and transcript I/O.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::body::Body;
use axum::http::{HeaderMap, Method, Request, StatusCode};
use reasonix_config::RootEnv;
use reasonix_config::paths::DirEnv;
use reasonix_serve::router::{RouterConfig, build_router};
use reasonix_session::hub::{Hub, HubPaths};
use reasonix_session::paths::session_dir_for;
use tempfile::TempDir;
use tower::ServiceExt as _;

/// One listed conversation plus the window that can write its flags.
struct Surface {
    router: axum::Router,
    state_root: PathBuf,
    workspace: String,
    transcript: PathBuf,
    // Kept so the scratch directory outlives every request the router served.
    _scratch: TempDir,
}

fn scratch(name: &str) -> TempDir {
    let base = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../target/test-tmp");
    std::fs::create_dir_all(&base).expect("create test-tmp base");
    tempfile::Builder::new()
        .prefix(name)
        .tempdir_in(&base)
        .expect("create tree-flag test temp dir")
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

/// A hub whose remembered workspace holds exactly one transcript, so the seam
/// lists it and every verb has something real to write.
fn surface(name: &str) -> Surface {
    let scratch = scratch(name);
    let home = scratch.path().join("home");
    std::fs::create_dir_all(&home).expect("create home");
    let state_root = scratch.path().join("state");
    std::fs::create_dir_all(&state_root).expect("create state root");
    let workspace = scratch.path().join("project");
    std::fs::create_dir_all(&workspace).expect("create workspace");
    let workspace = std::path::absolute(&workspace)
        .expect("absolute workspace")
        .to_string_lossy()
        .into_owned();

    let list = reasonix_state::workspacelist::workspaces_file(&state_root);
    std::fs::write(
        &list,
        serde_json::json!({ "paths": [workspace.clone()], "launch": workspace.clone() })
            .to_string(),
    )
    .expect("seed the remembered list");

    let dir = session_dir_for(&state_root, &workspace);
    std::fs::create_dir_all(&dir).expect("create the session dir");
    let transcript = dir.join("20261117-120000.000000000-model.jsonl");
    std::fs::write(
        &transcript,
        "{\"role\":\"user\",\"content\":\"a saved turn\"}\n",
    )
    .expect("seed the transcript");

    let bind = binding(&home);
    let hub = Arc::new(Hub::new(HubPaths {
        state_root: state_root.clone(),
    }));
    assert!(
        hub.listed_session_paths().contains_key(
            &reasonix_state::sessionstore::session::canonical_session_path(
                &transcript.to_string_lossy()
            )
        ),
        "the fixture must be one the hub actually lists"
    );
    let router = build_router(
        hub,
        RouterConfig {
            token: "tkn".to_owned(),
            origin: String::new(),
            page_dir: None,
            config_binding: Some(bind),
            ..RouterConfig::default()
        },
    );
    Surface {
        router,
        state_root,
        workspace,
        transcript,
        _scratch: scratch,
    }
}

async fn call(
    fix: &Surface,
    method: Method,
    path: &str,
    body: Option<serde_json::Value>,
) -> (StatusCode, HeaderMap, Vec<u8>) {
    let builder = Request::builder()
        .method(method)
        .uri(path)
        .header(axum::http::header::CONTENT_TYPE, "application/json")
        // An auth-none serve holds every mutation for the launch token, which
        // is what the Studio host presents.
        .header(
            axum::http::header::COOKIE,
            format!("{}=tkn", reasonix_serve::gate::TOKEN_COOKIE),
        );
    let request = if let Some(body) = body {
        builder.body(Body::from(body.to_string().into_bytes()))
    } else {
        builder.body(Body::empty())
    }
    .unwrap();
    let response = fix
        .router
        .clone()
        .oneshot(request)
        .await
        .expect("router call");
    let status = response.status();
    let headers = response.headers().clone();
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .unwrap();
    (status, headers, bytes.to_vec())
}

async fn post(
    fix: &Surface,
    path: &str,
    body: serde_json::Value,
) -> (StatusCode, serde_json::Value) {
    let (status, _, bytes) = call(fix, Method::POST, path, Some(body)).await;
    let json = serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null);
    (status, json)
}

/// Every success is 204 with nothing in the body: the shell reads no payload.
async fn accepted(fix: &Surface, path: &str, body: serde_json::Value) {
    let (status, headers, bytes) = call(fix, Method::POST, path, Some(body)).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{path} answered {status}");
    assert!(
        bytes.is_empty(),
        "{path} sent a body of {} bytes",
        bytes.len()
    );
    assert!(
        !headers.contains_key(axum::http::header::CONTENT_TYPE),
        "{path} declared a content type for an empty answer"
    );
}

fn meta(fix: &Surface) -> Option<reasonix_state::sessionstore::branch::BranchMeta> {
    reasonix_state::sessionstore::branch::load_branch_meta(&fix.transcript)
        .expect("the sidecar reads")
}

/// Re-seeds the fixture's transcript through the store's own writer, which is
/// what makes `LoadSession` — run by the export seam before it hands anything
/// back — accept it. `bound` attaches the composition the archive swap reads.
fn rewrite(fix: &Surface, body: &str, bound: bool) {
    std::fs::remove_file(&fix.transcript).expect("the seeded transcript goes first");
    let session = reasonix_state::sessionstore::session::Session::new(body);
    if bound {
        session.bind_composition(&reasonix_contract::agentcomposition::Binding::default());
    }
    session
        .save(&fix.transcript.to_string_lossy())
        .expect("the transcript saves");
}

fn path_value(fix: &Surface) -> String {
    fix.transcript.to_string_lossy().into_owned()
}

/// The unread pair is written by the store's own writer, so a test cannot set
/// it with one field: a turn finished after the last look.
#[tokio::test]
async fn marking_viewed_clears_the_unread_stamps_and_answers_204() {
    let fix = surface(".tree-flags-viewed");
    reasonix_state::sessionstore::session_unread::record_session_finished(
        &fix.transcript,
        reasonix_state::sessionstore::eventlog::record::CreatedAt::now(),
        true,
    )
    .expect("seed the unread stamps");
    assert!(meta(&fix).expect("sidecar exists").unread());

    accepted(
        &fix,
        "/tree/sessions/viewed",
        serde_json::json!({
            "path": path_value(&fix),
        }),
    )
    .await;
    assert!(!meta(&fix).expect("viewed wrote a sidecar").unread());
}

#[tokio::test]
async fn pinning_a_listed_conversation_answers_204_and_writes_the_sidecar() {
    let fix = surface(".tree-flags-pin");
    assert!(!meta(&fix).is_some_and(|m| m.pinned));

    accepted(
        &fix,
        "/tree/sessions/pin",
        serde_json::json!({
            "path": path_value(&fix), "pinned": true,
        }),
    )
    .await;
    assert!(meta(&fix).expect("pin wrote a sidecar").pinned);

    accepted(
        &fix,
        "/tree/sessions/pin",
        serde_json::json!({
            "path": path_value(&fix), "pinned": false,
        }),
    )
    .await;
    assert!(!meta(&fix).expect("unpin wrote too").pinned);
}

#[tokio::test]
async fn archiving_a_listed_lineage_answers_204_and_flips_the_flag() {
    let fix = surface(".tree-flags-archive");
    accepted(
        &fix,
        "/tree/sessions/archive",
        serde_json::json!({
            "path": path_value(&fix), "archived": true,
        }),
    )
    .await;
    assert!(meta(&fix).expect("archive wrote a sidecar").archived);

    accepted(
        &fix,
        "/tree/sessions/archive",
        serde_json::json!({
            "path": path_value(&fix), "archived": false,
        }),
    )
    .await;
    assert!(!meta(&fix).expect("unarchive wrote too").archived);
}

#[tokio::test]
async fn a_pin_replay_pins_every_listed_path_and_drops_the_rest_with_204() {
    let fix = surface(".tree-flags-pins");
    let other = session_dir_for(&fix.state_root, &fix.workspace).join("chat.jsonl");
    std::fs::write(&other, "{\"role\":\"user\",\"content\":\"second\"}\n").unwrap();
    let gone = session_dir_for(&fix.state_root, &fix.workspace).join("gone.jsonl");

    accepted(
        &fix,
        "/tree/sessions/pins",
        serde_json::json!({ "paths": [path_value(&fix), other.to_string_lossy(), gone.to_string_lossy()] }),
    )
    .await;

    assert!(meta(&fix).expect("replay pinned the listed one").pinned);
    assert!(
        reasonix_state::sessionstore::branch::load_branch_meta(&other)
            .unwrap()
            .is_some_and(|m| m.pinned),
        "every listed path in the replay is pinned"
    );
    assert!(
        reasonix_state::sessionstore::branch::load_branch_meta(&gone)
            .unwrap()
            .is_none(),
        "an unlisted path is dropped, never written"
    );
}

#[tokio::test]
async fn an_unlisted_transcript_is_refused_outside_the_workspace() {
    let fix = surface(".tree-flags-outside");
    let foreign = session_dir_for(&fix.state_root, "C:/somewhere/else");
    std::fs::create_dir_all(&foreign).unwrap();
    let foreign = foreign.join("20261117-120000.000000000-other.jsonl");
    std::fs::write(&foreign, "{\"role\":\"user\",\"content\":\"elsewhere\"}\n").unwrap();
    let foreign = foreign.to_string_lossy().into_owned();

    for route in ["/tree/sessions/pin", "/tree/sessions/viewed"] {
        let (status, json) = post(&fix, route, serde_json::json!({ "path": foreign })).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{route} answered {status}");
        assert_eq!(
            json["code"],
            reasonix_serve::refuse::SESSION_OUTSIDE_WORKSPACE
        );
    }
    let (status, json) = post(
        &fix,
        "/tree/sessions/export",
        serde_json::json!({ "path": foreign }),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "export answered {status}");
    assert_eq!(
        json["code"],
        reasonix_serve::refuse::SESSION_OUTSIDE_WORKSPACE
    );
    assert_eq!(
        std::fs::read_to_string(&foreign).expect("the foreign transcript reads"),
        "{\"role\":\"user\",\"content\":\"elsewhere\"}\n",
        "a refused export must leave the file it would not read as it was"
    );
    let (status, json) = post(
        &fix,
        "/tree/sessions/archive",
        serde_json::json!({ "path": foreign, "archived": true }),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(
        json["code"],
        reasonix_serve::refuse::SESSION_OUTSIDE_WORKSPACE
    );
}

#[tokio::test]
async fn a_name_that_is_not_a_transcript_is_refused_as_a_bad_path() {
    let fix = surface(".tree-flags-badpath");
    let sidecar = session_dir_for(&fix.state_root, &fix.workspace).join("chat.events.jsonl");
    std::fs::write(&sidecar, "{}\n").unwrap();
    let sidecar = sidecar.to_string_lossy().into_owned();

    for (route, body) in [
        ("/tree/sessions/pin", serde_json::json!({ "path": sidecar })),
        ("/tree/sessions/viewed", serde_json::json!({ "path": "" })),
        // A body with no path is the seam's bad path, not a field this layer
        // demanded: Go has no missing-field refusal on these verbs.
        ("/tree/sessions/pin", serde_json::json!({})),
        (
            "/tree/sessions/archive",
            serde_json::json!({ "path": sidecar, "archived": true }),
        ),
        (
            "/tree/sessions/export",
            serde_json::json!({ "path": sidecar }),
        ),
    ] {
        let (status, json) = post(&fix, route, body).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{route} answered {status}");
        assert_eq!(json["code"], reasonix_serve::refuse::SESSION_BAD_PATH);
    }
}

#[tokio::test]
async fn a_malformed_body_answers_the_same_refusal_as_the_sibling_routes() {
    let fix = surface(".tree-flags-badbody");
    for route in [
        "/tree/sessions/pin",
        "/tree/sessions/viewed",
        "/tree/sessions/archive",
        "/tree/sessions/pins",
        "/tree/sessions/export",
    ] {
        let request = Request::builder()
            .method(Method::POST)
            .uri(route)
            .header(axum::http::header::CONTENT_TYPE, "application/json")
            .header(
                axum::http::header::COOKIE,
                format!("{}=tkn", reasonix_serve::gate::TOKEN_COOKIE),
            )
            .body(Body::from(b"{not json".to_vec()))
            .unwrap();
        let response = fix
            .router
            .clone()
            .oneshot(request)
            .await
            .expect("router call");
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
            .await
            .unwrap();
        let json: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(status, StatusCode::BAD_REQUEST, "{route} answered {status}");
        assert_eq!(json["code"], reasonix_serve::refuse::BAD_BODY);
        assert!(
            !fix.transcript.with_extension("jsonl.meta").exists(),
            "{route} wrote a sidecar for a body it refused"
        );
    }
}

#[tokio::test]
async fn exporting_a_listed_conversation_answers_200_with_its_own_bytes() {
    let fix = surface(".tree-flags-export");
    rewrite(&fix, "a saved turn", false);
    let (status, json) = post(
        &fix,
        "/tree/sessions/export",
        serde_json::json!({ "path": path_value(&fix) }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "export answered {status}");
    assert_eq!(json["name"], "20261117-120000.000000000-model");
    assert_eq!(
        json["content"].as_str().expect("content is a string"),
        std::fs::read_to_string(&fix.transcript).expect("the transcript reads")
    );
}

#[tokio::test]
async fn a_composition_bound_conversation_exports_the_native_archive() {
    let fix = surface(".tree-flags-export-bound");
    rewrite(&fix, "the stable prefix", true);
    let (status, json) = post(
        &fix,
        "/tree/sessions/export",
        serde_json::json!({ "path": path_value(&fix) }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "export answered {status}");
    let content = json["content"].as_str().expect("content is a string");
    assert_ne!(
        content,
        std::fs::read_to_string(&fix.transcript).expect("the transcript reads"),
        "a bound session must not export the transcript it holds"
    );
    let envelope: serde_json::Value =
        serde_json::from_str(content).expect("the archive is one JSON document");
    assert_eq!(envelope["format"], "reasonix-native-session");
}

#[tokio::test]
async fn an_undecodable_checkpoint_byte_reaches_the_window_as_replacement_text() {
    let fix = surface(".tree-flags-export-lossy");
    rewrite(&fix, "a saved turn", false);
    std::fs::write(
        &fix.transcript,
        [
            b"{\"role\":\"user\",\"content\":\"".as_slice(),
            b"\xff bad",
            b"\"}\n",
        ]
        .concat(),
    )
    .expect("a transcript holding an undecodable byte");
    let (status, json) = post(
        &fix,
        "/tree/sessions/export",
        serde_json::json!({ "path": path_value(&fix) }),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::OK,
        "Go's string(content) is lossy, so an undecodable byte is never a 500"
    );
    assert_eq!(
        json["content"],
        "{\"role\":\"user\",\"content\":\"\u{fffd} bad\"}\n"
    );
}

#[tokio::test]
async fn exporting_a_directory_in_the_transcript_slot_is_refused_outside_the_workspace() {
    let fix = surface(".tree-flags-export-dir");
    let slot = session_dir_for(&fix.state_root, &fix.workspace)
        .join("20261117-120001.000000000-dir.jsonl");
    std::fs::create_dir(&slot).expect("a directory in the slot");
    let (status, json) = post(
        &fix,
        "/tree/sessions/export",
        serde_json::json!({ "path": slot.to_string_lossy() }),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(
        json["code"],
        reasonix_serve::refuse::SESSION_OUTSIDE_WORKSPACE
    );
}

#[tokio::test]
async fn a_path_whose_base_is_a_parent_directory_is_refused_as_a_bad_path() {
    let fix = surface(".tree-flags-export-parent");
    let dir = session_dir_for(&fix.state_root, &fix.workspace);
    let up = dir.join(std::path::MAIN_SEPARATOR_STR).join("..");
    let (status, json) = post(
        &fix,
        "/tree/sessions/export",
        serde_json::json!({ "path": up.to_string_lossy() }),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(json["code"], reasonix_serve::refuse::SESSION_BAD_PATH);
}

#[tokio::test]
async fn a_held_and_unprovable_session_refuses_the_archive_as_running() {
    let fix = surface(".tree-flags-running");
    // An adopted runtime carries no turn group, so the hub cannot prove the
    // turn idle: Go's `busy()` is a 409, and nothing is written.
    struct Held(PathBuf);
    impl reasonix_session::controller::Controller for Held {
        fn session_path(&self) -> String {
            self.0.to_string_lossy().into_owned()
        }
        fn session_dir(&self) -> String {
            self.0
                .parent()
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_default()
        }
        fn workspace_root(&self) -> String {
            String::new()
        }
    }
    let hub = Arc::new(Hub::new(HubPaths {
        state_root: fix.state_root.clone(),
    }));
    hub.adopt(
        reasonix_session::model::RuntimeId("r1".to_owned()),
        Arc::new(Held(fix.transcript.clone())),
        None,
    );
    let router = build_router(
        hub,
        RouterConfig {
            token: "tkn".to_owned(),
            origin: String::new(),
            page_dir: None,
            ..RouterConfig::default()
        },
    );
    let held = Surface {
        router,
        state_root: fix.state_root.clone(),
        workspace: fix.workspace.clone(),
        transcript: fix.transcript.clone(),
        _scratch: fix._scratch,
    };
    let (status, json) = post(
        &held,
        "/tree/sessions/archive",
        serde_json::json!({ "path": path_value(&held), "archived": true }),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(json["code"], reasonix_serve::refuse::SESSION_RUNNING);
    assert_eq!(
        json["params"],
        serde_json::Value::Null,
        "Go sends params {{n}}; the shell sentence has no placeholder"
    );
    assert!(meta(&held).is_none(), "a refused archive wrote nothing");
}

#[tokio::test]
async fn a_wrong_method_on_a_flag_route_answers_the_typed_405() {
    let fix = surface(".tree-flags-method");
    for route in [
        "/tree/sessions/pin",
        "/tree/sessions/pins",
        "/tree/sessions/export",
    ] {
        let (status, headers, _) = call(&fix, Method::GET, route, None).await;
        assert_eq!(
            status,
            StatusCode::METHOD_NOT_ALLOWED,
            "{route} answered a GET"
        );
        assert_eq!(
            headers
                .get(axum::http::header::CONTENT_TYPE)
                .map(|v| v.to_str().unwrap()),
            Some("application/json; charset=utf-8"),
            "{route} sent a body-less 405 the window cannot classify"
        );
    }
}

// ---------------------------------------------------------------------------
// HOST-090: the rename, the step move, and the /tree/events stream the
// Studio window drives (Go hub_title.go:60, session_order.go:110, hub_sync.go:37).
// ---------------------------------------------------------------------------

fn titles_path(fix: &Surface) -> PathBuf {
    fix.transcript
        .parent()
        .expect("the transcript has a parent")
        .join(".session-titles.json")
}

fn transcript_name(fix: &Surface) -> String {
    fix.transcript
        .file_name()
        .expect("a transcript name")
        .to_string_lossy()
        .into_owned()
}

fn title_cache(fix: &Surface) -> reasonix_session::title::TitleCache {
    reasonix_session::title::TitleCache::new(fix.transcript.parent().unwrap())
}

async fn rename(
    fix: &Surface,
    path: &str,
    title: serde_json::Value,
) -> (StatusCode, serde_json::Value) {
    post(
        fix,
        "/tree/sessions/rename",
        serde_json::json!({ "path": path, "title": title }),
    )
    .await
}

/// The fixture transcript plus two more listed conversations, all four
/// placed: fixture=512, a=1024, b=2048, c=4096. compare_sessions orders
/// placed rows by rank alone, so the listing reads fixture, a, b, c whatever
/// the file timestamps are.
fn placed_trio(fix: &Surface) -> (PathBuf, PathBuf, PathBuf) {
    reasonix_state::sessionstore::branch::set_session_rank(&fix.transcript, 512.0)
        .expect("place the fixture row");
    let dir = session_dir_for(&fix.state_root, &fix.workspace);
    let a = dir.join("20261117-120001.000000000-alpha.jsonl");
    let b = dir.join("20261117-120002.000000000-beta.jsonl");
    let c = dir.join("20261117-120003.000000000-gamma.jsonl");
    for p in [&a, &b, &c] {
        std::fs::write(p, "{\"role\":\"user\",\"content\":\"a saved turn\"}\n")
            .expect("seed a listed transcript");
    }
    for (p, rank) in [(&a, 1024.0), (&b, 2048.0), (&c, 4096.0)] {
        reasonix_state::sessionstore::branch::set_session_rank(p, rank)
            .expect("seed a placed rank");
    }
    (a, b, c)
}

fn rank_of(path: &Path) -> f64 {
    reasonix_state::sessionstore::branch::load_branch_meta(path)
        .expect("the sidecar reads")
        .expect("the placed row has a sidecar")
        .manual_rank
}

#[tokio::test]
async fn renaming_a_listed_conversation_writes_the_explicit_title_everywhere() {
    let fix = surface(".tree-rename");
    accepted(
        &fix,
        "/tree/sessions/rename",
        serde_json::json!({ "path": path_value(&fix), "title": "  Renamed  " }),
    )
    .await;
    // Go trims the title before either write takes it (hub_title.go:67).
    assert_eq!(
        meta(&fix).expect("rename wrote a sidecar").custom_title,
        "Renamed"
    );
    let titles: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(titles_path(&fix)).expect("sidecar bytes"))
            .expect("the title sidecar parses");
    let entry = &titles[transcript_name(&fix)];
    assert_eq!(entry["title"], "Renamed");
    assert_eq!(entry["explicit"], true);
    assert!(
        entry.get("source_hash").is_none(),
        "an explicit entry carries no generated-source hash"
    );
    // The read side answers the explicit title with no custom title in play.
    assert_eq!(
        title_cache(&fix).display(&transcript_name(&fix), "src", 0, ""),
        "Renamed"
    );
}

#[tokio::test]
async fn a_rename_rewrites_the_sidecar_whole_and_keeps_the_old_shapes() {
    let fix = surface(".tree-rename-compat");
    // One entry in each pre-rename shape Go's writer left behind: a generated
    // title tied by mod time, and one tied by source hash.
    let hash = reasonix_session::title::source_hash("find me");
    std::fs::write(
        titles_path(&fix),
        serde_json::json!({
            "mod-shaped.jsonl": { "title": "From mod", "mod": 42 },
            "hash-shaped.jsonl": { "title": "From hash", "source_hash": hash },
        })
        .to_string(),
    )
    .expect("seed the old-shape sidecar");

    accepted(
        &fix,
        "/tree/sessions/rename",
        serde_json::json!({ "path": path_value(&fix), "title": "Renamed" }),
    )
    .await;

    let titles: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(titles_path(&fix)).expect("the rewritten sidecar"),
    )
    .expect("the rewritten sidecar parses");
    let kept = &titles["mod-shaped.jsonl"];
    assert_eq!(kept["title"], "From mod");
    assert_eq!(kept["mod"], 42);
    assert!(
        kept.get("explicit").is_none(),
        "an entry that never carried explicit must not grow one on rewrite"
    );
    let hash_entry = &titles["hash-shaped.jsonl"];
    assert_eq!(hash_entry["source_hash"], hash);
    assert!(
        hash_entry.get("explicit").is_none(),
        "the rewrite must not read a generated entry as explicit"
    );
    // Both old shapes still answer through the read side after the rewrite.
    assert_eq!(
        title_cache(&fix).display("mod-shaped.jsonl", "src", 42, ""),
        "From mod"
    );
    assert_eq!(
        title_cache(&fix).display("hash-shaped.jsonl", "find me", 0, ""),
        "From hash"
    );
}

#[tokio::test]
async fn an_empty_title_clears_the_explicit_entry_and_the_custom_title() {
    let fix = surface(".tree-rename-clear");
    accepted(
        &fix,
        "/tree/sessions/rename",
        serde_json::json!({ "path": path_value(&fix), "title": "Renamed" }),
    )
    .await;
    accepted(
        &fix,
        "/tree/sessions/rename",
        serde_json::json!({ "path": path_value(&fix), "title": "" }),
    )
    .await;
    let titles: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(titles_path(&fix)).expect("the sidecar survives a clear"),
    )
    .expect("the sidecar parses");
    assert!(
        titles.get(transcript_name(&fix)).is_none(),
        "Go clearExplicit removes the explicit entry"
    );
    assert_eq!(
        meta(&fix).expect("the meta survives").custom_title,
        "",
        "the branch meta's custom title clears either way"
    );
    // A clear on a conversation that never carried a title answers the same.
    accepted(
        &fix,
        "/tree/sessions/rename",
        serde_json::json!({ "path": path_value(&fix), "title": "   " }),
    )
    .await;
    assert_eq!(meta(&fix).expect("the meta survives").custom_title, "");
}

#[tokio::test]
async fn renaming_a_transcript_that_is_not_there_answers_the_plain_404() {
    let fix = surface(".tree-rename-missing");
    let ghost = fix
        .transcript
        .parent()
        .unwrap()
        .join("20261117-130000.000000000-ghost.jsonl");
    let (status, headers, bytes) = call(
        &fix,
        Method::POST,
        "/tree/sessions/rename",
        Some(serde_json::json!({ "path": ghost.to_string_lossy(), "title": "x" })),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(
        headers
            .get(axum::http::header::CONTENT_TYPE)
            .map(|v| v.to_str().unwrap()),
        Some("text/plain; charset=utf-8"),
        "Go's titleRequest 404 is a plain http.Error, no code"
    );
    assert!(
        !bytes.is_empty(),
        "the EvalSymlinks detail rides as the plain text"
    );
    assert!(
        !titles_path(&fix).exists(),
        "a refused rename wrote no sidecar"
    );
}

#[tokio::test]
async fn a_rename_without_a_title_is_the_shared_bad_body() {
    let fix = surface(".tree-rename-notitle");
    let (status, json) = post(
        &fix,
        "/tree/sessions/rename",
        serde_json::json!({ "path": path_value(&fix) }),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(json["code"], reasonix_serve::refuse::BAD_BODY);
}

#[tokio::test]
async fn a_name_that_is_not_a_transcript_refuses_the_rename_as_a_bad_path() {
    let fix = surface(".tree-rename-badpath");
    let (status, json) = rename(&fix, "", serde_json::json!("x")).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(json["code"], reasonix_serve::refuse::SESSION_BAD_PATH);
}

#[tokio::test]
async fn moving_a_placed_conversation_up_takes_the_midpoint() {
    let fix = surface(".tree-move-mid");
    let (a, b, c) = placed_trio(&fix);
    accepted(
        &fix,
        "/tree/sessions/move",
        serde_json::json!({ "path": b.to_string_lossy(), "direction": -1 }),
    )
    .await;
    // Only the moved row changes: every neighbour is placed and there is
    // room, so b lands midway between 512 and 1024 (session_order.go:83).
    assert_eq!(rank_of(&b), 768.0);
    assert_eq!(rank_of(&fix.transcript), 512.0);
    assert_eq!(rank_of(&a), 1024.0);
    assert_eq!(rank_of(&c), 4096.0);
}

#[tokio::test]
async fn a_move_with_an_unplaced_neighbour_renumbers_the_group() {
    let fix = surface(".tree-move-renumber");
    reasonix_state::sessionstore::branch::set_session_rank(&fix.transcript, 4096.0)
        .expect("place the fixture row");
    let dir = session_dir_for(&fix.state_root, &fix.workspace);
    let a = dir.join("20261117-120004.000000000-alpha.jsonl");
    let b = dir.join("20261117-120005.000000000-beta.jsonl");
    let c = dir.join("20261117-120006.000000000-gamma.jsonl");
    for p in [&a, &b, &c] {
        std::fs::write(p, "{\"role\":\"user\",\"content\":\"a saved turn\"}\n")
            .expect("seed a listed transcript");
    }
    reasonix_state::sessionstore::branch::set_session_rank(&a, 1024.0)
        .expect("seed the placed rank");
    reasonix_state::sessionstore::branch::set_session_rank(&b, 2048.0)
        .expect("seed the placed rank");
    // c is never placed, so it lists first (compareSessions): c, a, b,
    // fixture. One step down renumbers the whole group into its new order —
    // a midpoint needs every neighbour placed, and c has no rank.
    accepted(
        &fix,
        "/tree/sessions/move",
        serde_json::json!({ "path": c.to_string_lossy(), "direction": 1 }),
    )
    .await;
    assert_eq!(rank_of(&c), 2048.0, "the moved row takes its new slot");
    assert_eq!(rank_of(&b), 3072.0, "the displaced row moves down a step");
    assert_eq!(rank_of(&a), 1024.0, "the unchanged head is not rewritten");
    assert_eq!(rank_of(&fix.transcript), 4096.0, "the tail keeps its rank");
}

#[tokio::test]
async fn moving_the_top_conversation_up_answers_204_and_writes_nothing() {
    let fix = surface(".tree-move-edge");
    let (a, b, c) = placed_trio(&fix);
    accepted(
        &fix,
        "/tree/sessions/move",
        serde_json::json!({ "path": path_value(&fix), "direction": -1 }),
    )
    .await;
    assert_eq!(rank_of(&fix.transcript), 512.0);
    assert_eq!(rank_of(&a), 1024.0);
    assert_eq!(rank_of(&b), 2048.0);
    assert_eq!(rank_of(&c), 4096.0);
}

#[tokio::test]
async fn a_direction_that_is_not_a_step_is_refused_as_a_bad_value() {
    let fix = surface(".tree-move-direction");
    for direction in [0i64, 2, -2] {
        let (status, json) = post(
            &fix,
            "/tree/sessions/move",
            serde_json::json!({ "path": path_value(&fix), "direction": direction }),
        )
        .await;
        assert_eq!(
            status,
            StatusCode::BAD_REQUEST,
            "direction {direction} answered {status}"
        );
        assert_eq!(json["code"], reasonix_serve::refuse::BAD_VALUE);
        assert_eq!(json["params"]["field"], "direction");
        assert_eq!(
            json["params"]["allowed"],
            serde_json::json!(["-1", "1"]),
            "the shell's sentence interpolates the two steps"
        );
    }
}

#[tokio::test]
async fn a_move_of_an_unlisted_transcript_is_refused_outside_the_workspace() {
    let fix = surface(".tree-move-outside");
    let foreign = session_dir_for(&fix.state_root, "C:/somewhere/else");
    std::fs::create_dir_all(&foreign).unwrap();
    let foreign = foreign.join("20261117-120000.000000000-other.jsonl");
    std::fs::write(&foreign, "{\"role\":\"user\",\"content\":\"elsewhere\"}\n").unwrap();
    let (status, json) = post(
        &fix,
        "/tree/sessions/move",
        serde_json::json!({ "path": foreign.to_string_lossy(), "direction": 1 }),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(
        json["code"],
        reasonix_serve::refuse::SESSION_OUTSIDE_WORKSPACE
    );
}

#[tokio::test]
async fn a_wrong_method_on_the_new_flag_routes_answers_the_typed_405() {
    let fix = surface(".tree-move-method");
    // An empty POST reads as an empty body at the handler, so the method
    // probe for the POST-only flags is a GET; /tree/events is GET-only.
    for (method, route) in [
        (Method::GET, "/tree/sessions/move"),
        (Method::GET, "/tree/sessions/move-to"),
        (Method::GET, "/tree/sessions/rename"),
        (Method::POST, "/tree/events"),
    ] {
        let (status, headers, _) = call(&fix, method.clone(), route, None).await;
        assert_eq!(
            status,
            StatusCode::METHOD_NOT_ALLOWED,
            "{route} answered a {method}"
        );
        assert_eq!(
            headers
                .get(axum::http::header::CONTENT_TYPE)
                .map(|v| v.to_str().unwrap()),
            Some("application/json; charset=utf-8")
        );
    }
}

/// Opens `/tree/events` through the real router and hands the body stream
/// back, so a test reads frames while it fires writes on the sibling mounts.
async fn open_tree_events(fix: &Surface) -> axum::response::Response {
    let request = Request::builder()
        .method(Method::GET)
        .uri("/tree/events")
        .header(
            axum::http::header::COOKIE,
            format!("{}=tkn", reasonix_serve::gate::TOKEN_COOKIE),
        )
        .body(Body::empty())
        .unwrap();
    let response = fix
        .router
        .clone()
        .oneshot(request)
        .await
        .expect("router call");
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response
            .headers()
            .get(axum::http::header::CONTENT_TYPE)
            .map(|v| v.to_str().unwrap()),
        Some("text/event-stream")
    );
    response
}

async fn next_bytes(
    stream: &mut (impl tokio_stream::Stream<Item = Result<bytes::Bytes, axum::Error>> + Unpin),
) -> bytes::Bytes {
    use tokio_stream::StreamExt as _;
    tokio::time::timeout(std::time::Duration::from_secs(2), stream.next())
        .await
        .expect("timed out waiting for a frame")
        .expect("the stream ended early")
        .expect("frame bytes")
}

#[tokio::test]
async fn tree_events_carries_the_notice_a_tree_write_publishes() {
    let fix = surface(".tree-events-live");
    let mut stream = open_tree_events(&fix).await.into_body().into_data_stream();
    assert_eq!(
        next_bytes(&mut stream).await,
        bytes::Bytes::from_static(b": connected\n\n")
    );
    assert_eq!(
        next_bytes(&mut stream).await,
        bytes::Bytes::from_static(b"data: {\"kind\":\"stream_watermark\",\"seq\":0}\n\n")
    );
    // A tree write on the sibling mount publishes the hub notice (Go
    // treeChanged through watchTreeWrites): the stream carries it numbered.
    accepted(
        &fix,
        "/tree/sessions/pin",
        serde_json::json!({ "path": path_value(&fix), "pinned": true }),
    )
    .await;
    let frame = next_bytes(&mut stream).await;
    let text = String::from_utf8_lossy(&frame).into_owned();
    assert!(
        text.starts_with("id: 1\ndata: "),
        "the notice is numbered: {text}"
    );
    assert!(text.contains("\"kind\":\"notice\""), "{text}");
    assert!(text.contains("\"code\":\"session_tree_changed\""), "{text}");
}

#[tokio::test]
async fn tree_events_replays_the_gap_a_reconnecting_client_names() {
    let fix = surface(".tree-events-resume");
    // Two writes: the notices number 1 and 2, and the log holds both.
    accepted(
        &fix,
        "/tree/sessions/pin",
        serde_json::json!({ "path": path_value(&fix), "pinned": true }),
    )
    .await;
    accepted(
        &fix,
        "/tree/sessions/pin",
        serde_json::json!({ "path": path_value(&fix), "pinned": false }),
    )
    .await;
    let request = Request::builder()
        .method(Method::GET)
        .uri("/tree/events?lastEventId=1")
        .header(
            axum::http::header::COOKIE,
            format!("{}=tkn", reasonix_serve::gate::TOKEN_COOKIE),
        )
        .body(Body::empty())
        .unwrap();
    let response = fix
        .router
        .clone()
        .oneshot(request)
        .await
        .expect("router call");
    assert_eq!(response.status(), StatusCode::OK);
    let mut stream = response.into_body().into_data_stream();
    assert_eq!(
        next_bytes(&mut stream).await,
        bytes::Bytes::from_static(b": connected\n\n")
    );
    // The client had frame 1; the notice it missed (2) replays, then the
    // position frame states where the live stream starts.
    let missed = next_bytes(&mut stream).await;
    let text = String::from_utf8_lossy(&missed).into_owned();
    assert!(text.starts_with("id: 2\ndata: "), "{text}");
    assert!(text.contains("\"code\":\"session_tree_changed\""), "{text}");
    let mark = next_bytes(&mut stream).await;
    assert_eq!(
        mark.as_ref(),
        &b"data: {\"kind\":\"stream_watermark\",\"seq\":2}\n\n"[..]
    );
}

// ---------------------------------------------------------------------------
// HOST-092: the cross-project move — `POST /tree/sessions/move-to`, its
// refusal ladder, the two-field answer, and the notice the write publishes.

/// Remembers a second, empty project so the move has a known target.
fn add_known_workspace(fix: &Surface, tag: &str) -> String {
    let dir = fix._scratch.path().join(tag);
    std::fs::create_dir_all(&dir).expect("create the target project");
    let dir = std::path::absolute(&dir)
        .expect("absolute target")
        .to_string_lossy()
        .into_owned();
    let list = reasonix_state::workspacelist::workspaces_file(&fix.state_root);
    std::fs::write(
        &list,
        serde_json::json!({
            "paths": [fix.workspace.clone(), dir.clone()],
            "launch": fix.workspace.clone(),
        })
        .to_string(),
    )
    .expect("widen the remembered list");
    dir
}

/// Rewrites the fixture's transcript through the store's own writer, so the
/// move has a system message to strip and a conversation to carry.
fn reseed_conversation(fix: &Surface) {
    std::fs::remove_file(&fix.transcript).expect("the seeded transcript goes first");
    let session = reasonix_state::sessionstore::session::Session::new("old project instructions");
    session.add(reasonix_contract::provider::Message {
        role: reasonix_contract::provider::Role::USER,
        content: "keep me".to_owned(),
        ..Default::default()
    });
    session.add(reasonix_contract::provider::Message {
        role: reasonix_contract::provider::Role::ASSISTANT,
        content: "done".to_owned(),
        ..Default::default()
    });
    session
        .save(&fix.transcript.to_string_lossy())
        .expect("reseed through the writer");
}

#[tokio::test]
async fn move_to_carries_the_conversation_and_answers_the_two_fields() {
    let fix = surface(".tree-flags-moveto");
    reseed_conversation(&fix);
    let target = add_known_workspace(&fix, "second");

    let (status, json) = post(
        &fix,
        "/tree/sessions/move-to",
        serde_json::json!({ "path": path_value(&fix), "target": target }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "the move answered {status}");
    assert_eq!(json["originalRemoved"], serde_json::json!(true));
    let arrived = json["path"].as_str().expect("the arrived path").to_owned();
    let arrived_path = PathBuf::from(&arrived);
    assert!(
        arrived_path.starts_with(session_dir_for(&fix.state_root, &target)),
        "the copy landed outside the target's session dir: {arrived}"
    );
    assert!(!fix.transcript.exists(), "the original left with the move");

    let (carried, _state, intact) =
        reasonix_state::sessionstore::display_read_model::load_session_display_messages(
            &arrived_path,
        )
        .expect("the copy reads back");
    assert!(intact);
    let roles: Vec<_> = carried.iter().map(|m| m.role.clone()).collect();
    assert_eq!(
        roles,
        vec![
            reasonix_contract::provider::Role::USER,
            reasonix_contract::provider::Role::ASSISTANT
        ]
    );
    assert_eq!(carried[0].content, "keep me");

    let reader = Hub::new(HubPaths {
        state_root: fix.state_root.clone(),
    });
    assert!(
        reader
            .listed_session_paths()
            .values()
            .any(|path| path == &arrived_path),
        "the arrived conversation is not listed under the target"
    );
}

#[tokio::test]
async fn the_move_to_arrives_whose_original_would_not_leave() {
    let fix = surface(".tree-flags-moveto-stubborn");
    reseed_conversation(&fix);
    let target = add_known_workspace(&fix, "second");
    // A non-empty directory parked in a regular sidecar's slot resists every
    // removal os.Remove semantics allow, on either platform.
    let stubborn = reasonix_state::store::session_goal_state(&fix.transcript);
    std::fs::create_dir_all(&stubborn).expect("stage the survivor");
    std::fs::write(stubborn.join("blocker.json"), b"{}").expect("fill it");

    let (status, json) = post(
        &fix,
        "/tree/sessions/move-to",
        serde_json::json!({ "path": path_value(&fix), "target": target }),
    )
    .await;
    // Go answers this arm 200: the conversation is readable at the target,
    // and only the removal flag says the source is not fully gone.
    assert_eq!(status, StatusCode::OK, "the move answered {status}");
    assert_eq!(json["originalRemoved"], serde_json::json!(false));
    let arrived = PathBuf::from(json["path"].as_str().expect("the arrived path"));
    assert!(arrived.exists(), "the copy arrived");
    assert!(stubborn.exists(), "the staged survivor stayed");
}

#[tokio::test]
async fn move_to_refuses_a_body_without_the_target() {
    let fix = surface(".tree-flags-moveto-body");
    let request = Request::builder()
        .method(Method::POST)
        .uri("/tree/sessions/move-to")
        .header(axum::http::header::CONTENT_TYPE, "application/json")
        .header(
            axum::http::header::COOKIE,
            format!("{}=tkn", reasonix_serve::gate::TOKEN_COOKIE),
        )
        .body(Body::from(b"{not json".to_vec()))
        .unwrap();
    let response = fix.router.clone().oneshot(request).await.expect("call");
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .unwrap();
    let json: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(json["code"], reasonix_serve::refuse::BAD_BODY);

    for target in [serde_json::Value::Null, serde_json::json!("  ")] {
        let mut body = serde_json::json!({ "path": path_value(&fix) });
        if !target.is_null() {
            body["target"] = target;
        }
        let (status, json) = post(&fix, "/tree/sessions/move-to", body).await;
        assert_eq!(
            status,
            StatusCode::BAD_REQUEST,
            "the move answered {status}"
        );
        assert_eq!(json["code"], reasonix_serve::refuse::MISSING_FIELD);
        assert_eq!(json["params"]["field"], "target");
    }
}

#[tokio::test]
async fn move_to_walks_the_path_and_workspace_refusals() {
    let fix = surface(".tree-flags-moveto-ladder");
    let target = add_known_workspace(&fix, "second");

    let sidecar = session_dir_for(&fix.state_root, &fix.workspace).join("chat.events.jsonl");
    std::fs::write(&sidecar, "{}\n").unwrap();
    let (status, json) = post(
        &fix,
        "/tree/sessions/move-to",
        serde_json::json!({ "path": sidecar.to_string_lossy(), "target": target }),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "answered {status}");
    assert_eq!(json["code"], reasonix_serve::refuse::SESSION_BAD_PATH);

    let foreign = session_dir_for(&fix.state_root, "C:/somewhere/else");
    std::fs::create_dir_all(&foreign).unwrap();
    let foreign = foreign.join("20261117-120000.000000000-other.jsonl");
    std::fs::write(&foreign, "{\"role\":\"user\",\"content\":\"elsewhere\"}\n").unwrap();
    let (status, json) = post(
        &fix,
        "/tree/sessions/move-to",
        serde_json::json!({ "path": foreign.to_string_lossy(), "target": target }),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "answered {status}");
    assert_eq!(
        json["code"],
        reasonix_serve::refuse::SESSION_OUTSIDE_WORKSPACE
    );
    assert!(foreign.exists(), "a refused move touched nothing");

    // The text is compared against remembered roots only; a folder the hub
    // does not know never reaches the file system.
    let (status, json) = post(
        &fix,
        "/tree/sessions/move-to",
        serde_json::json!({ "path": path_value(&fix), "target": "C:/nobody/remembers" }),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "answered {status}");
    assert_eq!(json["code"], reasonix_serve::refuse::WORKSPACE_UNKNOWN);
    assert!(
        fix.transcript.exists(),
        "an unknown target must leave the conversation alone"
    );
}

#[tokio::test]
async fn a_move_into_its_own_project_is_refused_as_the_same_project() {
    let fix = surface(".tree-flags-moveto-same");
    let (status, json) = post(
        &fix,
        "/tree/sessions/move-to",
        serde_json::json!({ "path": path_value(&fix), "target": fix.workspace.clone() }),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "answered {status}");
    assert_eq!(json["code"], reasonix_serve::refuse::SESSION_SAME_PROJECT);
    assert!(
        fix.transcript.exists(),
        "a same-project refusal moved nothing"
    );
}

#[tokio::test]
async fn a_foreign_holder_is_named_and_a_local_write_is_not() {
    let fix = surface(".tree-flags-moveto-heldby");
    let target = add_known_workspace(&fix, "second");
    let text = path_value(&fix);
    let lease = reasonix_state::sessionstore::session_lease::try_acquire_session_lease(&text)
        .expect("take the lease the move must refuse");
    reasonix_state::sessionstore::session_lease::save_session_lease_info(
        &text,
        &reasonix_state::sessionstore::session_lease::SessionLeaseInfo {
            session_path: text.clone(),
            writer_id: "writer-elsewhere".to_owned(),
            pid: 4242,
            hostname: "other-box".to_owned(),
            acquired_at: reasonix_state::sessionstore::eventlog::record::CreatedAt::now(),
        },
    )
    .expect("seed the foreign holder");

    let (status, json) = post(
        &fix,
        "/tree/sessions/move-to",
        serde_json::json!({ "path": text, "target": target }),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "answered {status}");
    assert_eq!(json["code"], reasonix_serve::refuse::SESSION_MOVE_HELD_BY);
    assert_eq!(json["params"]["pid"], 4242);
    assert_eq!(json["params"]["host"], "other-box");
    assert!(
        fix.transcript.exists(),
        "a held conversation was moved out from under its holder"
    );
    lease.release();

    let fix = surface(".tree-flags-moveto-held");
    let target = add_known_workspace(&fix, "second");
    let text = path_value(&fix);
    let lease = reasonix_state::sessionstore::session_lease::try_acquire_session_lease(&text)
        .expect("take this process's own lease");
    let (status, json) = post(
        &fix,
        "/tree/sessions/move-to",
        serde_json::json!({ "path": text, "target": target }),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "answered {status}");
    assert_eq!(json["code"], reasonix_serve::refuse::SESSION_MOVE_HELD);
    assert_eq!(json["params"], serde_json::Value::Null);
    assert!(fix.transcript.exists(), "a held conversation moved anyway");
    lease.release();
}

#[tokio::test]
async fn an_open_window_refuses_the_move_before_the_store_does() {
    let fix = surface(".tree-flags-moveto-open");
    struct Held(PathBuf);
    impl reasonix_session::controller::Controller for Held {
        fn session_path(&self) -> String {
            self.0.to_string_lossy().into_owned()
        }
        fn session_dir(&self) -> String {
            self.0
                .parent()
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_default()
        }
        fn workspace_root(&self) -> String {
            String::new()
        }
    }
    let hub = Arc::new(Hub::new(HubPaths {
        state_root: fix.state_root.clone(),
    }));
    hub.adopt(
        reasonix_session::model::RuntimeId("r1".to_owned()),
        Arc::new(Held(fix.transcript.clone())),
        None,
    );
    let router = build_router(
        hub,
        RouterConfig {
            token: "tkn".to_owned(),
            origin: String::new(),
            page_dir: None,
            ..RouterConfig::default()
        },
    );
    let held = Surface {
        router,
        state_root: fix.state_root.clone(),
        workspace: fix.workspace.clone(),
        transcript: fix.transcript.clone(),
        _scratch: fix._scratch,
    };
    let target = add_known_workspace(&held, "second");
    let (status, json) = post(
        &held,
        "/tree/sessions/move-to",
        serde_json::json!({ "path": path_value(&held), "target": target }),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "answered {status}");
    assert_eq!(json["code"], reasonix_serve::refuse::SESSION_MOVE_OPEN);
    assert!(
        held.transcript.exists(),
        "a conversation open in a window was pulled out"
    );
    let arrivals = std::fs::read_dir(session_dir_for(&held.state_root, &target));
    assert!(
        arrivals.is_err() || arrivals.unwrap().next().is_none(),
        "the refusal left nothing at the target"
    );
}

#[tokio::test]
async fn an_incomplete_record_and_a_bound_composition_refuse_the_move() {
    let fix = surface(".tree-flags-moveto-damaged");
    reseed_conversation(&fix);
    let target = add_known_workspace(&fix, "second");
    let log = reasonix_state::store::session_event_log(&fix.transcript);
    let mut torn = std::fs::read(&log).expect("the writer left an event log");
    torn.extend_from_slice(b"{\"schema_version\":1,\"type\":\"app");
    std::fs::write(&log, &torn).expect("tear the log");
    let (status, json) = post(
        &fix,
        "/tree/sessions/move-to",
        serde_json::json!({ "path": path_value(&fix), "target": target }),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "answered {status}");
    assert_eq!(json["code"], reasonix_serve::refuse::SESSION_UNREADABLE);
    assert!(fix.transcript.exists(), "an unreadable record moved anyway");

    let fix = surface(".tree-flags-moveto-bound");
    let target = add_known_workspace(&fix, "second");
    rewrite(&fix, "old project instructions", true);
    let (status, json) = post(
        &fix,
        "/tree/sessions/move-to",
        serde_json::json!({ "path": path_value(&fix), "target": target }),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "answered {status}");
    assert_eq!(json["code"], reasonix_serve::refuse::PRESET_WORKSPACE_BOUND);
    assert!(
        fix.transcript.exists(),
        "a bound composition crossed its project's grant"
    );
}

#[tokio::test]
async fn tree_events_carries_the_notice_a_move_to_publishes() {
    let fix = surface(".tree-events-moveto");
    reseed_conversation(&fix);
    let target = add_known_workspace(&fix, "second");
    let mut stream = open_tree_events(&fix).await.into_body().into_data_stream();
    assert_eq!(
        next_bytes(&mut stream).await,
        bytes::Bytes::from_static(b": connected\n\n")
    );
    assert_eq!(
        next_bytes(&mut stream).await,
        bytes::Bytes::from_static(b"data: {\"kind\":\"stream_watermark\",\"seq\":0}\n\n")
    );
    let (status, _) = post(
        &fix,
        "/tree/sessions/move-to",
        serde_json::json!({ "path": path_value(&fix), "target": target }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "the move answered {status}");
    let frame = next_bytes(&mut stream).await;
    let text = String::from_utf8_lossy(&frame).into_owned();
    assert!(
        text.starts_with("id: 1\ndata: "),
        "the notice is numbered: {text}"
    );
    assert!(text.contains("\"kind\":\"notice\""), "{text}");
    assert!(text.contains("\"code\":\"session_tree_changed\""), "{text}");
}
