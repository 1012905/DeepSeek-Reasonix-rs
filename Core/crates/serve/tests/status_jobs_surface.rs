//! The `jobs` / `endedJobs` conditional keys of `GET /status`, driven through
//! the production router: Go `settings.go:261-267` emits each array only when its
//! surface has a row, over the views `jobs_view.go` builds, scoped to the
//! runtime's own session (`control/jobs_bridge.go:165-179` reads
//! `parentSessionID()`, the transcript's branch id).
//!
//! The element names are the ones `port/session.ts`'s `JobEntry` reads, so a
//! renamed field is a red pane rather than a type error anything notices.

use std::path::PathBuf;
use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::http::Method;
use axum::http::StatusCode;
use axum::http::header::{CONTENT_TYPE, COOKIE};
use reasonix_agent::sink::Sink;
use reasonix_contract::eventwire::event::Event;
use reasonix_contract::memory_recall::MemoryRecallAudit;
use reasonix_serve::gate::TOKEN_COOKIE;
use reasonix_serve::host_grants::HostGrants;
use reasonix_serve::router::{RouterConfig, build_router_with_token_mode};
use reasonix_serve::status::FIXED_KEYS;
use reasonix_session::fanout::{BroadcasterHandle, Subscription, SubscriptionMode};
use reasonix_session::hub::{
    Hub, HubOptions, HubPaths, ProviderPosture, RuntimeKit, RuntimeKitFactory, RuntimeSpec,
};
use reasonix_session::model::{OpenRuntimeRequest, RuntimeId};
use reasonix_session::seams::JobTablePort;
use reasonix_session::turns::TurnController;
use reasonix_tools::builtin::jobs::{ExitInfo, Manager, Presentation, Status};
use serde_json::Value;
use tempfile::TempDir;
use tower::ServiceExt as _;

const TOKEN: &str = "status-jobs-token";
/// The row's start stamp, in the shape the tools' own fixtures use (unix ms).
const START: i64 = 1_700_000_000_000;

struct NullSink;

impl Sink for NullSink {
    fn emit(&self, _event: Event) {}
    fn record_memory_recall(&self, _audit: MemoryRecallAudit) {}
}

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
        .expect("create status-jobs test dir")
}

struct Surface {
    app: Router,
    hub: Arc<Hub>,
    ctrl: Arc<TurnController>,
    _scratch: TempDir,
}

/// A token-authenticated launch with one runtime whose transcript is
/// `20261117-120000-branch.jsonl`, so the branch scope the route must read is a
/// stated value rather than an empty string that matches every row.
fn surface(name: &str, table: Option<JobTablePort>) -> Surface {
    let scratch = scratch(name);
    let state = scratch.path().join("state");
    let workspace = scratch.path().join("ws");
    std::fs::create_dir_all(&workspace).expect("create workspace");
    let root = workspace.to_string_lossy().into_owned();
    let hub = Arc::new(Hub::with_options(
        HubPaths {
            state_root: state.clone(),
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
    let summary = hub
        .open_runtime(OpenRuntimeRequest {
            root,
            session_path: state
                .join("20261117-120000-branch.jsonl")
                .to_string_lossy()
                .into_owned(),
            ..OpenRuntimeRequest::default()
        })
        .expect("the runtime opens");
    let id = RuntimeId(summary.id.clone());
    let ctrl = hub
        .turn_controller(id.clone())
        .expect("the open runtime answers");
    if let Some(table) = table {
        ctrl.bind_job_table(table);
    }
    Surface {
        app: build_router_with_token_mode(
            hub.clone(),
            RouterConfig {
                token: TOKEN.to_owned(),
                grants: HostGrants::default(),
                ..RouterConfig::default()
            },
            true,
        ),
        hub,
        ctrl,
        _scratch: scratch,
    }
}

async fn ask(app: &Router, path: &str) -> (StatusCode, Value) {
    let response = app
        .clone()
        .oneshot(
            axum::extract::Request::builder()
                .method(Method::GET)
                .uri(path)
                .header(COOKIE, format!("{TOKEN_COOKIE}={TOKEN}"))
                .header(CONTENT_TYPE, "application/json")
                .body(Body::empty())
                .expect("request"),
        )
        .await
        .expect("router call");
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .expect("body");
    (
        status,
        serde_json::from_slice(&bytes).expect("status body is JSON"),
    )
}

/// The runtime arm of the status route, so the assertion names the runtime whose
/// table it read.
fn status_path(hub: &Hub) -> String {
    let id = hub
        .runtimes()
        .into_iter()
        .next()
        .expect("the open runtime")
        .id;
    format!("/rt/{id}/status")
}

fn table() -> (JobTablePort, Arc<Manager>) {
    let manager = Arc::new(Manager::new(None));
    (JobTablePort::new(manager.clone()), manager)
}

/// One running `bash` row named for a person, and one ended `task` row that
/// failed with an exit code — the two surfaces `/status` carries apart.
fn seed(manager: &Arc<Manager>, session: &str) {
    let running = manager
        .start(
            session,
            "bash",
            "npm test",
            Presentation {
                description: "run the suite".into(),
                detail: "npm test --workspaces".into(),
            },
            START,
        )
        .expect("the row validates");
    running.write(b"alpha\nbeta\n", START + 500);
    let ended = manager
        .start(
            session,
            "task",
            "digest",
            Presentation::default(),
            START + 1,
        )
        .expect("the row validates");
    manager.complete_job(
        &ended,
        Status::Failed,
        Some("boom"),
        Some(ExitInfo { code: 7, signal: 0 }),
        String::new(),
        START + 9_000,
    );
}

#[tokio::test]
async fn both_job_arrays_reach_the_status_body() {
    let (port, manager) = table();
    seed(&manager, "20261117-120000-branch");
    let host = surface("status-both-arrays", Some(port));

    let (status, body) = ask(&host.app, &status_path(&host.hub)).await;
    assert_eq!(status, StatusCode::OK, "{body}");

    let running = body["jobs"].as_array().expect("jobs is an array");
    assert_eq!(running.len(), 1, "{body}");
    let row = running[0].as_object().expect("one row");
    let mut names: Vec<&str> = row.keys().map(String::as_str).collect();
    names.sort_unstable();
    assert_eq!(
        names,
        vec![
            "description",
            "detail",
            "id",
            "kind",
            "label",
            "startedAt",
            "status",
            "tail"
        ],
        "a running row omits the three how-it-ended names (jobs_view.go:8-25)"
    );
    assert_eq!(row["id"], "bash-1");
    assert_eq!(row["kind"], "bash");
    assert_eq!(row["label"], "npm test");
    assert_eq!(row["description"], "run the suite");
    assert_eq!(row["detail"], "npm test --workspaces");
    assert_eq!(row["tail"], "beta");
    // Oracle: jobs_view.go:48 — the status is pinned to the running token, and a
    // requested stop would keep the row here rather than move it.
    assert_eq!(row["status"], "running");
    assert_eq!(row["startedAt"], START);

    let ended = body["endedJobs"].as_array().expect("endedJobs is an array");
    assert_eq!(ended.len(), 1, "{body}");
    let row = ended[0].as_object().expect("one row");
    let mut names: Vec<&str> = row.keys().map(String::as_str).collect();
    names.sort_unstable();
    assert_eq!(
        names,
        vec![
            "endedAt",
            "exitCode",
            "id",
            "kind",
            "label",
            "startedAt",
            "status"
        ],
        "an ended row omits the names it has no value for"
    );
    // The id is the table's own kind-plus-global-sequence form, so the second
    // start of the run is task-2 and not a per-kind count.
    assert_eq!(row["id"], "task-2");
    assert_eq!(row["status"], "failed");
    assert_eq!(row["exitCode"], 7);
    assert_eq!(row["endedAt"], START + 9_000);
}

/// Go writes each key only when its surface has a row, so a client can tell an
/// empty table from an absent family. An empty array would be a third answer.
#[tokio::test]
async fn a_table_with_no_rows_in_scope_writes_neither_key() {
    let (port, _manager) = table();
    let host = surface("status-empty-table", Some(port));

    let (status, body) = ask(&host.app, &status_path(&host.hub)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.get("jobs").is_none(), "no running row, no key: {body}");
    assert!(
        body.get("endedJobs").is_none(),
        "no ended row, no key: {body}"
    );
    assert_eq!(
        body.as_object().map(|m| m.len()),
        Some(FIXED_KEYS.len() + 3),
        "the job family adds nothing to an idle runtime; the usage pair \
         (settings.go:265-266) and the decisions envelope (settings.go:229-231) \
         are the unconditional extras"
    );
}

/// The host published no table: the same absence, from the arm of `job_table()`
/// that is `None` rather than from an empty table.
#[tokio::test]
async fn an_unbound_runtime_writes_neither_key() {
    let host = surface("status-unbound", None);
    assert!(host.ctrl.job_table().is_none(), "nothing was bound");

    let (status, body) = ask(&host.app, &status_path(&host.hub)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.get("jobs").is_none(), "{body}");
    assert!(body.get("endedJobs").is_none(), "{body}");
}

/// Another session's rows stay off this runtime's surface: the scope is the
/// transcript's branch id, not the whole table.
#[tokio::test]
async fn a_foreign_sessions_rows_stay_off_this_status() {
    let (port, manager) = table();
    seed(&manager, "some-other-branch");
    let host = surface("status-scoped", Some(port));

    let (status, body) = ask(&host.app, &status_path(&host.hub)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        body.get("jobs").is_none(),
        "the read took the unscoped whole table: {body}"
    );
    assert!(body.get("endedJobs").is_none(), "{body}");
}
