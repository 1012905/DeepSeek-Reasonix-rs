//! The running-work family against the production router: Go
//! `serve/processes.go:11-14` (`GET /processes`) and `serve/subagents.go:18-21`
//! (`GET /subagents`, `GET /subagents/{ref}/transcript`), which
//! `registerRunningWorkRoutes` registers as one group.
//!
//! Before the mount each of these paths was a router-wide miss, so every
//! assertion here is something the mount has to pay for: a projection where a 404
//! used to answer, and a row set scoped to this runtime — the branch its
//! transcript is pinned to and the folder it opened on, both resolved by the
//! controller rather than handed in by the caller.
//!
//! A live run is only ever produced by a delegated child holding its provider
//! request open, which `session/tests/subagent_run_registry.rs` catches over a
//! parked listener and `assembly/tests/subagent_runs_effect.rs` proves comes from
//! the launch's one table. This file binds its registry through the same public
//! seam the hub's open uses, so what it judges is the mount: scope, order, keys,
//! page indices, the credential mask, and which identity each failure speaks.

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::extract::Request;
use axum::http::Method;
use axum::http::StatusCode;
use axum::http::header::{CONTENT_TYPE, COOKIE};
use reasonix_agent::sink::Sink;
use reasonix_contract::eventwire::event::Event;
use reasonix_contract::memory_recall::MemoryRecallAudit;
use reasonix_contract::provider::{Message, Role, ToolCall};
use reasonix_serve::census_mounts;
use reasonix_serve::gate::TOKEN_COOKIE;
use reasonix_serve::host_grants::HostGrants;
use reasonix_serve::refuse::METHOD_NOT_ALLOWED;
use reasonix_serve::router::{RouterConfig, build_router_with_token_mode};
use reasonix_session::controller::Controller;
use reasonix_session::fanout::{BroadcasterHandle, Subscription, SubscriptionMode};
use reasonix_session::hub::{
    Hub, HubOptions, HubPaths, ProviderPosture, RuntimeKit, RuntimeKitFactory, RuntimeSpec,
};
use reasonix_session::model::{OpenRuntimeRequest, RuntimeId};
use reasonix_session::seams::{JobTablePort, SubagentRunPort};
use reasonix_session::turns::TurnController;
use reasonix_tools::builtin::delegate::{
    DelegationError, OwnershipRefusal, RunState, SubagentRun, SubagentRunRegistry,
    SubagentRunTranscript, listed_runs, transcript_window,
};
use reasonix_tools::builtin::jobs::{Manager, Presentation};
use serde_json::Value;
use tempfile::TempDir;
use tower::ServiceExt as _;

const TOKEN: &str = "running-work-token";
/// The branch id of the transcript this runtime pinned at its open, which is the
/// id a child record is owned by (Go `parentSessionID`).
const BRANCH: &str = "20261117-120000-branch";
const START: i64 = 1_700_000_000_000;
/// The credential Go's transcript handler masks before the page leaves the host
/// (`subagents.go:77`, the only serve caller of `provider.RedactMessages`).
const SECRET: &str = "hunter2hunter2";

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
        .expect("create running-work test dir")
}

struct Surface {
    app: Router,
    ctrl: Arc<TurnController>,
    id: String,
    _scratch: TempDir,
}

impl Surface {
    /// The folder the controller reports as its own, which is what a run record's
    /// workspace clause is judged against.
    fn workspace(&self) -> String {
        self.ctrl.workspace_root()
    }

    /// One of the family's paths on this runtime's arm.
    fn path(&self, tail: &str) -> String {
        format!("/rt/{}/{}", self.id, tail)
    }

    fn bind_runs(&self, rows: Vec<SubagentRun>) {
        self.ctrl
            .bind_subagent_runs(SubagentRunPort::new(Arc::new(Fixture { rows })));
    }
}

/// A launch with one runtime. `pinned` states whether the open resolved a
/// transcript, because a conversation nobody has written yet owns no runs.
fn surface(name: &str, jobs: Option<JobTablePort>, pinned: bool) -> Surface {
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
    let opened = hub
        .open_runtime(OpenRuntimeRequest {
            root: root.clone(),
            session_path: if pinned {
                state
                    .join(format!("{BRANCH}.jsonl"))
                    .to_string_lossy()
                    .into_owned()
            } else {
                String::new()
            },
            ..OpenRuntimeRequest::default()
        })
        .expect("the runtime opens");
    let ctrl = hub
        .turn_controller(RuntimeId(opened.id.clone()))
        .expect("the open runtime answers");
    if let Some(jobs) = jobs {
        ctrl.bind_job_table(jobs);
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
        ctrl,
        id: opened.id,
        _scratch: scratch,
    }
}

async fn ask(app: &Router, method: Method, path: &str, cookie: bool) -> (StatusCode, Value) {
    let mut builder = Request::builder()
        .method(method)
        .uri(path)
        .header(CONTENT_TYPE, "application/json");
    if cookie {
        builder = builder.header(COOKIE, format!("{TOKEN_COOKIE}={TOKEN}"));
    }
    let response = app
        .clone()
        .oneshot(builder.body(Body::empty()).expect("request"))
        .await
        .expect("router call");
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .expect("body");
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

async fn get(app: &Router, path: &str) -> (StatusCode, Value) {
    ask(app, Method::GET, path, true).await
}

/// A key set the carrier must answer, stated in the order the oracle lists it.
fn names(want: &[&str]) -> BTreeSet<String> {
    want.iter().map(|k| (*k).to_owned()).collect()
}

fn keys(value: &Value) -> BTreeSet<String> {
    value
        .as_object()
        .expect("an object")
        .keys()
        .cloned()
        .collect()
}

fn job_table() -> (JobTablePort, Arc<Manager>) {
    let manager = Arc::new(Manager::new(None));
    (JobTablePort::new(manager.clone()), manager)
}

/// One running row of this branch and one of a sibling branch. Go's `Jobs()` is
/// `RunningForSession(parentSessionID())` (`jobs_bridge.go:165-170`), so a read
/// that took the table whole would publish another conversation's work.
fn seed_jobs(manager: &Arc<Manager>) -> String {
    let mine = manager
        .start(
            BRANCH,
            "bash",
            "npm test",
            Presentation {
                description: "run the suite".into(),
                detail: String::new(),
            },
            START,
        )
        .expect("the row validates");
    manager
        .start(
            "20261117-130000-sibling",
            "bash",
            "someone else's build",
            Presentation::default(),
            START + 1,
        )
        .expect("the row validates");
    mine.id.clone()
}

fn run(reference: &str, parent: &str, workspace: &str, state: RunState) -> SubagentRun {
    SubagentRun {
        reference: reference.to_owned(),
        name: "solve the failing test".to_owned(),
        kind: "task".to_owned(),
        model: "deepseek-v3".to_owned(),
        effort: "high".to_owned(),
        state,
        parent_session: parent.to_owned(),
        parent_workspace: workspace.to_owned(),
        parent_turn: "turn-7".to_owned(),
        parent_call: "call-3".to_owned(),
        started_at_ms: START + 40,
        updated_at_ms: START + 90,
    }
}

/// The registry the open would install, narrowed to the rows one test states. The
/// scope clause is the real `listed_runs` and the window is the real
/// `transcript_window`, so a read that asked with the wrong branch or folder
/// answers nothing, and an unparseable page bound reads as the default.
struct Fixture {
    rows: Vec<SubagentRun>,
}

/// The child's conversation: a system instruction the panel never shows, the
/// user's ask, and an assistant call whose arguments carry a credential.
fn child_messages() -> Vec<Message> {
    vec![
        Message {
            role: Role::SYSTEM,
            content: format!("instructions with password={SECRET}"),
            ..Message::default()
        },
        Message {
            role: Role::USER,
            content: "fix the flake".to_owned(),
            ..Message::default()
        },
        Message {
            role: Role::ASSISTANT,
            content: String::new(),
            reasoning_content: format!("thought with password={SECRET}"),
            tool_calls: vec![ToolCall {
                id: "call-1".to_owned(),
                name: "bash".to_owned(),
                arguments: format!(r#"{{"cmd":"export password={SECRET}"}}"#),
                ..ToolCall::default()
            }],
            ..Message::default()
        },
    ]
}

impl SubagentRunRegistry for Fixture {
    fn runs(
        &self,
        parent_session: &str,
        workspace_root: &str,
    ) -> Result<Vec<SubagentRun>, DelegationError> {
        Ok(listed_runs(parent_session, workspace_root, &self.rows))
    }

    fn live_runs(
        &self,
        parent_session: &str,
        workspace_root: &str,
    ) -> Result<Vec<SubagentRun>, DelegationError> {
        self.runs(parent_session, workspace_root)
    }

    /// Each reference answers one of the four things a run read can be, so the
    /// route's three refusal identities and its one projection are one fixture.
    fn transcript(
        &self,
        reference: &str,
        parent_session: &str,
        workspace_root: &str,
        after: i64,
        limit: i64,
    ) -> Result<SubagentRunTranscript, DelegationError> {
        let rows = listed_runs(parent_session, workspace_root, &self.rows);
        let found = || {
            rows.into_iter()
                .find(|row| row.reference == reference)
                .ok_or_else(|| DelegationError::NotFound {
                    reference: reference.to_owned(),
                })
        };
        match reference {
            "foreign" => Err(DelegationError::NotOwned {
                reference: reference.to_owned(),
                refusal: OwnershipRefusal::OtherWorkspace,
            }),
            "broken" => Err(DelegationError::StoreUnavailable),
            "sa_live" => {
                let (after, limit) = transcript_window(after, limit);
                let all = child_messages();
                let end = (after + limit).min(all.len());
                let page = all[after..end].to_vec();
                Ok(SubagentRunTranscript::page(
                    found()?,
                    after,
                    all.len(),
                    true,
                    page,
                ))
            }
            _ => Err(DelegationError::NotFound {
                reference: reference.to_owned(),
            }),
        }
    }
}

/// ROUTE-039's two halves in one read: this branch's running job and the live
/// child this process holds, in the order Go appends them, with the child's parent
/// naming the turn that spawned it. A settled run, one that worked elsewhere, and
/// one another conversation spawned earn no row.
#[tokio::test]
async fn processes_carries_the_running_job_and_the_live_child() {
    let (port, manager) = job_table();
    let job_id = seed_jobs(&manager);
    let host = surface("runwork-processes", Some(port), true);
    host.bind_runs(vec![
        run("sa_live", BRANCH, &host.workspace(), RunState::Running),
        run("sa_done", BRANCH, &host.workspace(), RunState::Completed),
        run(
            "sa_elsewhere",
            BRANCH,
            "another/workspace",
            RunState::Running,
        ),
        run(
            "sa_sibling",
            "20261117-130000-sibling",
            &host.workspace(),
            RunState::Running,
        ),
    ]);

    let (status, body) = get(&host.app, &host.path("processes")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let rows = body.as_array().expect("a list of processes");
    assert_eq!(
        rows.len(),
        2,
        "one job of this branch, one live child: {rows:#?}"
    );

    assert_eq!(
        keys(&rows[0]),
        names(&["id", "kind", "name", "state", "startedAt"])
    );
    assert_eq!(rows[0]["id"], format!("job:{job_id}"));
    assert_eq!(rows[0]["kind"], "job");
    assert_eq!(
        rows[0]["name"], "run the suite",
        "the description wins over the label"
    );
    assert_eq!(rows[0]["state"], "running");
    assert_eq!(rows[0]["startedAt"], START);

    assert_eq!(
        keys(&rows[1]),
        names(&["id", "kind", "name", "state", "startedAt", "parent"]),
    );
    assert_eq!(rows[1]["id"], "subagent:sa_live");
    assert_eq!(rows[1]["kind"], "subagent");
    assert_eq!(rows[1]["state"], "running");
    assert_eq!(rows[1]["parent"], "turn:turn-7");
}

/// A session nobody has run answers `[]` on both lists rather than a refusal — the
/// ordinary state of a runtime that has not delegated anything, read off the
/// registry the open itself bound, with no job table bound at all.
#[tokio::test]
async fn an_unrun_session_answers_empty_arrays() {
    let host = surface("runwork-empty", None, true);
    for tail in ["processes", "subagents"] {
        let path = host.path(tail);
        let (status, body) = get(&host.app, &path).await;
        assert_eq!(status, StatusCode::OK, "{path} -> {body}");
        assert_eq!(body, Value::Array(Vec::new()), "{path} -> {body}");
    }
}

/// A conversation with no transcript file of its own owns no run: the two lists
/// stay empty and a page request still answers the not-found identity rather than
/// an empty page that would claim the run exists.
#[tokio::test]
async fn an_unpersisted_conversation_owns_no_runs() {
    let host = surface("runwork-unpinned", None, false);
    host.bind_runs(vec![run(
        "sa_live",
        BRANCH,
        &host.workspace(),
        RunState::Running,
    )]);
    let (status, body) = get(&host.app, &host.path("subagents")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body, Value::Array(Vec::new()), "no id owns nothing: {body}");
    let (status, body) = get(&host.app, &host.path("subagents/sa_live/transcript")).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert_eq!(body["code"], "subagent.not_found");
}

/// Go `subagentRunView` (`subagents.go:23-34`): the nine keys, `effort` and
/// `parentCall` carried when the record states them, newest start first, and only
/// this branch's runs.
#[tokio::test]
async fn the_listing_carries_the_run_view_keys() {
    let host = surface("runwork-listing", None, true);
    let mut older = run("sa_old", BRANCH, &host.workspace(), RunState::Running);
    older.started_at_ms = START;
    let mut newer = run("sa_new", BRANCH, &host.workspace(), RunState::Running);
    newer.effort = String::new();
    newer.parent_call = String::new();
    host.bind_runs(vec![
        older,
        newer,
        run(
            "sa_sibling",
            "20261117-130000-sibling",
            &host.workspace(),
            RunState::Running,
        ),
    ]);

    let (status, body) = get(&host.app, &host.path("subagents")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let rows = body.as_array().expect("a list of runs");
    assert_eq!(rows.len(), 2, "only this branch's runs: {rows:#?}");
    assert_eq!(rows[0]["ref"], "sa_new", "newest start first");
    assert_eq!(
        keys(&rows[0]),
        names(&[
            "ref",
            "name",
            "kind",
            "model",
            "state",
            "startedAt",
            "updatedAt"
        ]),
        "an unrecorded effort and parent call are omitted, not empty strings"
    );
    assert_eq!(
        keys(&rows[1]),
        names(&[
            "ref",
            "name",
            "kind",
            "model",
            "effort",
            "state",
            "parentCall",
            "startedAt",
            "updatedAt",
        ])
    );
    assert_eq!(rows[1]["state"], "running");
    assert_eq!(rows[1]["model"], "deepseek-v3");
}

/// Go `subagentTranscriptView` (`subagents.go:36-43`, `:71-84`): the page's own
/// indices, the system row skipped, the credential masked on every textual surface,
/// and the call itself still shown.
#[tokio::test]
async fn the_transcript_pages_the_window_and_masks_the_credential() {
    let host = surface("runwork-transcript", None, true);
    host.bind_runs(vec![run(
        "sa_live",
        BRANCH,
        &host.workspace(),
        RunState::Running,
    )]);

    let (status, body) = get(
        &host.app,
        &host.path("subagents/sa_live/transcript?after=1&limit=10"),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        keys(&body),
        names(&["run", "messages", "after", "next", "total", "live"])
    );
    assert_eq!(body["after"], 1, "the requested offset is the page's");
    assert_eq!(body["next"], 3);
    assert_eq!(body["total"], 3, "the whole conversation, not the window");
    assert_eq!(body["live"], true, "a running record this process holds");
    assert_eq!(body["run"]["ref"], "sa_live");

    let messages = body["messages"].as_array().expect("a list");
    assert_eq!(
        messages.len(),
        2,
        "the system row is not the child's talk: {body:#?}"
    );
    assert_eq!(
        messages[0]["msgIndex"], 1,
        "indices carry the window's offset"
    );
    assert_eq!(messages[1]["msgIndex"], 2);
    let text = body.to_string();
    assert!(
        !text.contains(SECRET),
        "a credential reached the wire: {body}"
    );
    let calls = messages[1]["toolCalls"]
        .as_array()
        .expect("the assistant's call is shown");
    assert_eq!(calls.len(), 1, "only its secrets go, not the call");
    assert_eq!(calls[0]["name"], "bash");
    assert!(
        messages[1]["reasoning"]
            .as_str()
            .is_some_and(|r| r.contains("password=")),
        "the row keeps its shape, only the secret is masked: {body:#?}"
    );
}

/// Go reads `after` and `limit` with `strconv.Atoi` and ignores what it cannot
/// parse (`subagents.go:67-70`): an unparseable bound answers the store's default
/// window and a negative start reads from the top, instead of a refusal.
#[tokio::test]
async fn an_unreadable_page_bound_answers_the_default_window() {
    let host = surface("runwork-window", None, true);
    host.bind_runs(vec![run(
        "sa_live",
        BRANCH,
        &host.workspace(),
        RunState::Running,
    )]);

    let (status, body) = get(
        &host.app,
        &host.path("subagents/sa_live/transcript?after=-4&limit=plenty"),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["after"], 0, "a negative start is the beginning");
    assert_eq!(body["next"], 3, "the page default, not a parse refusal");
}

/// The three answers a run read has, each with Go's status and its own identity
/// (`refuseSubagent`, `subagents.go:86-96`): no record under this parent, a run of
/// another lineage, and a store that will not answer.
#[tokio::test]
async fn each_run_failure_speaks_its_own_code() {
    let host = surface("runwork-refusals", None, true);
    host.bind_runs(vec![run(
        "sa_live",
        BRANCH,
        &host.workspace(),
        RunState::Running,
    )]);

    let (status, body) = get(&host.app, &host.path("subagents/nobody/transcript")).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert_eq!(body["code"], "subagent.not_found");

    let (status, body) = get(&host.app, &host.path("subagents/foreign/transcript")).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(body["code"], "subagent.not_owned");

    let (status, body) = get(&host.app, &host.path("subagents/broken/transcript")).await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{body}");
    assert_eq!(body["code"], "subagent.read_failed");
    assert!(
        body["params"]["detail"].is_string(),
        "the cause travels beside the identity: {body}"
    );
}

/// The mount covers the three templates and no verb beyond them, every one of
/// them answers a wrong method with the typed 405 envelope, and none of them
/// opened a way past the router-wide token.
#[tokio::test]
async fn the_mount_covers_three_templates_and_stays_behind_the_token() {
    assert!(census_mounts("GET", "/processes"));
    assert!(census_mounts("GET", "/subagents"));
    assert!(census_mounts("GET", "/subagents/{run}/transcript"));
    assert!(
        !census_mounts("POST", "/processes"),
        "the family is read-only in Go too"
    );

    let host = surface("runwork-methods", None, true);
    let paths = [
        host.path("processes"),
        host.path("subagents"),
        host.path("subagents/sa_live/transcript"),
    ];
    for path in &paths {
        let (status, body) = ask(&host.app, Method::POST, path, true).await;
        assert_eq!(
            status,
            StatusCode::METHOD_NOT_ALLOWED,
            "POST {path} -> {body}"
        );
        assert_eq!(body["code"], METHOD_NOT_ALLOWED, "POST {path} -> {body}");
    }
    for path in &paths {
        let (status, body) = ask(&host.app, Method::GET, path, false).await;
        assert_eq!(
            status,
            StatusCode::UNAUTHORIZED,
            "the mount opened a route around the token: {path} -> {body}"
        );
    }
}
