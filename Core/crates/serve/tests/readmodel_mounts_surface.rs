//! The bundle-2 read-model mounts through the production router: `GET
//! /history/search` on the hub mux (Go `hub_tree.go:31`, `history_search.go`),
//! both arms of `/rewind/undo` on a runtime (Go `routes.go:69-70`) and the
//! `POST /branch/at` mount (Go `routes.go:65`, `branch_at.go:18`).
//!
//! The auth boundary is router-wide, so every call here carries the token; the
//! field set asserted is the one `port/hub.ts` and `port/sse.ts` read.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::http::Method;
use axum::http::header::{CONTENT_TYPE, COOKIE};
use reasonix_agent::sink::Sink;
use reasonix_contract::eventwire::event::Event;
use reasonix_contract::memory_recall::MemoryRecallAudit;
use reasonix_serve::gate::TOKEN_COOKIE;
use reasonix_serve::host_grants::HostGrants;
use reasonix_serve::router::{RouterConfig, build_router, build_router_with_token_mode};
use reasonix_session::fanout::BroadcasterHandle;
use reasonix_session::hub::{
    Hub, HubOptions, HubPaths, ProviderPosture, RuntimeKit, RuntimeKitFactory, RuntimeSpec,
};
use reasonix_session::model::OpenRuntimeRequest;
use reasonix_state::historycatalog::{Catalog, Options, Root};
use reasonix_state::sessionstore::session::Session;
use serde_json::Value;
use tempfile::TempDir;
use tower::ServiceExt as _;

const TOKEN: &str = "readmodel-token";

struct NullSink;

impl Sink for NullSink {
    fn emit(&self, _event: Event) {}
    fn record_memory_recall(&self, _audit: MemoryRecallAudit) {}
}

struct NullBroadcaster;

impl BroadcasterHandle for NullBroadcaster {
    fn subscribe(
        &self,
        _mode: reasonix_session::fanout::SubscriptionMode,
    ) -> reasonix_session::fanout::Subscription {
        let (_tx, rx) = tokio::sync::mpsc::channel(1);
        reasonix_session::fanout::Subscription::new(Box::new(rx), Box::new(|| {}))
    }
    fn watermark(&self) -> i64 {
        0
    }
    fn replay(&self, _after: i64) -> (Vec<bytes::Bytes>, bool) {
        (Vec::new(), true)
    }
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
        .expect("create read-model test temp dir")
}

/// A hub with one runtime open, so `/rewind/undo` reaches a real controller.
fn hub_with_runtime(state_root: &Path) -> Arc<Hub> {
    let workspace = state_root.join("proj");
    std::fs::create_dir_all(&workspace).expect("create workspace");
    let root = workspace.to_string_lossy().into_owned();
    let hub = Arc::new(Hub::with_options(
        HubPaths {
            state_root: state_root.to_path_buf(),
        },
        HubOptions {
            spec: RuntimeSpec {
                model: String::new(),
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
        root,
        ..OpenRuntimeRequest::default()
    })
    .expect("runtime opens");
    hub
}

struct Surface {
    app: Router,
    hub: Arc<Hub>,
    _scratch: TempDir,
}

fn surface(name: &str) -> Surface {
    let scratch = scratch(name);
    let hub = hub_with_runtime(&scratch.path().join("state"));
    Surface {
        app: build_router(
            hub.clone(),
            RouterConfig {
                token: TOKEN.to_owned(),
                grants: HostGrants::default(),
                ..RouterConfig::default()
            },
        ),
        hub,
        _scratch: scratch,
    }
}

async fn ask(app: &Router, method: Method, path: &str, body: &str) -> (u16, Value) {
    let response = app
        .clone()
        .oneshot(
            axum::extract::Request::builder()
                .method(method)
                .uri(path)
                .header(COOKIE, format!("{TOKEN_COOKIE}={TOKEN}"))
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(body.to_owned()))
                .expect("request"),
        )
        .await
        .expect("router call");
    let status = response.status().as_u16();
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .expect("body");
    let parsed = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    (status, parsed)
}

/// The runtime arm of a hub route: `/rt/{id}` + the bare port path.
fn runtime_path(hub: &Hub, rest: &str) -> String {
    let id = hub
        .runtimes()
        .into_iter()
        .next()
        .expect("the open runtime")
        .id;
    format!("/rt/{id}{rest}")
}

/// One transcript in one root, and the projection that indexed it (Go's
/// `processHistoryCatalog` is unwired here, so the test installs it by hand).
fn indexed_catalog(cache_dir: &Path, root_dir: &Path, word: &str) -> Catalog {
    std::fs::create_dir_all(root_dir).expect("create the transcript root");
    let path = root_dir.join("said-it.jsonl");
    let session = Session::new("");
    session.add(reasonix_contract::provider::Message {
        role: reasonix_contract::provider::Role::USER,
        content: format!("the {word} decision was recorded here"),
        ..reasonix_contract::provider::Message::default()
    });
    session
        .save(path.to_string_lossy().as_ref())
        .expect("save the transcript");
    let catalog = Catalog::open(Options {
        path: cache_dir
            .join("history.sqlite")
            .to_string_lossy()
            .into_owned(),
        ..Options::default()
    })
    .expect("open the catalog");
    catalog
        .reconcile_root(Root {
            path: root_dir.to_string_lossy().into_owned(),
            source: "project".to_owned(),
            scope: "project".to_owned(),
            workspace_root: root_dir.to_string_lossy().into_owned(),
            ..Root::default()
        })
        .expect("reconcile the root");
    catalog
}

// ---------------------------------------------------------------------------
// GET /history/search
// ---------------------------------------------------------------------------

#[tokio::test]
async fn the_mounted_history_search_answers_the_shells_field_set() {
    let case = surface("histsearch-hit");
    let cache = scratch("histsearch-cache");
    let catalog = indexed_catalog(cache.path(), case._scratch.path(), "railwitness");
    case.hub.set_history_catalog(Arc::new(catalog));

    let (status, body) = ask(&case.app, Method::GET, "/history/search?q=railwitness", "").await;
    assert_eq!(
        status, 200,
        "the installed projection answers the rail: {body}"
    );
    let fields: Vec<String> = body.as_object().expect("object").keys().cloned().collect();
    assert_eq!(
        fields,
        vec!["hits".to_owned(), "index".to_owned()],
        "the shell's HistorySearch is hits beside index, and nothing else"
    );
    let hits = body["hits"].as_array().expect("hits is an array");
    assert_eq!(hits.len(), 1, "one conversation, one hit");
    let hit = hits[0].as_object().expect("hit object");
    let mut names: Vec<String> = hit.keys().cloned().collect();
    names.sort();
    assert_eq!(
        names,
        vec![
            "id",
            "messageIndex",
            "path",
            "role",
            "score",
            "snippet",
            "workspace"
        ],
        "port/hub.ts HistoryHit's required names; an untitled transcript omits title"
    );
    assert_eq!(hit["id"], "said-it");
    let index = body["index"].as_object().expect("index object");
    let mut index_names: Vec<String> = index.keys().cloned().collect();
    index_names.sort();
    assert_eq!(
        index_names,
        vec!["failed", "indexed", "partial", "state", "total"],
        "Go omits an empty reason, so a complete index carries five names"
    );
}

#[tokio::test]
async fn a_history_search_that_matched_nothing_answers_an_empty_array() {
    let case = surface("histsearch-miss");
    let cache = scratch("histsearch-miss-cache");
    let catalog = indexed_catalog(cache.path(), case._scratch.path(), "railwitness");
    case.hub.set_history_catalog(Arc::new(catalog));

    let (status, body) = ask(
        &case.app,
        Method::GET,
        "/history/search?q=neverwrittenatall",
        "",
    )
    .await;
    assert_eq!(status, 200, "a miss is an answer, not a failure: {body}");
    assert!(
        body["hits"].is_array(),
        "Go builds hits from a make slice, so an empty answer is [] and never null"
    );
    assert_eq!(body["hits"].as_array().expect("array").len(), 0);
}

#[tokio::test]
async fn a_blank_history_search_query_is_refused_by_its_dotted_code() {
    let case = surface("histsearch-blank");
    let cache = scratch("histsearch-blank-cache");
    let catalog = indexed_catalog(cache.path(), case._scratch.path(), "railwitness");
    case.hub.set_history_catalog(Arc::new(catalog));

    // Go history_search_test.go:27 asks with `q=%20`: the decode is what makes
    // it blank, so an undecoding route would answer 200 here instead.
    let (status, body) = ask(&case.app, Method::GET, "/history/search?q=%20", "").await;
    assert_eq!(status, 400, "Go refuses a wordless search: {body}");
    assert_eq!(body["code"], "history.query_required");
}

#[tokio::test]
async fn a_history_search_with_no_words_at_all_is_refused_by_its_dotted_code() {
    let case = surface("histsearch-absent");
    let (status, body) = ask(&case.app, Method::GET, "/history/search", "").await;
    assert_eq!(status, 400, "an absent q is the same refusal: {body}");
    assert_eq!(body["code"], "history.query_required");
}

#[tokio::test]
async fn a_hub_with_no_installed_projection_refuses_by_its_dotted_code() {
    let case = surface("histsearch-noproj");
    let (status, body) = ask(&case.app, Method::GET, "/history/search?q=anything", "").await;
    assert_eq!(
        status, 500,
        "Go's nil process catalog is a failure, not a query that missed: {body}"
    );
    assert_eq!(body["code"], "history.search_failed");
}

#[tokio::test]
async fn the_history_search_route_is_hub_rooted_and_post_is_the_typed_405() {
    let case = surface("histsearch-method");
    let (status, body) = ask(&case.app, Method::POST, "/history/search?q=anything", "{}").await;
    assert_eq!(status, 405, "Go registers only GET: {body}");
    assert_eq!(body["code"], "request.method_not_allowed");
}

// ---------------------------------------------------------------------------
// GET /rewind/undo — the retained offer
// ---------------------------------------------------------------------------

#[tokio::test]
async fn the_rewind_undo_read_answers_the_absence_the_shell_types() {
    let case = surface("undo-offer");
    let path = runtime_path(&case.hub, "/rewind/undo");
    let (status, body) = ask(&case.app, Method::GET, &path, "").await;
    assert!(
        body.is_null(),
        "port/sse.ts:541 types this `RewindUndo | null`, and Go marshals a nil \
         offer as null inside a 200, never as an error: {body}"
    );
    assert_eq!(status, 200);
}

// ---------------------------------------------------------------------------
// POST /rewind/undo — the execution arm
// ---------------------------------------------------------------------------

#[tokio::test]
async fn a_rewind_undo_without_a_transaction_id_names_the_field() {
    let case = surface("undo-noid");
    let path = runtime_path(&case.hub, "/rewind/undo");
    let (status, body) = ask(&case.app, Method::POST, &path, "{}").await;
    assert_eq!(status, 400, "Go's missingField lands first: {body}");
    assert_eq!(body["code"], "request.missing_field");
    assert_eq!(body["params"]["field"], "transactionId");
}

#[tokio::test]
async fn a_rewind_undo_execution_is_answered_as_unavailable() {
    let case = surface("undo-exec");
    let path = runtime_path(&case.hub, "/rewind/undo");
    let (status, body) = ask(
        &case.app,
        Method::POST,
        &path,
        r#"{"transactionId":"tx-1"}"#,
    )
    .await;
    // The route is mounted and validates; the controller seam that would run
    // `Store::undo_rewind` is not in this build, so the answer states that
    // rather than faking the 204 Go answers after a landed undo.
    assert_eq!(status, 500, "body: {body}");
    assert!(
        !body.get("code").is_some(),
        "an unported machine answers the catch-all shape, as `/new` does: {body}"
    );
}

#[tokio::test]
async fn the_rewind_undo_route_rejects_a_put_with_the_typed_envelope() {
    let case = surface("undo-method");
    let path = runtime_path(&case.hub, "/rewind/undo");
    let (status, body) = ask(&case.app, Method::PUT, &path, "{}").await;
    assert_eq!(status, 405, "Go registers GET and POST only: {body}");
    assert_eq!(body["code"], "request.method_not_allowed");
}

// ---------------------------------------------------------------------------
// The router-wide auth boundary covers both mounted paths.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn both_mounted_paths_sit_behind_the_router_wide_token() {
    let scratch = scratch("undo-auth");
    let hub = hub_with_runtime(&scratch.path().join("state"));
    let app = build_router_with_token_mode(
        hub.clone(),
        RouterConfig {
            token: TOKEN.to_owned(),
            grants: HostGrants::default(),
            ..RouterConfig::default()
        },
        true,
    );
    let call = |method: Method, path: String, body: &'static str| {
        let app = app.clone();
        async move {
            app.oneshot(
                axum::extract::Request::builder()
                    .method(method)
                    .uri(path)
                    .header(CONTENT_TYPE, "application/json")
                    .body(Body::from(body))
                    .expect("request"),
            )
            .await
            .expect("router call")
            .status()
            .as_u16()
        }
    };
    assert_eq!(
        call(Method::GET, "/history/search?q=x".to_owned(), "").await,
        401,
        "the mount added no route around the auth gate"
    );
    let path = runtime_path(&hub, "/rewind/undo");
    assert_eq!(
        call(Method::GET, path, "").await,
        401,
        "the runtime arm sits behind the same gate"
    );
}

/// The mount and its control in one assertion pair, which is the whole value of
/// this test: the census declares `POST /branch/at` because the router registers
/// it, and the answer is the producer's own refusal rather than the dispatcher's
/// 404. A hub-opened runtime records no turn boundary, so the cut it refuses is
/// `conversation_branch.unavailable` — the code proves the handler ran.
#[tokio::test]
async fn branch_at_is_mounted_and_agrees_with_the_census() {
    let case = surface("branch-mounted");
    assert!(
        reasonix_serve::census_mounts("POST", "/branch/at"),
        "the route census carries /branch/at while the router mounts it"
    );
    let path = runtime_path(&case.hub, "/branch/at");
    let (status, body) = ask(&case.app, Method::POST, &path, r#"{"turn":0,"name":"x"}"#).await;
    assert_eq!(
        status, 409,
        "the mounted producer answered, not a route: {body}"
    );
    assert_eq!(
        body["code"], "conversation_branch.unavailable",
        "the refusal carries its own identity: {body}"
    );
    // The control the rewritten test still owes: a verb under the same prefix
    // that nobody mounted stays a 404, so the 409 above is not a catch-all.
    let (status, body) = ask(
        &case.app,
        Method::POST,
        &runtime_path(&case.hub, "/branch/at/elsewhere"),
        r#"{"turn":0,"name":"x"}"#,
    )
    .await;
    assert_eq!(
        status, 404,
        "an unmounted sibling still answers nothing: {body}"
    );
    assert!(!reasonix_serve::census_mounts(
        "POST",
        "/branch/at/elsewhere"
    ));
}

/// The bound and un-bound arms of the router-wide token on the production
/// dispatcher. `build_router` runs `AuthMode::None`, so only token mode can
/// show that the new registration did not open a route around the gate: the
/// same path is a 401 without the cookie and the handler's 409 with it.
#[tokio::test]
async fn branch_at_sits_behind_the_router_wide_token() {
    let scratch = scratch("branch-auth");
    let hub = hub_with_runtime(&scratch.path().join("state"));
    let app = build_router_with_token_mode(
        hub.clone(),
        RouterConfig {
            token: TOKEN.to_owned(),
            grants: HostGrants::default(),
            ..RouterConfig::default()
        },
        true,
    );
    let path = runtime_path(&hub, "/branch/at");
    let call = |cookie: bool| {
        let app = app.clone();
        let path = path.clone();
        async move {
            let mut builder = axum::extract::Request::builder()
                .method(Method::POST)
                .uri(path)
                .header(CONTENT_TYPE, "application/json");
            if cookie {
                builder = builder.header(COOKIE, format!("{TOKEN_COOKIE}={TOKEN}"));
            }
            let response = app
                .oneshot(
                    builder
                        .body(Body::from(r#"{"turn":0,"name":"x"}"#))
                        .expect("request"),
                )
                .await
                .expect("router call");
            response.status().as_u16()
        }
    };
    assert_eq!(
        call(false).await,
        401,
        "the mount added no route around the auth gate"
    );
    assert_eq!(call(true).await, 409, "the bound arm reaches the cut");
}

/// A control that the harness reaches the runtime mux at all: `/todos` is
/// mounted on trunk, so an empty conversation answers its real payload.
#[tokio::test]
async fn the_runtime_mux_is_reachable_in_this_harness() {
    let case = surface("control-todos");
    let path = runtime_path(&case.hub, "/todos");
    let (status, body) = ask(&case.app, Method::GET, &path, "").await;
    assert_eq!(
        status, 200,
        "the harness drives a mounted runtime route: {body}"
    );
    assert!(body.is_array(), "/todos answers the list: {body}");
}

/// A control that the hub mux is reachable and that an already-mounted hub
/// route still answers, so a `/history/search` failure cannot be read as a
/// whole-family break. `/runtimes` is hub-rooted and deterministic.
#[tokio::test]
async fn the_hub_mux_is_reachable_in_this_harness() {
    let case = surface("control-runtimes");
    let (status, body) = ask(&case.app, Method::GET, "/runtimes", "").await;
    assert_eq!(status, 200, "the hub route answers: {body}");
    assert_eq!(body.as_array().expect("array").len(), 1);
    let (status, _) = ask(&case.app, Method::GET, "/no-such-hub-route", "").await;
    assert_eq!(
        status, 404,
        "an unmounted hub path is a 404, not a catch-all"
    );
}
