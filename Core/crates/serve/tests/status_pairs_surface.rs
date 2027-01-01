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
use reasonix_config::RootEnv;
use reasonix_contract::eventwire::event::Event;
use reasonix_contract::memory_recall::MemoryRecallAudit;
use reasonix_serve::broadcaster::Broadcaster;
use reasonix_serve::gate::TOKEN_COOKIE;
use reasonix_serve::host_grants::HostGrants;
use reasonix_serve::router::{RouterConfig, build_router_with_token_mode};
use reasonix_serve::sink::Sink as _;
use reasonix_session::hub::{
    Hub, HubOptions, HubPaths, ProviderPosture, RuntimeKit, RuntimeKitFactory, RuntimeSpec,
};
use reasonix_session::model::{OpenRuntimeRequest, RuntimeId};
use reasonix_session::turns::TurnController;
use serde_json::{Value, json};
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

struct TestKit {
    /// The broadcaster the runtime took, so a test drives the same fan-out
    /// the status route reads through the real quote-sink chain.
    minted: Arc<std::sync::OnceLock<Arc<Broadcaster>>>,
    /// The approval surface the open installs, so a prompt can be live the
    /// way a turn raises one.
    approval: Option<reasonix_agent::approval::ApprovalConfig>,
}

impl TestKit {
    fn new() -> Self {
        Self {
            minted: Arc::new(std::sync::OnceLock::new()),
            approval: None,
        }
    }

    /// An interactive surface: the runtime's controller carries the broker a
    /// prompt waits on, at a timeout a test can outwait and settle.
    fn asking() -> Self {
        Self {
            minted: Arc::new(std::sync::OnceLock::new()),
            approval: Some(reasonix_agent::approval::ApprovalConfig {
                mode: reasonix_agent::approval::mode::ASK,
                timeout: std::time::Duration::from_secs(5),
            }),
        }
    }
}

impl RuntimeKitFactory for TestKit {
    fn kit(&self) -> RuntimeKit {
        let broadcaster = Arc::new(Broadcaster::new());
        let _ = self.minted.set(broadcaster.clone());
        RuntimeKit {
            broadcaster,
            sink: Arc::new(NullSink),
            approval: self.approval,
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
    /// The broadcaster this runtime's kit minted — the concrete end of the
    /// real sink chain a usage event rides.
    broadcaster: Arc<Broadcaster>,
    /// The user config the appearance route reads; the modes producer
    /// resolves the runtime's provider entry from it.
    _config_path: PathBuf,
    session_path: PathBuf,
    _scratch: TempDir,
}

/// A token-authenticated launch with one runtime whose transcript is
/// `20261117-120000-branch.jsonl` and whose user config is a stated file, so
/// every producer reads a fixture rather than the process roots.
fn surface(name: &str) -> Surface {
    surface_with(name, "", "")
}

/// `config_fixture` is the user config the router and the status producer
/// read; `model` is the reference the open request names, which becomes the
/// runtime's label and so its `model_ref`.
fn surface_with(name: &str, config_fixture: &str, model: &str) -> Surface {
    launch(name, config_fixture, model, TestKit::new())
}

/// A launch whose runtime carries the interactive approval surface, so a
/// pending prompt can be raised the way a turn raises one.
fn surface_asking(name: &str) -> Surface {
    launch(name, "", "", TestKit::asking())
}

fn launch(name: &str, config_fixture: &str, model: &str, kit_impl: TestKit) -> Surface {
    let scratch = scratch(name);
    let state = scratch.path().join("state");
    let workspace = scratch.path().join("ws");
    std::fs::create_dir_all(&workspace).expect("create workspace");
    std::fs::create_dir_all(&state).expect("create session state dir");
    let root = workspace.to_string_lossy().into_owned();
    let config_path = scratch.path().join("config.toml");
    std::fs::write(&config_path, config_fixture).expect("write the config fixture");
    let session_path = state.join(TRANSCRIPT);
    let kit = Arc::new(kit_impl);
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
            kit: kit.clone(),
            extension_surfaces: None,
            legacy_migration: None,
            legacy_listings: None,
        },
    ));
    let summary = hub
        .open_runtime(OpenRuntimeRequest {
            root,
            session_path: session_path.to_string_lossy().into_owned(),
            model: model.to_owned(),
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
                config_binding: Some(RootEnv::for_home(&scratch.path().to_string_lossy())),
                ..RouterConfig::default()
            },
            true,
        ),
        hub,
        ctrl,
        broadcaster: kit
            .minted
            .get()
            .expect("the runtime took the minted broadcaster")
            .clone(),
        _config_path: config_path,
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

/// Emits one usage event through the real sink chain — boot wraps the
/// broadcaster in the quote sink before emitters ever see it — and answers
/// the status body. `source` files the quote under a named usage source.
fn emit_usage(host: &Surface, source: &str, prompt: i64, completion: i64, hit: i64, miss: i64) {
    use reasonix_contract::eventwire::usage::Usage;
    let chained = reasonix_serve::sink::cost_quote_sink(host.broadcaster.clone(), None);
    chained.emit(Event {
        kind: "usage".to_owned(),
        model_ref: "deepseek/deepseek-v4-flash".to_owned(),
        usage: Some(Usage {
            prompt_tokens: prompt,
            completion_tokens: completion,
            cache_hit_tokens: hit,
            cache_miss_tokens: miss,
            source: source.to_owned(),
            ..Usage::default()
        }),
        ..Event::default()
    });
}

/// Go settings.go:265-266 writes the usage pair unconditionally, and a usage
/// event priced by the quote sink reaches it: the row carries the split
/// totals in Go's names, its cost fact, and the opening executor request as
/// `coldStart`.
#[tokio::test]
async fn a_priced_usage_event_reaches_the_status_body() {
    let host = surface("status-usage-quote");
    emit_usage(&host, "", 1500, 300, 1100, 400);

    let (status, body) = ask(&host.app, &status_path(&host.hub)).await;
    assert_eq!(status, StatusCode::OK, "{body}");

    let usage = body["sessionUsage"].as_object().expect("usage object");
    let mut names: Vec<&str> = usage.keys().map(String::as_str).collect();
    names.sort_unstable();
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
        "cacheUnknown is omitempty (a split prompt reports none) and a single-currency session carries no originalTotals buckets: {usage:?}"
    );
    assert_eq!(usage["requests"], 1);
    assert_eq!(usage["promptTokens"], 1500);
    assert_eq!(usage["completionTokens"], 300);
    assert_eq!(usage["cacheHit"], 1100);
    assert_eq!(usage["cacheMiss"], 400);
    let source = &usage["sources"][0];
    assert_eq!(
        source["source"], "executor",
        "an unnamed source files under executor"
    );
    assert_eq!(source["requests"], 1);
    assert_eq!(source["promptTokens"], 1500);
    let cost = source["cost"].as_object().expect("the cost fact");
    assert_eq!(cost["estimated"], true);
    assert_eq!(cost["coverage"], "incomplete");
    assert_eq!(cost["displayStatus"], "unavailable");
    assert_eq!(cost["incompleteReason"], "no_price");
    let cold = &usage["coldStart"];
    assert_eq!(cold["promptTokens"], 1500);
    assert_eq!(cold["cacheHit"], 1100);
    assert_eq!(cold["cacheMiss"], 400);
    assert!(
        cold.get("cacheUnknown").is_none(),
        "a split prompt is not unknown: {cold}"
    );
    assert!(body["sessionCostQuote"].is_object(), "{body}");
}

/// A priced call the sink leaves attached: the quote rides into the ledger
/// untouched, so a test can price two calls in different originals.
fn emit_priced_usage(host: &Surface, amount: &str, currency: &str) {
    use reasonix_contract::eventwire::usage::Usage;
    use reasonix_contract::pricing::{CostQuote, Money};
    let chained = reasonix_serve::sink::cost_quote_sink(host.broadcaster.clone(), None);
    chained.emit(Event {
        kind: "usage".to_owned(),
        model_ref: "deepseek/deepseek-v4-flash".to_owned(),
        usage: Some(Usage {
            prompt_tokens: 900,
            completion_tokens: 100,
            source: String::new(),
            cost_quote: Some(CostQuote {
                original: Money {
                    amount: amount.to_owned(),
                    currency: currency.to_owned(),
                },
                ..CostQuote::default()
            }),
            ..Usage::default()
        }),
        ..Event::default()
    });
}

/// The aggregate's per-currency buckets are the `originalTotals` the mirror
/// names (ACP-016): one source's calls priced in two originals merge into
/// buckets, and the status body carries them at the top level, sorted by code.
#[tokio::test]
async fn a_mixed_currency_session_reads_its_original_totals() {
    let host = surface("status-usage-original-totals");
    emit_priced_usage(&host, "0.12", "CNY");
    emit_priced_usage(&host, "0.03", "USD");

    let (status, body) = ask(&host.app, &status_path(&host.hub)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body["sessionUsage"]["originalTotals"],
        json!([
            {"amount": "0.12", "currency": "CNY"},
            {"amount": "0.03", "currency": "USD"},
        ]),
        "the ledger's buckets are the totals, codes in order: {body}"
    );
    assert!(
        body["sessionUsage"]["sources"][0]["cost"]["originalTotals"]
            .as_array()
            .is_some_and(|buckets| buckets.len() == 2),
        "the source's merged quote carries the same buckets: {body}"
    );
}

/// Go `CacheSplit` (quote.go:152): a request the endpoint did not split bills
/// its whole prompt as a miss and reports it as unknown too, so a hit rate
/// can leave it out.
#[tokio::test]
async fn an_unsplit_prompt_reports_itself_as_cache_unknown() {
    let host = surface("status-usage-unsplit");
    emit_usage(&host, "", 1500, 300, 0, 0);

    let (status, body) = ask(&host.app, &status_path(&host.hub)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let source = &body["sessionUsage"]["sources"][0];
    assert_eq!(source["cacheMiss"], 1500);
    assert_eq!(source["cacheUnknown"], 1500);
    let cold = &body["sessionUsage"]["coldStart"];
    assert_eq!(cold["cacheMiss"], 1500);
    assert_eq!(cold["cacheUnknown"], 1500);
}

/// Go broadcaster.go:149 keeps the answered work time of the turns that gave
/// a final answer; failed and cancelled turns add nothing (a zero
/// `workDurationMs` is not kept either).
#[tokio::test]
async fn turn_done_work_time_accrues_into_sessionusage() {
    let host = surface("status-usage-workms");
    let chained = reasonix_serve::sink::cost_quote_sink(host.broadcaster.clone(), None);
    chained.emit(Event {
        kind: "turn_done".to_owned(),
        work_duration_ms: 1500,
        ..Event::default()
    });
    chained.emit(Event {
        kind: "turn_done".to_owned(),
        work_duration_ms: 900,
        ..Event::default()
    });
    chained.emit(Event {
        kind: "turn_done".to_owned(),
        work_duration_ms: 0,
        ..Event::default()
    });

    let (status, body) = ask(&host.app, &status_path(&host.hub)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["sessionUsage"]["workMs"], 2400);
    assert!(
        body["sessionUsage"]["sources"]
            .as_array()
            .expect("sources")
            .is_empty(),
        "a turn with no priced call files no source row: {body}"
    );
}

/// The config the modes producer reads: an entry whose model declares the
/// vendor's pro mode, on the Responses wire at the vendor's own endpoint
/// (`contract/config/model_modes.go` openAIProMode).
const MODES_CONFIG: &str = "default_model = \"openai/gpt-6-sol\"\n\n[[providers]]\nname = \"openai\"\nkind = \"responses\"\nbase_url = \"https://api.openai.com/v1\"\nmodel = \"gpt-6-sol\"\n";

/// Go `settings.go:255-257` writes `modes` only where the session's model
/// declares any, and `model_modes.go:12` names the five fields the switch
/// reads — with `active` answering Go's empty-selection arm while the mode
/// selection rides HOST-087.
#[tokio::test]
async fn a_declaring_model_lists_its_modes_under_the_status_body() {
    let host = surface_with("status-modes-declared", MODES_CONFIG, "openai/gpt-6-sol");

    let (status, body) = ask(&host.app, &status_path(&host.hub)).await;
    assert_eq!(status, StatusCode::OK, "{body}");

    let modes = body["modes"].as_array().expect("modes array");
    assert_eq!(modes.len(), 1, "{modes:?}");
    let mode = &modes[0];
    let mut names: Vec<&str> = mode
        .as_object()
        .expect("mode object")
        .keys()
        .map(String::as_str)
        .collect();
    names.sort_unstable();
    assert_eq!(
        names,
        vec!["active", "costlier", "hintKey", "id", "labelKey"],
        "the five names are Go's tags, none omitempty: {mode}"
    );
    assert_eq!(mode["id"], "pro");
    assert_eq!(mode["labelKey"], "model_mode.pro");
    assert_eq!(mode["hintKey"], "model_mode.pro.hint");
    assert_eq!(mode["costlier"], true);
    assert_eq!(
        mode["active"], false,
        "no request mode is selected in this build: HOST-087"
    );
}

/// A model that declares no modes writes no `modes` key at all — which is
/// what keeps the switch off every other model's effort menu.
#[tokio::test]
async fn a_model_that_declares_no_modes_writes_no_modes_key() {
    let host = surface("status-modes-absent");

    let (status, body) = ask(&host.app, &status_path(&host.hub)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        body.get("modes").is_none(),
        "no declaration, no key: {body}"
    );
}

/// One structured question, in the shape the ask frame carries — the same
/// type the Decision envelope projects (decisions.go:53-71, one renderer).
fn one_question() -> Vec<reasonix_contract::eventwire::ask::AskQuestion> {
    use reasonix_contract::eventwire::ask::{AskOption, AskQuestion};
    vec![AskQuestion {
        id: "q1".to_owned(),
        header: "Library".to_owned(),
        prompt: "which".to_owned(),
        options: vec![
            AskOption {
                label: "A".to_owned(),
                description: String::new(),
            },
            AskOption {
                label: "B".to_owned(),
                description: String::new(),
            },
        ],
        ..AskQuestion::default()
    }]
}

/// Go `settings.go:229-231` writes the decisions key unconditionally, and an
/// ask pending on the controller's own broker reaches it as a `Decision`
/// card: the id its owner issued, the `ask` kind, and the questions in the
/// names the shell's decision pane already reads.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_pending_ask_reaches_the_status_decisions_array() {
    let host = surface_asking("status-decisions-ask");
    let ctrl = host.ctrl.clone();
    // The ask blocks its caller, so it waits on its own thread.
    let ask_ctrl = ctrl.clone();
    let asked = std::thread::spawn(move || ask_ctrl.ask(&one_question()));
    let id = loop {
        let pending = ctrl.pending_prompts();
        if let Some(pending_ask) = pending.asks.first() {
            break pending_ask.id.clone();
        }
        std::thread::sleep(std::time::Duration::from_millis(2));
    };

    let (status, body) = ask(&host.app, &status_path(&host.hub)).await;
    assert_eq!(status, StatusCode::OK, "{body}");

    let decisions = body["decisions"]
        .as_array()
        .expect("the key is present even when nothing waits");
    assert_eq!(decisions.len(), 1, "{decisions:?}");
    let card = &decisions[0];
    assert_eq!(card["id"], id, "{card}");
    assert_eq!(card["kind"], "ask");
    let questions = card["questions"].as_array().expect("questions array");
    assert_eq!(questions.len(), 1, "{card}");
    assert_eq!(questions[0]["id"], "q1");
    assert_eq!(questions[0]["header"], "Library");
    assert_eq!(questions[0]["prompt"], "which");
    assert_eq!(questions[0]["options"][0]["label"], "A");
    assert_eq!(questions[0]["options"][1]["label"], "B");
    assert!(
        questions[0].get("multi").is_none() && questions[0].get("reason").is_none(),
        "the omitempty names stay off an answer that declares none: {card}"
    );

    assert!(ctrl.answer(
        &id,
        vec![reasonix_agent::approval::AskAnswer {
            id: "q1".to_owned(),
            selected: vec!["B".to_owned()],
        }],
    ));
    asked.join().expect("ask thread").expect("ask ran");
}

/// Go raises a tool approval through the same interactive gate the
/// dispatcher calls; the card settles through `decisions` with the kind that
/// names the answering verb and no questions of its own.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_pending_tool_approval_answers_as_a_decision_without_questions() {
    let host = surface_asking("status-decisions-tool");
    let ctrl = host.ctrl.clone();
    let gate = ctrl
        .agent()
        .gate()
        .expect("the interactive surface is installed");
    let verdict = std::thread::spawn(move || {
        gate.check_verdict("config_write", &serde_json::json!({}), false)
    });
    let id = loop {
        let pending = ctrl.pending_prompts();
        if let Some(approval) = pending.approvals.first() {
            break approval.id.clone();
        }
        std::thread::sleep(std::time::Duration::from_millis(2));
    };

    let (status, body) = ask(&host.app, &status_path(&host.hub)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let decisions = body["decisions"].as_array().expect("decisions array");
    assert_eq!(decisions.len(), 1, "{decisions:?}");
    let card = &decisions[0];
    assert_eq!(card["id"], id, "{card}");
    assert_eq!(card["kind"], "tool_approval");
    assert!(
        card.get("questions").is_none(),
        "an approval names no questions: {card}"
    );

    assert!(ctrl.approve(
        &id,
        reasonix_agent::approval::DecisionInput {
            allow: true,
            ..reasonix_agent::approval::DecisionInput::default()
        },
    ));
    let verdict = verdict.join().expect("gate thread");
    assert!(verdict.allow, "{verdict:?}");
}

/// An idle run still carries the key: a frontend seals a prompt the list
/// omits as answered elsewhere, so an absent key is not an empty set.
#[tokio::test]
async fn an_idle_run_answers_an_empty_decisions_array() {
    let host = surface("status-decisions-empty");

    let (status, body) = ask(&host.app, &status_path(&host.hub)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let decisions = body["decisions"]
        .as_array()
        .expect("the key is present even when nothing waits");
    assert!(decisions.is_empty(), "{decisions:?}");
}
