//! `GET /status` (Go `settings.go:193-274`, http.md §7): one snapshot per
//! runtime, carrying what a window draws and what refuses a turn.
//!
//! Go builds a `map[string]any`, so the wire order is the sorted key order and
//! a Rust map preserves it the same way. The fixed keys are always written —
//! an unset machine reports its zero, which is what a fresh Go session reports
//! too — and a conditional key appears only where its owner has a value, so a
//! client can tell "no plan workflow" from "plan workflow, phase X".

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::Router;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::get;
use reasonix_agent::approval::PendingPrompts;
use reasonix_contract::eventwire::approval::Approval;
use reasonix_contract::eventwire::ask::AskQuestion;
use reasonix_contract::pricing::{CostQuote, Money};
use reasonix_session::controller::{BroadcasterHandle, Controller};
use reasonix_session::fanout::SessionUsageState;
use reasonix_session::goal::GoalState;
use reasonix_state::store::session_goal_state;
use serde::Serialize;
use serde_json::{Value, json};

use reasonix_session::turns::TurnController;
use reasonix_tools::builtin::jobs::View;

use crate::router::write_json;

/// The keys every `/status` response carries, in Go's declaration order.
pub const FIXED_KEYS: [&str; 19] = [
    "agentCompositionLocked",
    "label",
    "running",
    "busy",
    "plan",
    "autoApproveTools",
    "bypass",
    "toolApprovalMode",
    "approvalDefault",
    "preset",
    "goal",
    "goalStatus",
    "cwd",
    "workspaceRoot",
    "sessionPath",
    "used",
    "window",
    "cacheHit",
    "cacheMiss",
];

/// The keys that appear only where they have a value. `None` is absence.
pub const CONDITIONAL_KEYS: [&str; 16] = [
    "agentComposition",
    "goalRuntime",
    "decisions",
    "planPhase",
    "lastUsage",
    "effort",
    "modelRef",
    "providerDisplayName",
    "vision",
    "visionDeclared",
    "modes",
    "sessionCostQuote",
    "sessionUsage",
    "jobs",
    "endedJobs",
    "tariff",
];

/// Everything the route renders. One field per Go key, with `bypass` left out:
/// Go reads `AutoApproveTools()` twice, so two Rust fields would be two
/// answers to one question.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct StatusSnapshot {
    pub agent_composition_locked: bool,
    pub label: String,
    pub turn_in_flight: bool,
    pub busy: bool,
    pub plan: bool,
    pub auto_approve_tools: bool,
    pub tool_approval_mode: String,
    pub approval_default: String,
    pub preset: String,
    pub goal: String,
    pub goal_status: String,
    pub cwd: String,
    pub workspace_root: String,
    pub session_path: String,
    pub used: i64,
    pub window: i64,
    pub cache_hit: i64,
    pub cache_miss: i64,
    pub agent_composition: Option<Value>,
    pub goal_runtime: Option<GoalRuntimeView>,
    pub decisions: Option<Vec<Decision>>,
    pub plan_phase: Option<String>,
    pub last_usage: Option<Value>,
    pub effort: Option<String>,
    pub model_ref: Option<String>,
    pub provider_display_name: Option<String>,
    pub vision: Option<bool>,
    pub vision_declared: Option<bool>,
    pub modes: Option<Vec<ModelModeView>>,
    pub session_cost_quote: Option<CostQuote>,
    pub session_usage: Option<SessionUsage>,
    pub jobs: Option<Value>,
    pub ended_jobs: Option<Value>,
    pub tariff: Option<Value>,
}

impl StatusSnapshot {
    /// The wire object: every fixed key, then each conditional key that has a
    /// value. `Some(Value::Null)` is a present key carrying null, which is not
    /// the same answer as an absent one.
    pub fn body(&self) -> BTreeMap<&'static str, Value> {
        let mut body = BTreeMap::new();
        body.insert(
            "agentCompositionLocked",
            json!(self.agent_composition_locked),
        );
        body.insert("label", json!(self.label));
        body.insert("running", json!(self.turn_in_flight));
        body.insert("busy", json!(self.busy));
        body.insert("plan", json!(self.plan));
        body.insert("autoApproveTools", json!(self.auto_approve_tools));
        body.insert("bypass", json!(self.auto_approve_tools));
        body.insert("toolApprovalMode", json!(self.tool_approval_mode));
        body.insert("approvalDefault", json!(self.approval_default));
        body.insert("preset", json!(self.preset));
        body.insert("goal", json!(self.goal));
        body.insert("goalStatus", json!(self.goal_status));
        body.insert("cwd", json!(self.cwd));
        body.insert("workspaceRoot", json!(self.workspace_root));
        body.insert("sessionPath", json!(self.session_path));
        body.insert("used", json!(self.used));
        body.insert("window", json!(self.window));
        body.insert("cacheHit", json!(self.cache_hit));
        body.insert("cacheMiss", json!(self.cache_miss));
        for (key, value) in self.conditional() {
            if let Some(value) = value {
                body.insert(key, value);
            }
        }
        body
    }

    fn conditional(&self) -> [(&'static str, Option<Value>); 16] {
        [
            ("agentComposition", self.agent_composition.clone()),
            ("goalRuntime", self.goal_runtime.as_ref().map(|v| json!(v))),
            ("decisions", self.decisions.as_ref().map(|v| json!(v))),
            ("planPhase", self.plan_phase.as_ref().map(|v| json!(v))),
            ("lastUsage", self.last_usage.clone()),
            ("effort", self.effort.as_ref().map(|v| json!(v))),
            ("modelRef", self.model_ref.as_ref().map(|v| json!(v))),
            (
                "providerDisplayName",
                self.provider_display_name.as_ref().map(|v| json!(v)),
            ),
            ("vision", self.vision.map(|v| json!(v))),
            ("visionDeclared", self.vision_declared.map(|v| json!(v))),
            ("modes", self.modes.as_ref().map(|v| json!(v))),
            (
                "sessionCostQuote",
                self.session_cost_quote.as_ref().map(|v| json!(v)),
            ),
            (
                "sessionUsage",
                self.session_usage.as_ref().map(|v| json!(v)),
            ),
            ("jobs", self.jobs.clone()),
            ("endedJobs", self.ended_jobs.clone()),
            ("tariff", self.tariff.clone()),
        ]
    }
}

/// The per-runtime `/status` (Go `routes.go:89`, mounted inside
/// `Server.routes()`; the hub-level path falls through to the first local
/// runtime exactly as Go's `routeDefault` does).
pub(crate) fn status_routes(
    ctrl: Option<Arc<TurnController>>,
    bc: Option<Arc<dyn BroadcasterHandle>>,
    config_path: PathBuf,
) -> Router {
    Router::new()
        .route("/status", get(runtime_status).fallback(wrong_method))
        // Go wraps both `/status` and `/rt/{id}/status` in `routine()`: the
        // four-times-a-second poll stays out of the INFO log on success.
        .route_layer(axum::middleware::from_fn(crate::router::routine_middleware))
        .with_state((ctrl, bc, config_path))
}

async fn wrong_method() -> Response {
    crate::refuse::method_not_allowed()
}

/// The `/status` route state: the runtime's controller, the broadcaster the
/// subagent statuses ride, and the config file the modes read resolves through.
pub(crate) type StatusState = (
    Option<Arc<TurnController>>,
    Option<Arc<dyn BroadcasterHandle>>,
    PathBuf,
);

/// Go reads the snapshot off the controller the runtime was built with. A
/// runtime whose controller is the host's own has no kernel-side state to
/// report, and answering zeros would read as an idle session rather than as
/// this build not being the one that knows.
async fn runtime_status(State((ctrl, bc, config_path)): State<StatusState>) -> Response {
    let Some(ctrl) = ctrl else {
        return crate::refuse::http_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "session status is not part of this build",
        );
    };
    // The goal sidecar, the usage grouping and the config read are blocking
    // reads on the poll path (§10.3); the four-times-a-second read must not
    // hold the runtime's executor on them.
    match tokio::task::spawn_blocking(move || snapshot_of(&ctrl, bc.as_ref(), &config_path)).await {
        Ok(snapshot) => write_json(&snapshot.body()),
        Err(_) => crate::refuse::http_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "session status read failed",
        ),
    }
}

/// The kernel-owned half of the snapshot. Settings, effort and tariff are
/// their owners' rows and stay absent here; the job arrays are the bound
/// table's reads, each written only where that surface has a row. The usage
/// pair is unconditional like Go's map: a runtime without a broadcaster
/// handle answers the same zero a fresh Go session does.
fn snapshot_of(
    ctrl: &Arc<TurnController>,
    bc: Option<&Arc<dyn BroadcasterHandle>>,
    config_path: &Path,
) -> StatusSnapshot {
    let (jobs, ended_jobs) = job_arrays(ctrl);
    let usage = bc
        .map(|b| b.session_usage())
        .unwrap_or_else(SessionUsageState::empty);
    StatusSnapshot {
        label: ctrl.label().to_owned(),
        turn_in_flight: ctrl.turn_in_flight(),
        busy: ctrl.running(),
        cwd: ctrl.session_dir(),
        workspace_root: ctrl.workspace_root(),
        session_path: ctrl.session_path(),
        goal_runtime: goal_runtime_of(ctrl),
        decisions: Some(decisions_of(&ctrl.pending_prompts())),
        modes: modes_of(&ctrl.model_ref(), config_path),
        session_cost_quote: Some(usage.cost_quote.clone()),
        session_usage: Some(usage_view(&usage)),
        jobs,
        ended_jobs,
        ..StatusSnapshot::default()
    }
}

/// Go `settings.go:255-257`: only a model that declares modes lists any, over
/// the entry the model reference resolves to — Go's own handler reads that
/// config per request too (`providerLabel`, settings.go:383-390).
fn modes_of(model_ref: &str, config_path: &Path) -> Option<Vec<ModelModeView>> {
    let entry = reasonix_config::Config::load_for_edit(config_path).resolve_model(model_ref)?;
    let modes = reasonix_config::model_mode::request_modes(&entry);
    if modes.is_empty() {
        return None;
    }
    // `active` mirrors Go's `m.ID == c.ModelMode()` (model_modes.go:29) with
    // the request mode unset: the mode selection rides HOST-087, so this
    // build answers Go's empty-selection arm for every declaration.
    Some(
        modes
            .iter()
            .map(|mode| ModelModeView {
                id: mode.id.to_owned(),
                label_key: mode.label_key.to_owned(),
                hint_key: mode.hint_key.to_owned(),
                costlier: mode.costlier,
                active: false,
            })
            .collect(),
    )
}

/// Go `settings.go:229-231` writes the whole waiting set unconditionally: a
/// frontend seals any prompt this list omits as answered elsewhere, so a kind
/// left out wedges the run it blocks.
fn decisions_of(prompts: &PendingPrompts) -> Vec<Decision> {
    let mut out: Vec<Decision> = prompts
        .approvals
        .iter()
        .map(|approval| Decision {
            id: approval.id.clone(),
            kind: decision_kind(approval),
            questions: Vec::new(),
        })
        .collect();
    out.extend(prompts.asks.iter().map(|ask| Decision {
        id: ask.id.clone(),
        kind: "ask",
        questions: ask.questions.clone(),
    }));
    // Go sorts the projection by id (decisions.go:104-108): a list that
    // reshuffles per poll makes a frontend rebuild cards that never changed.
    out.sort_by(|left, right| left.id.cmp(&right.id));
    out
}

/// Go `approvalDecisionKind` (decisions.go:93-101): the entry's shape names
/// the call that settles it — the recovery payload is what only
/// ResolveRecovery answers, the plan gate is the one tool name the kernel
/// issues for itself.
fn decision_kind(approval: &Approval) -> &'static str {
    if approval.recovery.is_some() {
        return "recovery_approval";
    }
    if approval.tool == "exit_plan_mode" {
        return "plan_approval";
    }
    "tool_approval"
}

/// Projects the handle's usage state into the wire views (Go
/// `Broadcaster.SessionUsage`): the top-level totals are the sums over the
/// sources, which is how Go builds them too.
fn usage_view(state: &SessionUsageState) -> SessionUsage {
    let mut view = SessionUsage {
        requests: 0,
        prompt_tokens: 0,
        completion_tokens: 0,
        cache_hit: 0,
        cache_miss: 0,
        cache_unknown: 0,
        work_ms: state.work_ms,
        sources: Vec::with_capacity(state.sources.len()),
        cold_start: state.cold_start.as_ref().map(|c| ColdStartUsage {
            prompt_tokens: c.prompt_tokens,
            cache_hit: c.cache_hit_tokens,
            cache_miss: c.cache_miss_tokens,
            cache_unknown: c.cache_unknown_tokens,
        }),
        original_totals: state.cost_quote.original_totals.clone(),
    };
    for row in &state.sources {
        view.requests += row.requests;
        view.prompt_tokens += row.prompt_tokens;
        view.completion_tokens += row.completion_tokens;
        view.cache_hit += row.cache_hit_tokens;
        view.cache_miss += row.cache_miss_tokens;
        view.cache_unknown += row.cache_unknown_tokens;
        view.sources.push(SourceUsage {
            source: row.source.clone(),
            requests: row.requests,
            prompt_tokens: row.prompt_tokens,
            completion_tokens: row.completion_tokens,
            cache_hit: row.cache_hit_tokens,
            cache_miss: row.cache_miss_tokens,
            cache_unknown: row.cache_unknown_tokens,
            cost: row.cost.clone(),
        });
    }
    view
}

/// Go `goalRuntime()` (settings.go:391-397): the view exists only under a
/// goal, and the goal text is what separates that arm from a finished run's
/// zero counters.
fn goal_runtime_of(ctrl: &Arc<TurnController>) -> Option<GoalRuntimeView> {
    let path = session_goal_state(Path::new(&ctrl.session_path()));
    let raw = std::fs::read(path).ok()?;
    let state: GoalState = serde_json::from_slice(&raw).ok()?;
    if state.goal.trim().is_empty() {
        return None;
    }
    Some(goal_view_of(&state))
}

/// Go `runtimeView()` (goal_runtime_view.go:26): `lastReason` prefers the
/// evaluator's word and falls through to the continuation's. The live FSM
/// rides a later wave (SESS-051); the persisted sidecar is the goal state
/// this build has.
fn goal_view_of(state: &GoalState) -> GoalRuntimeView {
    GoalRuntimeView {
        turns_used: state.turns_used,
        tokens_used: state.tokens_used,
        requests_used: state.requests_used,
        work_duration_ms: state.work_duration_ms,
        no_progress_turns: state.no_progress_turns,
        last_reason: if state.last_evaluator_reason.is_empty() {
            state.last_continuation_reason.clone()
        } else {
            state.last_evaluator_reason.clone()
        },
        stop_cause: state.stop_cause.clone(),
    }
}

/// Go `GoalRuntimeView` (goal_runtime_view.go:8): the budget limits are
/// `json:"-"` on the view, so they stay off the wire here too.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GoalRuntimeView {
    turns_used: i64,
    tokens_used: i64,
    requests_used: i64,
    work_duration_ms: i64,
    no_progress_turns: i64,
    #[serde(skip_serializing_if = "String::is_empty")]
    last_reason: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    stop_cause: String,
}

/// Go `SessionUsage` (session_usage.go:20): the session's usage grouped by
/// source, plus the aggregate quote the cost total is. Both keys are
/// unconditional on Go's map, so a fresh session reports its zero, and
/// `sources` is `[]` rather than absent when nothing has been spent yet.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionUsage {
    requests: i64,
    prompt_tokens: i64,
    completion_tokens: i64,
    cache_hit: i64,
    cache_miss: i64,
    #[serde(skip_serializing_if = "is_zero")]
    cache_unknown: i64,
    work_ms: i64,
    sources: Vec<SourceUsage>,
    #[serde(skip_serializing_if = "Option::is_none")]
    cold_start: Option<ColdStartUsage>,
    // ACP-016 buckets: present only where the session's originals span currencies.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    original_totals: Vec<Money>,
}

/// Go `SourceUsage` (session_usage.go:12): one usage source's spend since the
/// session was opened in this run, its cost already aggregated to the
/// session's display currency.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SourceUsage {
    source: String,
    requests: i64,
    prompt_tokens: i64,
    completion_tokens: i64,
    cache_hit: i64,
    cache_miss: i64,
    #[serde(skip_serializing_if = "is_zero")]
    cache_unknown: i64,
    cost: CostQuote,
}

/// Go `ColdStartUsage` (session_usage.go:44): the session's opening executor
/// request, split the way the ledger split it.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ColdStartUsage {
    prompt_tokens: i64,
    cache_hit: i64,
    cache_miss: i64,
    #[serde(skip_serializing_if = "is_zero")]
    cache_unknown: i64,
}

/// Go's `omitempty` on an int: zero is absent from the wire, not written.
fn is_zero(v: &i64) -> bool {
    *v == 0
}

/// Go `ModelModeView` (model_modes.go:12): one optional mode the session's
/// model declares, as a frontend draws its switch. Go's tags are explicit, so
/// the names are the camelCase ones and none is omitempty.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelModeView {
    id: String,
    label_key: String,
    hint_key: String,
    costlier: bool,
    active: bool,
}

/// Go `Decision` (decisions.go:35): one thing waiting on the user, named by
/// the id its owner issued. The questions are the ask frame's own type — one
/// renderer, not two — under the envelope's omitempty.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Decision {
    id: String,
    kind: &'static str,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    questions: Vec<AskQuestion>,
}

/// Go `jobs.View` in the names `port/session.ts`'s `JobEntry` reads: the four
/// `omitempty` names are absent rather than empty, and the five that always
/// travel are always written.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct JobRow {
    id: String,
    kind: String,
    label: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    description: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    detail: String,
    status: &'static str,
    started_at: i64,
    /// Go's stamp is a plain int64 with `omitempty`, so an unset one is absent.
    #[serde(skip_serializing_if = "Option::is_none")]
    ended_at: Option<i64>,
    /// Go's pointer keeps a recorded zero distinct from no answer at all.
    #[serde(skip_serializing_if = "Option::is_none")]
    exit_code: Option<i32>,
    #[serde(skip_serializing_if = "String::is_empty")]
    tail: String,
}

impl JobRow {
    fn new(view: &View) -> Self {
        Self {
            id: view.id.clone(),
            kind: view.kind.clone(),
            label: view.label.clone(),
            description: view.description.clone(),
            detail: view.detail.clone(),
            status: view.status.as_str(),
            started_at: view.started_at,
            ended_at: view.ended_at.filter(|stamp| *stamp != 0),
            exit_code: view.exit_code,
            tail: view.tail.clone(),
        }
    }
}

/// The two arrays Go's `status` handler reads off `ctl().Jobs()` and
/// `ctl().EndedJobs()`: the runtime's own table scoped to its transcript's
/// branch, with an empty surface written as no key at all. A table the host
/// never bound is the same absence, not an empty list.
fn job_arrays(ctrl: &Arc<TurnController>) -> (Option<Value>, Option<Value>) {
    let Some(table) = ctrl.job_table() else {
        return (None, None);
    };
    let session = reasonix_state::sessionstore::branch::branch_id(&ctrl.session_path());
    let rows = |views: Vec<View>| {
        (!views.is_empty()).then(|| json!(views.iter().map(JobRow::new).collect::<Vec<_>>()))
    };
    (
        rows(table.running_for_session(&session)),
        rows(table.ended_for_session(&session)),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::Method;
    use reasonix_agent::config::AgentConfig;
    use reasonix_agent::sink::Sink;
    use reasonix_contract::eventwire::event::Event;
    use reasonix_contract::memory_recall::MemoryRecallAudit;
    use reasonix_provider::config::{ClientConfig, build_client};
    use reasonix_session::turns::TurnControllerParts;
    use serde_json::Value;
    use tower::ServiceExt as _;

    struct BlackHole;

    impl Sink for BlackHole {
        fn emit(&self, _e: Event) {}

        fn record_memory_recall(&self, _a: MemoryRecallAudit) {}
    }

    /// A controller pointed at a closed port: nothing here reaches a
    /// provider, and the transcript stays unpinned.
    fn controller(label: &str, root: &str) -> Arc<TurnController> {
        TurnController::new(TurnControllerParts {
            config: AgentConfig::default(),
            provider: std::sync::Arc::new(
                build_client(&ClientConfig::new("t", "http://127.0.0.1:1", "m"))
                    .expect("client builds"),
            ),
            registry: std::sync::Arc::new(reasonix_tools::Registry::new()),
            sink: std::sync::Arc::new(BlackHole),
            workspace_root: root.to_owned(),
            session_dir: String::new(),
            label: label.to_owned(),
            approval: None,
            policy: reasonix_agent::approval::Policy::default(),
            memory: None,
        })
    }

    async fn drive(
        ctrl: Option<Arc<TurnController>>,
        bc: Option<Arc<dyn BroadcasterHandle>>,
        method: Method,
        path: &str,
    ) -> Response {
        let request = axum::extract::Request::builder()
            .method(method)
            .uri(path)
            .body(Body::empty())
            .unwrap();
        status_routes(
            ctrl,
            bc,
            std::path::PathBuf::from("status-pairs-absent.toml"),
        )
        .oneshot(request)
        .await
        .expect("router call")
    }

    async fn json_of(response: Response) -> (axum::http::StatusCode, Value, String) {
        let status = response.status();
        let raw = axum::body::to_bytes(response.into_body(), 1 << 20)
            .await
            .unwrap();
        let text = String::from_utf8_lossy(&raw).into_owned();
        (
            status,
            serde_json::from_str(&text).expect("status body is JSON"),
            text,
        )
    }

    #[test]
    fn an_empty_snapshot_writes_every_fixed_key_and_no_conditional_one() {
        let body = StatusSnapshot::default().body();
        let keys: Vec<&str> = body.keys().copied().collect();
        assert_eq!(
            keys,
            {
                let mut sorted = FIXED_KEYS.to_vec();
                sorted.sort_unstable();
                sorted
            },
            "Go marshals a map, so the wire order is the sorted key order"
        );
        for key in CONDITIONAL_KEYS {
            assert!(!body.contains_key(key), "{key} has no value to carry");
        }
    }

    #[test]
    fn a_conditional_key_appears_only_where_it_has_a_value() {
        let snap = StatusSnapshot {
            plan_phase: Some("executing".to_owned()),
            vision: Some(false),
            last_usage: Some(Value::Null),
            ..StatusSnapshot::default()
        };
        let body = snap.body();
        assert_eq!(body["planPhase"], json!("executing"));
        assert_eq!(
            body["vision"],
            json!(false),
            "a declared false is an answer, not an absence"
        );
        assert!(
            body["lastUsage"].is_null() && body.contains_key("lastUsage"),
            "a present null is not an absent key"
        );
        assert_eq!(body.len(), FIXED_KEYS.len() + 3, "nothing else arrives");
    }

    #[test]
    fn the_usage_views_answer_in_go_s_names() {
        let state = SessionUsageState {
            work_ms: 4200,
            sources: vec![reasonix_session::fanout::SourceUsageRow {
                source: "executor".to_owned(),
                requests: 2,
                prompt_tokens: 1500,
                completion_tokens: 300,
                cache_hit_tokens: 1100,
                cache_miss_tokens: 400,
                cache_unknown_tokens: 0,
                cost: CostQuote::default(),
            }],
            cold_start: Some(reasonix_session::fanout::ColdStartRow {
                prompt_tokens: 1500,
                cache_hit_tokens: 0,
                cache_miss_tokens: 1500,
                cache_unknown_tokens: 1500,
            }),
            cost_quote: CostQuote::default(),
        };
        let body = json!(usage_view(&state));
        let names: Vec<&str> = body
            .as_object()
            .expect("the view serialises to an object")
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(
            names,
            vec![
                "cacheHit",
                "cacheMiss",
                "coldStart",
                "completionTokens",
                "promptTokens",
                "requests",
                "sources",
                "workMs"
            ],
            "cacheUnknown is omitempty (zero absent), and the totals are the source sums"
        );
        assert_eq!(body["requests"], json!(2));
        assert_eq!(body["promptTokens"], json!(1500));
        assert_eq!(body["workMs"], json!(4200));
        let source = &body["sources"][0];
        assert_eq!(source["source"], json!("executor"));
        assert_eq!(source["cacheUnknown"], json!(null), "zero is omitted");
        let cold = &body["coldStart"];
        assert_eq!(cold["cacheUnknown"], json!(1500));
        assert_eq!(cold["cacheHit"], json!(0), "a written zero is an answer");
    }

    #[test]
    fn bypass_is_the_same_answer_as_auto_approve_tools() {
        let snap = StatusSnapshot {
            auto_approve_tools: true,
            ..StatusSnapshot::default()
        };
        let body = snap.body();
        assert_eq!(body["bypass"], body["autoApproveTools"]);
        assert_eq!(body["bypass"], json!(true));
    }

    #[test]
    fn the_goal_view_answers_in_go_s_seven_names() {
        let view = GoalRuntimeView {
            turns_used: 3,
            tokens_used: 900,
            requests_used: 4,
            work_duration_ms: 1500,
            no_progress_turns: 1,
            last_reason: "kept going".to_owned(),
            stop_cause: String::new(),
        };
        let body = json!(view);
        let mut names: Vec<&str> = body
            .as_object()
            .expect("the view serialises to an object")
            .keys()
            .map(String::as_str)
            .collect();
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
            "an empty stopCause is absent (goal_runtime_view.go omitempty), and the budget limits are json:\"-\""
        );
        assert_eq!(body["workDurationMs"], json!(1500));
        assert_eq!(body["lastReason"], json!("kept going"));
    }

    #[test]
    fn a_controller_with_no_goal_sidecar_omits_goalruntime() {
        let ctrl = controller("deepseek-chat", "/work/root");
        assert!(
            goal_runtime_of(&ctrl).is_none(),
            "no bound transcript, no goal state: the key is absent, not zero"
        );
    }

    #[tokio::test]
    async fn the_route_answers_the_controllers_own_state() {
        let ctrl = controller("deepseek-chat", "/work/root");
        let (status, json, raw) =
            json_of(drive(Some(ctrl), None, Method::GET, "/status").await).await;
        assert_eq!(status, axum::http::StatusCode::OK);
        assert!(raw.ends_with('\n'), "writeJSON terminates the body");
        assert_eq!(json["label"], "deepseek-chat");
        assert_eq!(json["workspaceRoot"], "/work/root");
        assert_eq!(json["running"], false);
        assert_eq!(json["busy"], false);
        assert_eq!(json["sessionPath"], "");
        assert_eq!(json["cwd"], "");
        // Go writes both usage keys unconditionally; a handle-less runtime
        // answers the same zero a fresh Go session does.
        assert!(
            json["sessionUsage"].is_object() && json["sessionCostQuote"].is_object(),
            "the usage pair is unconditional, not absent"
        );
        assert_eq!(json["sessionUsage"]["sources"], json!([]));
        assert_eq!(json["sessionUsage"]["workMs"], json!(0));
        // Go writes the decisions key unconditionally (settings.go:231): an
        // idle run answers the empty set, not an absence.
        assert_eq!(json["decisions"], json!([]));
        assert_eq!(
            json.as_object().map(|m| m.len()),
            Some(FIXED_KEYS.len() + 3)
        );
    }

    #[tokio::test]
    async fn an_admitted_turn_marks_both_running_keys() {
        let ctrl = controller("deepseek-chat", "/work/root");
        let (_, idle, _) =
            json_of(drive(Some(ctrl.clone()), None, Method::GET, "/status").await).await;
        assert!(ctrl.try_admit());
        let (_, active, _) = json_of(drive(Some(ctrl), None, Method::GET, "/status").await).await;
        assert_eq!(idle["running"], false);
        assert_eq!(active["running"], true);
        assert_eq!(active["busy"], true);
    }

    #[tokio::test]
    async fn the_two_running_keys_are_not_one_answer() {
        let snap = StatusSnapshot {
            busy: true,
            ..StatusSnapshot::default()
        };
        let body = snap.body();
        assert_eq!(
            (body["running"].clone(), body["busy"].clone()),
            (json!(false), json!(true)),
            "busy holds through the previous turn's delivery while running does not"
        );
    }

    #[tokio::test]
    async fn a_post_to_status_is_a_typed_method_refusal() {
        let (status, json, _) =
            json_of(drive(Some(controller("l", "/r")), None, Method::POST, "/status").await).await;
        assert_eq!(status, axum::http::StatusCode::METHOD_NOT_ALLOWED);
        assert_eq!(json["code"], crate::refuse::METHOD_NOT_ALLOWED);
    }

    #[tokio::test]
    async fn a_host_owned_runtime_refuses_rather_than_reporting_zeros() {
        let response = drive(None, None, Method::GET, "/status").await;
        assert_eq!(
            response.status(),
            axum::http::StatusCode::INTERNAL_SERVER_ERROR
        );
        let body = axum::body::to_bytes(response.into_body(), 1 << 20)
            .await
            .unwrap();
        assert_eq!(body.as_ref(), b"session status is not part of this build\n");
    }

    // `decision_kind` mirrors Go's `approvalDecisionKind`. The recovery and
    // plan payloads have no producer in this build yet: these arms are the
    // shape's, not a live run's — ask and tool ride the /status effect tests.
    #[test]
    fn a_recovery_payload_names_the_call_that_settles_it() {
        let approval = Approval {
            tool: "restore_checkpoint".to_owned(),
            recovery: Some(reasonix_contract::eventwire::approval::RecoveryApproval::default()),
            ..Approval::default()
        };
        assert_eq!(decision_kind(&approval), "recovery_approval");
    }

    #[test]
    fn the_plan_gate_names_the_call_that_settles_it() {
        let approval = Approval {
            tool: "exit_plan_mode".to_owned(),
            ..Approval::default()
        };
        assert_eq!(decision_kind(&approval), "plan_approval");
    }

    #[test]
    fn an_ordinary_call_settles_as_a_tool_approval() {
        let approval = Approval {
            tool: "bash".to_owned(),
            ..Approval::default()
        };
        assert_eq!(decision_kind(&approval), "tool_approval");
    }

    #[test]
    fn the_decisions_projection_sorts_by_id_and_names_the_ask_kind() {
        use reasonix_contract::eventwire::ask::Ask;
        let prompts = PendingPrompts {
            approvals: vec![
                Approval {
                    id: "a2".to_owned(),
                    tool: "bash".to_owned(),
                    ..Approval::default()
                },
                Approval {
                    id: "a1".to_owned(),
                    tool: "remember".to_owned(),
                    ..Approval::default()
                },
            ],
            asks: vec![Ask {
                id: "a3".to_owned(),
                questions: vec![AskQuestion {
                    id: "q1".to_owned(),
                    ..AskQuestion::default()
                }],
                ..Ask::default()
            }],
        };
        let decisions = decisions_of(&prompts);
        let order: Vec<&str> = decisions.iter().map(|d| d.id.as_str()).collect();
        assert_eq!(order, vec!["a1", "a2", "a3"], "the projection holds still");
        assert_eq!(decisions[2].kind, "ask");
        assert_eq!(decisions[2].questions.len(), 1);
        assert_eq!(decisions[0].kind, "tool_approval");
    }
}
