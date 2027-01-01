//! The typed conditional pairs of `GET /status`, driven through the
//! production router: Go `settings.go:193-274` answers `goalRuntime`,
//! `decisions`, `modes`, `sessionCostQuote` and `sessionUsage` over views the
//! controller and the broadcaster own, and `port/session.ts` reads them by
//! name — a renamed field is a red pane, not a type error anything notices.
//!
//! The goal bytes come from the goal sidecar the session crate persists
//! beside the transcript (`<stem>.goal-state.json`); the live FSM rides a
//! later wave (SESS-051), so the sidecar is the goal state this build has.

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
use reasonix_config::RootEnv;
use reasonix_serve::broadcaster::Broadcaster;
use reasonix_serve::gate::TOKEN_COOKIE;
use reasonix_serve::host_grants::HostGrants;
use reasonix_serve::router::{RouterConfig, build_router_with_token_mode};
use reasonix_session::hub::{
    Hub, HubOptions, HubPaths, ProviderPosture, RuntimeKit, RuntimeKitFactory, RuntimeSpec,
};
use reasonix_session::model::{OpenRuntimeRequest, RuntimeId};
use reasonix_session::turns::TurnController;
use serde_json::Value;
use tempfile::TempDir;
use tower::ServiceExt as _;

const TOKEN: &str = "status-pairs-token";
/// The transcript name the fixtures open with; the branch id the sidecar and
/// the job table scope by.
const TRANSCRIPT: &str = "20261117-120000-branch.jsonl";

struct NullSink;

impl Sink for NullSink {
    fn emit(&self, _event: Event) {}
    fn record_memory_recall(&self, _audit: MemoryRecallAudit) {}
}

struct TestKit;

impl RuntimeKitFactory for TestKit {
    fn kit(&self) -> RuntimeKit {
        RuntimeKit {
            broadcaster: Arc::new(Broadcaster::new()),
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
        .expect("create status-pairs test dir")
}

struct Surface {
    app: Router,
    hub: Arc<Hub>,
    ctrl: Arc<TurnController>,
    /// The user config the appearance route reads; the modes producer
    /// resolves the runtime's provider entry from it.
    config_path: PathBuf,
    session_path: PathBuf,
    _scratch: TempDir,
}

/// A token-authenticated launch with one runtime whose transcript is
/// `20261117-120000-branch.jsonl` and whose user config is a stated file, so
/// every producer reads a fixture rather than the process roots.
fn surface(name: &str) -> Surface {
    let scratch = scratch(name);
    let state = scratch.path().join("state");
    let workspace = scratch.path().join("ws");
    std::fs::create_dir_all(&workspace).expect("create workspace");
    std::fs::create_dir_all(&state).expect("create session state dir");
    let root = workspace.to_string_lossy().into_owned();
    let config_path = scratch.path().join("config.toml");
    std::fs::write(&config_path, "").expect("write the empty config fixture");
    let session_path = state.join(TRANSCRIPT);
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
            session_path: session_path.to_string_lossy().into_owned(),
            ..OpenRuntimeRequest::default()
        })
        .expect("the runtime opens");
    let id = RuntimeId(summary.id.clone());
    let ctrl = hub
        .turn_controller(id.clone())
        .expect("the open runtime answers");
    Surface {
        app: build_router_with_token_mode(
            hub.clone(),
            RouterConfig {
                token: TOKEN.to_owned(),
                grants: HostGrants::default(),
                config_path: Some(config_path.clone()),
                config_binding: Some(RootEnv::for_home(
                    &scratch.path().to_string_lossy(),
                )),
                ..RouterConfig::default()
            },
            true,
        ),
        hub,
        ctrl,
        config_path,
        session_path,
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

/// The runtime arm of the status route, so the assertion names the runtime
/// whose sidecar it read.
fn status_path(hub: &Hub) -> String {
    let id = hub
        .runtimes()
        .into_iter()
        .next()
        .expect("the open runtime")
        .id;
    format!("/rt/{id}/status")
}

/// Writes the goal sidecar the way a goal run does, under the stated
/// transcript. Only the fields a goal view reads are named; the sidecar's
/// reader fills the rest with defaults.
fn seed_goal_state(session_path: &std::path::Path, goal: &str) -> PathBuf {
    let sidecar = reasonix_state::store::session_goal_state(session_path);
    let body = format!(
        r#"{{"goal":"{goal}","status":"running","turnsUsed":3,"tokensUsed":900,"requestsUsed":4,"workDurationMs":1500,"noProgressTurns":1,"lastEvaluatorReason":"evaluator said keep"}}"#
    );
    std::fs::write(&sidecar, body).expect("write the goal sidecar");
    sidecar
}

/// Go `settings.go:193-195` reads the goal view off the controller's own
/// goal state; the sidecar is that state as this build persists it, and the
/// seven names are `port/session.ts`'s `GoalRuntime`.
#[tokio::test]
async fn a_goal_sidecar_under_the_transcript_reaches_the_status_body() {
    let host = surface("status-goal-sidecar");
    seed_goal_state(&host.session_path, "ship the release");

    let (status, body) = ask(&host.app, &status_path(&host.hub)).await;
    assert_eq!(status, StatusCode::OK, "{body}");

    let view = body["goalRuntime"].as_object().expect("the goal view");
    let mut names: Vec<&str> = view.keys().map(String::as_str).collect();
    names.sort_unstable();
    assert_eq!(
        names,
        vec![
            "lastReason",
            "noProgressTurns",
            "requestsUsed",
            "tokensUsed",
            "turnsUsed",
            "workDurationMs"
        ],
        "an empty stopCause stays absent and the budget limits never travel"
    );
    assert_eq!(view["turnsUsed"], 3);
    assert_eq!(view["tokensUsed"], 900);
    assert_eq!(view["requestsUsed"], 4);
    assert_eq!(view["workDurationMs"], 1500);
    assert_eq!(view["noProgressTurns"], 1);
    assert_eq!(view["lastReason"], "evaluator said keep");
}

/// Go answers the nil-view arm by omitting the key (settings.go:392): a
/// client can tell "no goal" from "a goal at zero".
#[tokio::test]
async fn no_goal_state_writes_no_goalruntime_key() {
    let host = surface("status-goal-absent");

    let (status, body) = ask(&host.app, &status_path(&host.hub)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        body.get("goalRuntime").is_none(),
        "no sidecar, no key: {body}"
    );
}

/// A sidecar whose goal text is empty is the same nil-view arm: the counters
/// under it belong to a finished goal and stay off the wire.
#[tokio::test]
async fn an_empty_goal_text_writes_no_goalruntime_key() {
    let host = surface("status-goal-empty-text");
    seed_goal_state(&host.session_path, "");

    let (status, body) = ask(&host.app, &status_path(&host.hub)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.get("goalRuntime").is_none(), "{body}");
}
