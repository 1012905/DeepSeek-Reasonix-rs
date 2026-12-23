//! The storage family through the production router: the survey the pane reads,
//! the dry-run plan and its typed objections, the move that starts and reports
//! through the polled read, and the journal's unfinished claim.
//!
//! Every root the hub resolves here is a directory under one scratch home, so
//! the survey walks, the capacity probe and the commit all stay inside it.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::http::Method;
use axum::http::header::{CONTENT_TYPE, COOKIE};
use reasonix_agent::sink::Sink;
use reasonix_config::paths::DirEnv;
use reasonix_config::{RootEnv, storage::move_journal::Phase};
use reasonix_contract::eventwire::event::Event;
use reasonix_contract::memory_recall::MemoryRecallAudit;
use reasonix_serve::gate::TOKEN_COOKIE;
use reasonix_serve::host_grants::HostGrants;
use reasonix_serve::router::{RouterConfig, build_router};
use reasonix_session::fanout::{BroadcasterHandle, Subscription, SubscriptionMode};
use reasonix_session::hub::{
    Hub, HubOptions, HubPaths, RuntimeKit, RuntimeKitFactory, RuntimeSpec,
};
use tempfile::TempDir;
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

/// Scratch homes live under the run temporary directory, outside every checkout,
/// and hold no `..`: the preflight's inside-source test is a path comparison.
fn scratch(name: &str) -> TempDir {
    tempfile::Builder::new()
        .prefix(name)
        .tempdir()
        .expect("create storage test temp dir")
}

/// The binding the router resolves roots through: a stated home so every root
/// lands inside the scratch fixture, and a relocated state root so the home and
/// the state folder are two directories rather than one.
fn binding(home: &Path, state: &Path) -> RootEnv {
    let mut vars = BTreeMap::new();
    // The locks root follows the OS cache base: `%LOCALAPPDATA%` on Windows,
    // `$HOME/Library/Caches` on macOS, `$XDG_CACHE_HOME` elsewhere. An unnamed
    // variable reads as unset, and an unresolved root is left unmarked.
    let cache = home.join("cache").to_string_lossy().into_owned();
    let base = home.to_string_lossy().into_owned();
    for (name, value) in [
        ("LOCALAPPDATA", cache.as_str()),
        ("XDG_CACHE_HOME", cache.as_str()),
        ("HOME", base.as_str()),
        ("USERPROFILE", base.as_str()),
    ] {
        vars.insert((*name).to_owned(), (*value).to_owned());
    }
    RootEnv {
        env: DirEnv::with_vars(vars, home.to_path_buf()),
        stated_home: home.to_path_buf(),
        configured: vec![(reasonix_config::RootId::State, state.to_path_buf())],
    }
}

struct Surface {
    app: Router,
    home: PathBuf,
    state: PathBuf,
    _scratch: TempDir,
}

fn surface(name: &str, grants: HostGrants) -> Surface {
    let scratch = scratch(name);
    let home = scratch.path().join("home");
    let state = scratch.path().join("state");
    std::fs::create_dir_all(&home).expect("create home");
    std::fs::create_dir_all(&state).expect("create state");
    let hub = Arc::new(Hub::with_options(
        HubPaths {
            state_root: state.clone(),
        },
        HubOptions {
            spec: RuntimeSpec::default(),
            kit: Arc::new(TestKit),
            extension_surfaces: None,
            legacy_migration: None,
            legacy_listings: None,
        },
    ));
    let app = build_router(
        hub,
        RouterConfig {
            token: "tkn".to_owned(),
            grants,
            config_path: Some(home.join("config.toml")),
            config_binding: Some(binding(&home, &state)),
            ..RouterConfig::default()
        },
    );
    Surface {
        app,
        home,
        state,
        _scratch: scratch,
    }
}

async fn call(
    app: &Router,
    method: Method,
    path: &str,
    body: &str,
) -> (u16, serde_json::Value, String) {
    let request = axum::extract::Request::builder()
        .method(method)
        .uri(path)
        .header(COOKIE, format!("{TOKEN_COOKIE}=tkn"))
        .header(CONTENT_TYPE, "application/json")
        .body(Body::from(body.to_owned()))
        .unwrap();
    let response = app.clone().oneshot(request).await.expect("router call");
    let status = response.status().as_u16();
    let raw = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .expect("body reads");
    let text = String::from_utf8_lossy(&raw).into_owned();
    (
        status,
        serde_json::from_slice(&raw).unwrap_or_default(),
        text,
    )
}

fn write_file(path: &Path, body: &str) {
    std::fs::create_dir_all(path.parent().expect("a file has a folder"))
        .expect("create the folder");
    std::fs::write(path, body).expect("write the file");
}

/// The row for one declared root, by id.
fn root(json: &serde_json::Value, id: &str) -> serde_json::Value {
    json["roots"]
        .as_array()
        .expect("roots is an array")
        .iter()
        .find(|row| row["id"] == id)
        .cloned()
        .unwrap_or_else(|| panic!("no {id} root in {json}"))
}

/// The honest read: every declared root, the measured one carrying the bytes
/// that are actually there, and the stranded entries named apart from them.
#[tokio::test]
async fn the_survey_read_answers_every_declared_root_with_measured_bytes() {
    let surface = surface("survey-read", HostGrants::NONE);
    write_file(&surface.state.join("sessions").join("a.jsonl"), "{a}\n");
    // An earlier move's stranded entry, still in the home the state left. Only
    // the later cohorts are reported: `sessions` rides the first move.
    std::fs::create_dir_all(surface.home.join("memory")).expect("strand memory");

    let (status, json, text) = call(&surface.app, Method::GET, "/storage", "").await;
    assert_eq!(status, 200, "{text}");
    assert_eq!(json["roots"].as_array().expect("roots").len(), 5);
    assert_eq!(json["editable"], false, "this host opened no editing");

    let state = root(&json, "state");
    assert_eq!(state["dir"], surface.state.to_string_lossy().to_string());
    assert_eq!(state["relocatable"], true);
    assert!(
        !state["missing"].as_bool().unwrap_or(false),
        "a root holding a file is not reported missing (Go omitempty)"
    );
    assert!(state["files"].as_i64().expect("files") >= 1, "{text}");
    assert!(state["bytes"].as_i64().expect("bytes") >= 4, "{text}");
    assert!(
        state.get("pending").is_none(),
        "a measured root never claims to be unmeasured: {text}"
    );

    // Home and locks are the two the root table refuses to move, and the panel
    // must read that from the kernel rather than decide it.
    assert_eq!(root(&json, "home")["relocatable"], false);
    assert_eq!(root(&json, "locks")["relocatable"], false);

    let left = &json["leftBehind"];
    assert_eq!(left["dir"], surface.home.to_string_lossy().to_string());
    assert_eq!(left["names"], serde_json::json!(["memory"]));
    assert!(json.get("move").is_none(), "nothing has run: {text}");
    assert!(json.get("pending").is_none(), "no journal: {text}");
}

/// `?layout=1` answers at once with every root described and unmeasured.
#[tokio::test]
async fn the_layout_read_describes_the_roots_without_measuring_any() {
    let surface = surface("layout-read", HostGrants::NONE);
    write_file(&surface.state.join("stats").join("spend.json"), "{}");

    let (status, json, text) = call(&surface.app, Method::GET, "/storage?layout=1", "").await;
    assert_eq!(status, 200, "{text}");
    assert_eq!(json["roots"].as_array().expect("roots").len(), 5);
    for id in ["home", "state", "cache", "worktrees", "locks"] {
        let row = root(&json, id);
        // The marker is only an answer about a root the read resolved, so the
        // directory is asserted beside it rather than assumed.
        assert!(
            !row["dir"]
                .as_str()
                .expect("a root row names its dir")
                .is_empty(),
            "{id} resolved to nothing, so its marker would prove nothing: {text}"
        );
        assert_eq!(row["pending"], true, "layout measures nothing: {text}");
        assert_eq!(row["bytes"], 0, "{text}");
        assert_eq!(row["files"], 0, "{text}");
    }
}

/// `?root=<id>` measures that one root alone, and an id the table does not
/// declare is refused with the list a caller may use.
#[tokio::test]
async fn the_single_root_read_measures_one_and_refuses_an_undeclared_id() {
    let surface = surface("single-root", HostGrants::NONE);
    write_file(&surface.state.join("memory").join("fact.md"), "body");

    let (status, json, text) = call(&surface.app, Method::GET, "/storage?root=state", "").await;
    assert_eq!(status, 200, "{text}");
    assert_eq!(json["roots"].as_array().expect("roots").len(), 1, "{text}");
    assert_eq!(json["roots"][0]["id"], "state");
    assert!(
        json["roots"][0]["files"].as_i64().expect("files") >= 1,
        "{text}"
    );

    let (status, json, text) = call(&surface.app, Method::GET, "/storage?root=nowhere", "").await;
    assert_eq!(status, 400, "{text}");
    assert_eq!(json["code"], "request.bad_value");
    assert_eq!(json["params"]["field"], "root");
    let allowed = json["params"]["allowed"].as_array().expect("allowed");
    assert_eq!(allowed.len(), 5, "{text}");

    // Go refuses the two query shapes together rather than answering a layout
    // that was asked for by the name of one root (`storage.go:128-131`).
    let (status, json, text) = call(
        &surface.app,
        Method::GET,
        "/storage?layout=1&root=state",
        "",
    )
    .await;
    assert_eq!(status, 400, "{text}");
    assert_eq!(json["code"], "request.bad_value");
    assert_eq!(json["params"]["field"], "layout");
}

/// A plan is answered without doing any of it, and every objection carries the
/// code a client branches on beside the sentence a person reads.
#[tokio::test]
async fn the_plan_refuses_with_the_typed_code_and_writes_nothing() {
    let surface = surface("plan-refusals", HostGrants::NONE);
    write_file(&surface.state.join("sessions").join("a.jsonl"), "{a}\n");

    let (status, json, text) = call(
        &surface.app,
        Method::POST,
        "/storage/plan",
        &format!(
            r#"{{"root":"state","dir":"{}"}}"#,
            escape(&inside_state(&surface.state))
        ),
    )
    .await;
    assert_eq!(status, 200, "{text}");
    assert_eq!(
        json["ok"], false,
        "a target inside the source is refused: {text}"
    );
    assert_eq!(json["root"], "state");
    let codes: Vec<&str> = json["refusals"]
        .as_array()
        .expect("refusals")
        .iter()
        .map(|row| row["code"].as_str().expect("a code"))
        .collect();
    assert!(codes.contains(&"target.inside_source"), "{text}");
    for row in json["refusals"].as_array().expect("refusals") {
        assert!(
            !row["detail"].as_str().expect("detail").is_empty(),
            "{text}"
        );
    }
    assert!(
        std::fs::read_dir(&surface.state)
            .expect("state reads")
            .count()
            > 0,
        "the plan measured what is there and deleted nothing"
    );

    let (status, json, text) = call(
        &surface.app,
        Method::POST,
        "/storage/plan",
        r#"{"root":"home","dir":"/elsewhere"}"#,
    )
    .await;
    assert_eq!(status, 200, "{text}");
    assert_eq!(json["ok"], false);
    assert_eq!(json["refusals"][0]["code"], "root.immovable", "{text}");

    let (_, json, text) = call(
        &surface.app,
        Method::POST,
        "/storage/plan",
        r#"{"root":"state","dir":"  "}"#,
    )
    .await;
    assert_eq!(json["refusals"][0]["code"], "target.empty", "{text}");
}

/// The body's own refusals: Go's `missingField` for a root that said nothing,
/// its `badBody` for a field this build does not have, and the root-table list
/// for an id it does not declare.
#[tokio::test]
async fn a_storage_write_refuses_a_blank_root_a_bad_body_and_an_unknown_id() {
    let surface = surface("write-refusals", HostGrants::NONE.allow_provider_edit());

    let (status, json, text) = call(
        &surface.app,
        Method::POST,
        "/storage/plan",
        r#"{"dir":"/x"}"#,
    )
    .await;
    assert_eq!(status, 400, "{text}");
    assert_eq!(json["code"], "request.missing_field", "{text}");
    assert_eq!(json["params"]["field"], "root");

    let (status, json, text) = call(
        &surface.app,
        Method::POST,
        "/storage/plan",
        r#"{"root":"state","dir":"/x","extra":1}"#,
    )
    .await;
    assert_eq!(status, 400, "{text}");
    assert_eq!(json["code"], "request.bad_body", "{text}");

    let (status, json, text) = call(
        &surface.app,
        Method::POST,
        "/storage/plan",
        r#"{"root":"nowhere","dir":"/x"}"#,
    )
    .await;
    assert_eq!(status, 400, "{text}");
    assert_eq!(json["code"], "request.bad_value", "{text}");
    assert_eq!(json["params"]["field"], "root");
}

/// Moving data is a surface a host opens. The refusal arrives ahead of any read
/// of the body, which is Go's own ordering, and a refused move starts nothing.
#[tokio::test]
async fn an_ungranted_host_is_refused_the_move_by_name() {
    let surface = surface("move-grant", HostGrants::NONE);
    let (status, json, text) = call(
        &surface.app,
        Method::POST,
        "/storage/move",
        &format!(
            r#"{{"root":"state","dir":"{}"}}"#,
            escape(&surface.state.join("moved"))
        ),
    )
    .await;
    assert_eq!(status, 403, "{text}");
    assert_eq!(json["code"], "storage.moving_disabled", "{text}");
    assert!(json.get("params").is_none(), "a grant sends no params");

    // The read says the same thing the gate enforces, so the pane can offer
    // nothing it cannot carry out.
    let (_, read, text) = call(&surface.app, Method::GET, "/storage", "").await;
    assert_eq!(read["editable"], false, "{text}");
}

/// A refused plan is the answer, not a failure, and it claims no move slot: the
/// polled read still says nothing is running.
#[tokio::test]
async fn a_refused_plan_answers_the_move_and_starts_nothing() {
    let surface = surface("move-refused", HostGrants::NONE.allow_provider_edit());
    let (status, json, text) = call(
        &surface.app,
        Method::POST,
        "/storage/move",
        r#"{"root":"locks","dir":"/elsewhere"}"#,
    )
    .await;
    assert_eq!(status, 200, "{text}");
    assert_eq!(json["ok"], false, "{text}");
    assert_eq!(json["refusals"][0]["code"], "root.immovable", "{text}");

    let (status, read, text) = call(&surface.app, Method::GET, "/storage", "").await;
    assert_eq!(status, 200, "{text}");
    assert!(read.get("move").is_none(), "no slot was claimed: {text}");
}

/// The whole write side through the mounted route: the accepted plan answers at
/// once, the copy runs off the request, and a polling read reports it — the
/// shape Go has and the panel already drives.
#[tokio::test]
async fn an_accepted_move_answers_at_once_and_reports_through_the_polled_read() {
    let surface = surface("move-runs", HostGrants::NONE.allow_provider_edit());
    write_file(&surface.state.join("sessions").join("a.jsonl"), "{a}\n");
    let target = surface.home.join("relocated-state");
    let (status, json, text) = call(
        &surface.app,
        Method::POST,
        "/storage/move",
        &format!(r#"{{"root":"state","dir":"{}"}}"#, escape(&target)),
    )
    .await;
    assert_eq!(status, 200, "{text}");
    assert_eq!(json["ok"], true, "a plan this disk can hold: {text}");
    assert_eq!(json["root"], "state");
    assert_eq!(json["from"], surface.state.to_string_lossy().to_string());

    // The tracker is armed before the response, so a poll started from it can
    // never miss the move.
    let (status, read, text) = call(&surface.app, Method::GET, "/storage", "").await;
    assert_eq!(status, 200, "{text}");
    let move_state = &read["move"];
    assert_eq!(move_state["root"], "state", "{text}");
    assert!(
        !move_state["phase"].as_str().expect("a phase").is_empty(),
        "the pane is never told an empty phase: {text}"
    );

    let mut done = None;
    for _ in 0..40 {
        let (_, read, _) = call(&surface.app, Method::GET, "/storage", "").await;
        if read["move"]["done"].as_bool().unwrap_or(false) {
            done = Some(read);
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    let read = done.expect("the move reports itself finished");
    assert_eq!(read["move"]["phase"], Phase::Done.as_str(), "{read}");
    assert_eq!(read["move"]["err"], serde_json::Value::Null, "{read}");
    assert_eq!(
        std::fs::read(target.join("sessions").join("a.jsonl")).expect("the copy landed"),
        b"{a}\n"
    );
    // Copy-verify-commit-reclaim, and the claim is cleared only when the move is
    // done, so the same read has nothing left to report as pending.
    assert!(
        !surface.state.join("sessions").exists(),
        "the reclaimed source is still being read"
    );
    assert!(
        !surface.home.join("storage-move.json").exists(),
        "a finished move left a claim"
    );
    let (_, after, text) = call(&surface.app, Method::GET, "/storage", "").await;
    assert!(after.get("pending").is_none(), "{text}");
    assert_eq!(after["move"]["done"], true, "{text}");
}

/// The journal's unfinished claim rides the same read, so a launch can say what
/// a crashed move left half-done rather than stranding two folders silently.
#[tokio::test]
async fn the_pending_move_rides_the_journal_read() {
    let surface = surface("journal-pending", HostGrants::NONE);
    let target = surface.home.join("half-done");
    write_file(
        &surface.home.join("storage-move.json"),
        &format!(
            r#"{{"root":"state","from":"{}","to":"{}","phase":"committed","started":"2026-12-23T00:00:00Z","updated":"2026-12-23T00:01:00Z"}}"#,
            escape(&surface.state),
            escape(&target)
        ),
    );

    let (status, json, text) = call(&surface.app, Method::GET, "/storage", "").await;
    assert_eq!(status, 200, "{text}");
    assert_eq!(json["pending"]["root"], "state", "{text}");
    assert_eq!(json["pending"]["to"], target.to_string_lossy().to_string());
    assert_eq!(json["pending"]["phase"], "committed");
    // A phase this build does not name keeps its claim rather than dropping it.
    write_file(
        &surface.home.join("storage-move.json"),
        &format!(
            r#"{{"root":"state","from":"{}","to":"{}","phase":"whatever-came-before","started":"2026-12-23T00:00:00Z","updated":"2026-12-23T00:01:00Z"}}"#,
            escape(&surface.state),
            escape(&target)
        ),
    );
    let (_, json, text) = call(&surface.app, Method::GET, "/storage", "").await;
    assert_eq!(
        json["pending"]["phase"], "",
        "an unrecorded phase stays a claim: {text}"
    );
}

/// A move stamped done in its own journal claims nothing: the record is left for
/// the reader of `roots`, not repeated as pending work.
#[tokio::test]
async fn a_journalled_done_move_is_not_reported_as_pending() {
    let surface = surface("journal-done", HostGrants::NONE);
    write_file(
        &surface.home.join("storage-move.json"),
        &format!(
            r#"{{"root":"state","from":"{}","to":"{}","phase":"done","started":"2026-12-23T00:00:00Z","updated":"2026-12-23T00:01:00Z"}}"#,
            escape(&surface.state),
            escape(&surface.home.join("relocated"))
        ),
    );
    let (status, json, text) = call(&surface.app, Method::GET, "/storage", "").await;
    assert_eq!(status, 200, "the claim rides the mounted read: {text}");
    assert_eq!(json["roots"].as_array().expect("roots").len(), 5, "{text}");
    assert!(json.get("pending").is_none(), "{text}");
}

/// Each verb answers a method it does not accept with the typed 405 envelope,
/// not an axum default and not the sibling verb.
#[tokio::test]
async fn each_storage_verb_refuses_a_wrong_method_with_the_typed_envelope() {
    let surface = surface("wrong-method", HostGrants::NONE.allow_provider_edit());
    for (method, path) in [
        (Method::POST, "/storage"),
        (Method::DELETE, "/storage"),
        (Method::GET, "/storage/plan"),
        (Method::GET, "/storage/move"),
        (Method::DELETE, "/storage/move"),
    ] {
        let (status, json, text) =
            call(&surface.app, method.clone(), path, r#"{"root":"state"}"#).await;
        assert_eq!(status, 405, "{method} {path}: {text}");
        assert_eq!(
            json["code"], "request.method_not_allowed",
            "{method} {path}: {text}"
        );
    }
}

/// Go's `filepath`-cleaned absolute path, spelled as JSON allows it.
fn escape(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "\\\\")
}

/// A folder beneath the state root, for the inside-source objection.
fn inside_state(state: &Path) -> PathBuf {
    state.join("inner")
}
