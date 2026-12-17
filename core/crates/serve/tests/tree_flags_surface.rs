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
