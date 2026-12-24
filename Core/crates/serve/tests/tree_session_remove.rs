//! `POST /tree/sessions/remove` against the production router (HOST-074): Go's
//! ordered erase machine over one listed transcript (serve/hub_tree.go:432-497).
//! The arm order is the port, so the assertions are about what is left on disk
//! when a later arm refuses, not only about the status a refusal carries.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::body::Body;
use axum::http::{HeaderMap, Method, Request, StatusCode};
use reasonix_config::RootEnv;
use reasonix_config::paths::DirEnv;
use reasonix_serve::router::{RouterConfig, build_router, tree_write};
use reasonix_session::hub::{Hub, HubPaths};
use reasonix_session::paths::session_dir_for;
use reasonix_state::sessionstore::branch::{BranchMeta, branch_id, load_branch_meta};
use reasonix_state::sessionstore::eventlog::record::CreatedAt;
use reasonix_state::sessionstore::eventlog::writer_id::digest_string;
use reasonix_state::sessionstore::session::{Session, digest_session_messages, load_session};
use reasonix_state::store::naming;
use tempfile::TempDir;
use tower::ServiceExt as _;

const REMOVE: &str = "/tree/sessions/remove";

struct Surface {
    router: axum::Router,
    hub: Arc<Hub>,
    state_root: PathBuf,
    dir: PathBuf,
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
        .expect("create tree-remove test temp dir")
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

/// A hub whose one remembered workspace lists the lead transcript, with the
/// sidecars a delete owes gone or kept as the test says.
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
    let transcript = dir.join("20261117-120000.000000000-lead.jsonl");
    let session = Session::new("the stable prefix");
    session.add(user("first"));
    session.add(assistant("reply"));
    session
        .save(&transcript.to_string_lossy())
        .expect("seed the lead transcript");

    let hub = Arc::new(Hub::new(HubPaths {
        state_root: state_root.clone(),
    }));
    assert!(
        hub.listed_session_paths()
            .contains_key(&canonical(&transcript)),
        "the fixture must be one the hub actually lists"
    );
    let router = build_router(
        hub.clone(),
        RouterConfig {
            token: "tkn".to_owned(),
            origin: String::new(),
            page_dir: None,
            config_binding: Some(binding(&home)),
            ..RouterConfig::default()
        },
    );
    Surface {
        router,
        hub,
        state_root,
        dir,
        transcript,
        _scratch: scratch,
    }
}

fn canonical(path: &Path) -> String {
    reasonix_state::sessionstore::session::canonical_session_path(&path.to_string_lossy())
}

fn user(content: &str) -> reasonix_contract::provider::Message {
    reasonix_contract::provider::Message {
        role: reasonix_contract::provider::Role::USER,
        content: content.to_owned(),
        ..Default::default()
    }
}

fn assistant(content: &str) -> reasonix_contract::provider::Message {
    reasonix_contract::provider::Message {
        role: reasonix_contract::provider::Role::ASSISTANT,
        content: content.to_owned(),
        ..Default::default()
    }
}

async fn post(
    fix: &Surface,
    path: &str,
    body: serde_json::Value,
) -> (StatusCode, serde_json::Value) {
    let request = Request::builder()
        .method(Method::POST)
        .uri(path)
        .header(axum::http::header::CONTENT_TYPE, "application/json")
        // An auth-none serve holds every mutation for the launch token, which
        // is what the Studio host presents.
        .header(
            axum::http::header::COOKIE,
            format!("{}=tkn", reasonix_serve::gate::TOKEN_COOKIE),
        )
        .body(Body::from(body.to_string().into_bytes()))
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
    (status, json_of(&headers, &bytes))
}

/// A 204 carries nothing, so the caller reads the status and the side effects.
async fn accepted(fix: &Surface, path: &str, body: serde_json::Value) {
    let request = Request::builder()
        .method(Method::POST)
        .uri(path)
        .header(axum::http::header::CONTENT_TYPE, "application/json")
        .header(
            axum::http::header::COOKIE,
            format!("{}=tkn", reasonix_serve::gate::TOKEN_COOKIE),
        )
        .body(Body::from(body.to_string().into_bytes()))
        .unwrap();
    let response = fix
        .router
        .clone()
        .oneshot(request)
        .await
        .expect("router call");
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .unwrap();
    assert!(bytes.is_empty(), "204 carried {} bytes", bytes.len());
}

fn json_of(_headers: &HeaderMap, bytes: &[u8]) -> serde_json::Value {
    serde_json::from_slice(bytes).unwrap_or(serde_json::Value::Null)
}

fn path_value(fix: &Surface) -> String {
    fix.transcript.to_string_lossy().into_owned()
}

fn read(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap_or_default()
}

/// Every artifact a delete owes the lead, seeded through the store's own
/// writers so the erase machine sees what production gives it.
fn seed_lead_sidecars(fix: &Surface) -> Vec<PathBuf> {
    let stem = fix
        .transcript
        .file_stem()
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let mut seeded = Vec::new();

    let meta = naming::session_meta(&fix.transcript);
    std::fs::write(&meta, format!("{{\"id\":\"{stem}\"}}\n")).expect("seed meta");
    seeded.push(meta);

    let events = naming::session_event_log(&fix.transcript);
    std::fs::write(&events, "{}\n").expect("seed the event log");
    seeded.push(events);

    let outputs = naming::session_outputs_dir(&fix.transcript);
    std::fs::create_dir_all(&outputs).expect("seed outputs");
    std::fs::write(outputs.join("spill.txt"), "spilled output").expect("seed a spill");
    seeded.push(outputs);

    let jobs = naming::session_jobs_dir(&fix.transcript);
    std::fs::create_dir_all(&jobs).expect("seed jobs");
    std::fs::write(jobs.join("job-1.json"), "{}").expect("seed a job artifact");
    seeded.push(jobs);
    seeded
}

/// A covered recovery branch of the lead: its transcript is a prefix of the
/// lead's and its sidecar says so, which is what makes it go with the lead.
fn seed_covered_branch(fix: &Surface, stem: &str) -> PathBuf {
    let branch = fix.dir.join(format!("{stem}.jsonl"));
    let session = Session::new("the stable prefix");
    session.add(user("first"));
    session
        .save(&branch.to_string_lossy())
        .expect("seed the branch");
    let digest = digest_session_messages(&session.snapshot()).expect("digest the branch");
    let meta = BranchMeta {
        id: branch_id(&branch.to_string_lossy()),
        parent_id: branch_id(&fix.transcript.to_string_lossy()),
        recovered: true,
        recovery_digest: digest_string(&digest),
        recovery_depth: 1,
        ..Default::default()
    };
    reasonix_state::sessionstore::branch::save_branch_meta(&branch, meta)
        .expect("seed branch meta");
    assert!(
        reasonix_state::sessionstore::recovery_gc::recovery_branch_covered_by_parent(
            &branch, &fix.dir
        ),
        "the fixture must be a branch the lead covers"
    );
    branch
}

/// A sub-agent transcript the lead owns, plus the record that names it.
fn seed_subagent(fix: &Surface, parent: &str) -> (PathBuf, PathBuf) {
    let dir = fix.dir.join("subagents");
    std::fs::create_dir_all(&dir).expect("create the subagents dir");
    let transcript = dir.join("sa_worker.jsonl");
    let meta = dir.join("sa_worker.meta.json");
    std::fs::write(
        &transcript,
        "{\"role\":\"user\",\"content\":\"delegated\"}\n",
    )
    .unwrap();
    std::fs::write(
        &meta,
        serde_json::json!({ "ref": "sa_worker", "parentSession": parent }).to_string(),
    )
    .unwrap();
    (transcript, meta)
}

/// A rewind version cut from the lead: a whole conversation nobody lists.
fn seed_version(fix: &Surface) -> PathBuf {
    let version = fix.dir.join("20261117-115000.000000000-version.jsonl");
    let session = Session::new("the stable prefix");
    session.add(user("first"));
    session
        .save(&version.to_string_lossy())
        .expect("seed the version");
    let meta = BranchMeta {
        id: branch_id(&version.to_string_lossy()),
        parent_id: branch_id(&fix.transcript.to_string_lossy()),
        superseded: true,
        ..Default::default()
    };
    reasonix_state::sessionstore::branch::save_branch_meta(&version, meta)
        .expect("seed version meta");
    assert_eq!(
        reasonix_state::sessionstore::versions::session_version_paths(&path_value(fix)),
        vec![version.to_string_lossy().into_owned()],
        "the fixture must be a version of the lead"
    );
    version
}

#[tokio::test]
async fn removing_a_listed_conversation_erases_it_and_answers_204() {
    let fix = surface(".tree-remove-happy");
    let seeded = seed_lead_sidecars(&fix);
    let version = seed_version(&fix);
    let (subagent, subagent_meta) =
        seed_subagent(&fix, &branch_id(&fix.transcript.to_string_lossy()));

    accepted(
        &fix,
        REMOVE,
        serde_json::json!({ "path": path_value(&fix) }),
    )
    .await;

    assert!(!fix.transcript.exists(), "the lead transcript survived");
    for artifact in seeded {
        assert!(
            !artifact.exists(),
            "{} survived the erase",
            artifact.display()
        );
    }
    assert!(!version.exists(), "a version outlived the conversation");
    assert!(
        !subagent.exists(),
        "a sub-agent transcript outlived its parent"
    );
    assert!(
        !subagent_meta.exists(),
        "a sub-agent record outlived its parent"
    );
    assert!(
        !naming::session_cleanup_pending(&fix.transcript).exists(),
        "a completed erase must not leave the conversation pending"
    );
    assert!(
        !load_branch_meta(&fix.transcript).unwrap().is_some(),
        "the branch sidecar survived"
    );
    assert!(
        !hub_lists(&fix, &fix.transcript),
        "the tree still lists what the erase removed"
    );
}

fn hub_lists(fix: &Surface, path: &Path) -> bool {
    fix.hub
        .listed_session_paths()
        .contains_key(&canonical(path))
}

/// The lineage goes with the lead, and the lead goes last: Go erases in
/// `slices.Backward` so the conversation the sidebar names is the final act.
#[tokio::test]
async fn a_covered_lineage_is_erased_with_the_lead() {
    let fix = surface(".tree-remove-lineage");
    let branch = seed_covered_branch(&fix, "20261117-120001.000000000-branch");
    let uncovered = fix.dir.join("20261117-120002.000000000-other.jsonl");
    let session = Session::new("the stable prefix");
    session.add(user("a different question"));
    session
        .save(&uncovered.to_string_lossy())
        .expect("seed an unrelated conversation");

    accepted(
        &fix,
        REMOVE,
        serde_json::json!({ "path": path_value(&fix) }),
    )
    .await;

    assert!(!fix.transcript.exists(), "the lead transcript survived");
    assert!(
        !branch.exists(),
        "the copy the lead covered survived the delete"
    );
    assert!(
        uncovered.exists(),
        "a conversation the lead does not cover must not be erased"
    );
}

/// Nothing may be erased when one lineage member is held: the guard for every
/// path is taken before the first unlink, so a branch someone is writing to
/// refuses the whole delete with the lead intact (Go's `hub_tree.go:478`). The
/// held file is never the one the request named, which is what makes this the
/// preflight's own arm.
#[tokio::test]
async fn a_held_copy_refuses_the_delete_with_the_lead_whole() {
    let fix = surface(".tree-remove-preflight");
    let seeded = seed_lead_sidecars(&fix);
    let branch = seed_covered_branch(&fix, "20261117-120001.000000000-branch");
    let held = reasonix_state::sessionstore::session_removal::try_acquire_session_removal_guard(
        &branch.to_string_lossy(),
    )
    .expect("hold the copy the lead covers");
    let lead_before = read(&fix.transcript);
    let branch_before = read(&branch);

    let (status, json) = post(
        &fix,
        REMOVE,
        serde_json::json!({ "path": path_value(&fix) }),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::CONFLICT,
        "a held copy was erased: {json}"
    );
    assert_eq!(json["code"], reasonix_serve::refuse::SESSION_STILL_WRITING);
    assert_eq!(
        read(&fix.transcript),
        lead_before,
        "the lead was erased while a copy was held"
    );
    assert_eq!(
        read(&branch),
        branch_before,
        "the held copy was erased under its guard"
    );
    for artifact in seeded {
        assert!(
            artifact.exists(),
            "the refusal erased {}",
            artifact.display()
        );
    }
    for path in [&fix.transcript, &branch] {
        assert!(
            !naming::session_cleanup_pending(path).exists(),
            "a refused delete marked {} for cleanup",
            path.display()
        );
    }
    drop(held);
}

/// A copy whose artifact will not unlink is hidden, not a failed delete: the
/// erase keeps going and the conversation the sidebar names does go away. The
/// stuck file is staged as a non-empty directory, which an unlink refuses on
/// every platform (Go's `session_files_partial_test.go:18`).
#[tokio::test]
async fn a_held_artifact_hides_the_copy_and_the_lead_still_goes() {
    let fix = surface(".tree-remove-held-artifact");
    let branch = seed_covered_branch(&fix, "20261117-120001.000000000-branch");
    let stuck = naming::session_event_log(&branch);
    std::fs::remove_file(&stuck).ok();
    std::fs::create_dir_all(&stuck).expect("stage the held artifact");
    std::fs::write(stuck.join("open-bytes"), "x").expect("the held artifact refuses unlink");

    accepted(
        &fix,
        REMOVE,
        serde_json::json!({ "path": path_value(&fix) }),
    )
    .await;

    assert!(!fix.transcript.exists(), "a held copy stopped the lead");
    assert!(!branch.exists(), "the copy's own transcript survived");
    assert!(
        stuck.join("open-bytes").exists(),
        "the held artifact was removed after all, so nothing was pinned"
    );
    assert!(
        naming::session_cleanup_pending(&branch).exists(),
        "no marker left, so the held artifact would never be swept"
    );
    assert!(
        !naming::session_cleanup_pending(&fix.transcript).exists(),
        "the clean erase left the lead pending"
    );
    assert!(
        !hub_lists(&fix, &branch),
        "the tree still lists a copy whose artifacts are still held"
    );
}

#[tokio::test]
async fn a_running_pane_is_refused_before_anything_is_erased() {
    let fix = surface(".tree-remove-running");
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
    fix.hub.adopt(
        reasonix_session::model::RuntimeId("r1".to_owned()),
        Arc::new(Held(fix.transcript.clone())),
        None,
    );
    let before = read(&fix.transcript);

    let (status, json) = post(
        &fix,
        REMOVE,
        serde_json::json!({ "path": path_value(&fix) }),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(json["code"], reasonix_serve::refuse::SESSION_RUNNING);
    assert_eq!(
        read(&fix.transcript),
        before,
        "a refused delete erased bytes"
    );
    assert!(
        !naming::session_cleanup_pending(&fix.transcript).exists(),
        "a refused delete wrote the erase marker"
    );
}

#[tokio::test]
async fn a_lease_held_elsewhere_names_the_process_holding_it() {
    let fix = surface(".tree-remove-holder");
    let text = path_value(&fix);
    let lease = reasonix_state::sessionstore::session_lease::try_acquire_session_lease(&text)
        .expect("take the lease the delete must refuse");
    // The holder is another machine's process: the sidecar is what the guard
    // reads, so rewriting it is what a foreign lease looks like from here.
    let info = reasonix_state::sessionstore::session_lease::SessionLeaseInfo {
        session_path: text.clone(),
        writer_id: "writer-elsewhere".to_owned(),
        pid: 4242,
        hostname: "other-box".to_owned(),
        acquired_at: CreatedAt::now(),
    };
    reasonix_state::sessionstore::session_lease::save_session_lease_info(&text, &info)
        .expect("seed the foreign holder");

    let (status, json) = post(&fix, REMOVE, serde_json::json!({ "path": text })).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(json["code"], reasonix_serve::refuse::SESSION_HELD_BY);
    assert_eq!(json["params"]["pid"], 4242);
    assert_eq!(json["params"]["host"], "other-box");
    assert!(
        fix.transcript.exists(),
        "a held conversation was erased alongside its holder"
    );
    lease.release();
}

#[tokio::test]
async fn a_write_in_flight_here_answers_the_guard_without_a_holder() {
    let fix = surface(".tree-remove-in-use");
    let text = path_value(&fix);
    // A lease this process holds has no other pane to close, so Go answers the
    // plain `session.in_use`, not the holder-carrying code.
    let lease = reasonix_state::sessionstore::session_lease::try_acquire_session_lease(&text)
        .expect("take the local lease");

    let (status, json) = post(&fix, REMOVE, serde_json::json!({ "path": text })).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(json["code"], reasonix_serve::refuse::SESSION_STILL_WRITING);
    assert_eq!(
        json["params"],
        serde_json::Value::Null,
        "the unnamed guard carries nothing to name"
    );
    assert!(
        fix.transcript.exists(),
        "an in-flight write was erased under"
    );
    lease.release();
}

#[tokio::test]
async fn an_unlisted_transcript_is_refused_and_left_whole() {
    let fix = surface(".tree-remove-outside");
    let foreign = session_dir_for(&fix.state_root, "C:/somewhere/else");
    std::fs::create_dir_all(&foreign).unwrap();
    let foreign = foreign.join("20261117-120000.000000000-other.jsonl");
    std::fs::write(&foreign, "{\"role\":\"user\",\"content\":\"elsewhere\"}\n").unwrap();

    let (status, json) = post(
        &fix,
        REMOVE,
        serde_json::json!({ "path": foreign.to_string_lossy() }),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "remove answered {status}");
    assert_eq!(
        json["code"],
        reasonix_serve::refuse::SESSION_OUTSIDE_WORKSPACE
    );
    assert_eq!(
        read(&foreign),
        "{\"role\":\"user\",\"content\":\"elsewhere\"}\n",
        "a refused delete reached a path outside the listed workspaces"
    );
    assert!(fix.transcript.exists(), "a refusal erased the wrong file");
}

#[tokio::test]
async fn a_name_that_is_not_a_transcript_is_refused_as_a_bad_path() {
    let fix = surface(".tree-remove-badpath");
    let sidecar = fix.dir.join("chat.events.jsonl");
    std::fs::write(&sidecar, "{}\n").unwrap();

    for body in [
        serde_json::json!({ "path": sidecar.to_string_lossy() }),
        serde_json::json!({ "path": "" }),
        serde_json::json!({}),
        serde_json::json!({ "path": format!("{}\\..", fix.dir.to_string_lossy()) }),
    ] {
        let (status, json) = post(&fix, REMOVE, body).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "remove answered {status}");
        assert_eq!(json["code"], reasonix_serve::refuse::SESSION_BAD_PATH);
    }
    assert!(fix.transcript.exists(), "a refused name erased the lead");
}

#[tokio::test]
async fn a_malformed_body_answers_the_bad_body_refusal_without_touching_disk() {
    let fix = surface(".tree-remove-badbody");
    let request = Request::builder()
        .method(Method::POST)
        .uri(REMOVE)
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
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(json["code"], reasonix_serve::refuse::BAD_BODY);
    assert!(
        fix.transcript.exists(),
        "a refused body erased a transcript"
    );
}

#[tokio::test]
async fn a_get_on_the_remove_route_answers_the_typed_405() {
    let fix = surface(".tree-remove-method");
    let request = Request::builder()
        .method(Method::GET)
        .uri(REMOVE)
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
    assert_eq!(response.status(), StatusCode::METHOD_NOT_ALLOWED);
    assert_eq!(
        response
            .headers()
            .get(axum::http::header::CONTENT_TYPE)
            .map(|v| v.to_str().unwrap()),
        Some("application/json; charset=utf-8"),
        "a body-less 405 the window cannot classify"
    );
}

/// A delete mutates the tree, so the sync watch must re-list after it. Go's
/// `treeWrite` covers `/tree/...` whole and carves out only the export.
#[test]
fn the_delete_is_a_tree_write_the_sync_watch_sees() {
    assert!(tree_write(REMOVE), "a delete hid itself from the watch");
    assert!(
        !tree_write("/tree/sessions/export"),
        "the export stays read-only"
    );
}

/// Scope of this slice: one path. The batch verb stays unmounted, and
/// `/delete-session` is mounted per-runtime, so with no runtime open both answer
/// the hub's fallthrough rather than an erase.
#[tokio::test]
async fn the_batch_verb_stays_unmounted_and_the_erase_waits_for_a_runtime() {
    let fix = surface(".tree-remove-scope");
    for route in ["/tree/sessions/remove-many", "/delete-session"] {
        let (status, json) =
            post(&fix, route, serde_json::json!({ "path": path_value(&fix) })).await;
        assert_eq!(
            status,
            StatusCode::SERVICE_UNAVAILABLE,
            "{route} answered {status} with no runtime open"
        );
        assert_eq!(
            json["code"],
            reasonix_serve::refuse::NO_RUNTIME_OPEN,
            "{route}"
        );
        assert!(
            fix.transcript.exists(),
            "{route} erased a transcript it does not implement"
        );
    }
}

/// The two guard codes are the shell's existing keys, not ones this lane
/// invented: the window phrases both, and `session.in_use_by` interpolates the
/// holder from params `pid` and `host`.
#[test]
fn the_guard_codes_are_the_ones_the_shell_already_phrases() {
    let ts = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../../GUI/desktop-tauri/src/i18n/kernel.ts");
    let map = std::fs::read_to_string(&ts).expect("read the shell's kernel reason map");
    for code in [
        reasonix_serve::refuse::SESSION_STILL_WRITING,
        reasonix_serve::refuse::SESSION_HELD_BY,
    ] {
        assert!(
            map.contains(&format!("\"{code}\"")),
            "the shell has no sentence for {code}"
        );
    }
    assert_eq!(
        reasonix_serve::refuse::SESSION_STILL_WRITING,
        "session.in_use"
    );
    assert_eq!(reasonix_serve::refuse::SESSION_HELD_BY, "session.in_use_by");
    assert_ne!(
        reasonix_serve::refuse::SESSION_IN_USE,
        "session.in_use",
        "the ACP lease identity is a third answer and must not be reused"
    );
}

/// A copy whose sidecar is there and unreadable refuses the whole transaction:
/// a zero `recovered` column cannot be told apart from a torn write, so nothing
/// is erased on a lineage the kernel cannot read (Go's `unreadableSidecarErr`).
#[tokio::test]
async fn an_unreadable_lineage_listing_refuses_without_erasing() {
    let fix = surface(".tree-remove-lineage-error");
    let branch = seed_covered_branch(&fix, "20261117-120001.000000000-branch");
    let meta = naming::session_meta(&branch);
    assert!(meta.is_file(), "the fixture wrote a copy sidecar");
    std::fs::write(&meta, b"{\"id\": ").expect("tear the copy's sidecar");
    let lead_before = read(&fix.transcript);

    let (status, json) = post(
        &fix,
        REMOVE,
        serde_json::json!({ "path": path_value(&fix) }),
    )
    .await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{json}");
    assert_eq!(
        read(&fix.transcript),
        lead_before,
        "a refused listing erased"
    );
    assert!(branch.exists(), "a refused listing erased the copy");
    assert!(
        !naming::session_cleanup_pending(&fix.transcript).exists(),
        "the erase began before the lineage was known"
    );
}

#[tokio::test]
async fn a_relative_path_resolves_against_the_kernel_directory() {
    let fix = surface(".tree-remove-relative");
    let relative = Path::new(fix.transcript.file_name().unwrap())
        .to_string_lossy()
        .into_owned();
    let (status, json) = post(&fix, REMOVE, serde_json::json!({ "path": relative })).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{json}");
    assert_eq!(
        json["code"],
        reasonix_serve::refuse::SESSION_OUTSIDE_WORKSPACE
    );
    assert!(
        fix.transcript.exists(),
        "a relative spelling erased the lead"
    );
    assert!(load_session(&relative).is_err(), "fixture sanity");
}
