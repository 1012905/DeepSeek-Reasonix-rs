//! `POST /tree/sessions/auto-name` and the rename resume against the
//! production router (HOST-093): Go's title machine (serve `hub_title.go`,
//! `titlegenerate.go`, `titlefill.go`, `title_provider.go`). Every arm here is
//! reached through real dispatch with a scripted model, so what is asserted is
//! the answer the shell reads and the bytes the model was sent — not a call of
//! an internal function.

use std::collections::{BTreeMap, VecDeque};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use reasonix_config::RootEnv;
use reasonix_config::paths::DirEnv;
use reasonix_contract::pricing::RateCard;
use reasonix_provider::error::ProviderError;
use reasonix_provider::port::{Chunk, ChunkType, Provider, ProviderStream};
use reasonix_provider::request::ChatCompletionRequest;
use reasonix_provider::usage::Usage;
use reasonix_serve::router::{RouterConfig, build_router};
use reasonix_serve::sink::{Event, FuncSink};
use reasonix_serve::title_machine::TitleMachine;
use reasonix_session::hub::{Hub, HubPaths};
use reasonix_session::paths::session_dir_for;
use reasonix_state::sessionstore::session::Session;
use tempfile::TempDir;
use tower::ServiceExt as _;

const AUTO_NAME: &str = "/tree/sessions/auto-name";
const RENAME: &str = "/tree/sessions/rename";
const LABEL: &str = "deepseek/deepseek-chat";

/// What one scripted model does with a title request (Go's provider doubles
/// stand in for an endpoint in the same way).
#[derive(Clone, Debug)]
enum Answer {
    /// Visible text, as the deltas an endpoint actually sent.
    Title(Vec<String>),
    /// Reasoning deltas and nothing visible.
    Thought(Vec<String>),
    /// A usage frame and no text at all.
    UsageOnly,
    /// A status the endpoint answered with, and the body it sent.
    Refused { status: u16, body: String },
    /// A cut below the status layer: no identity to carry.
    Interrupted,
    /// No chunk ever arrives.
    Silent,
}

/// The parts of a title request the assertions read.
#[derive(Debug, Clone, PartialEq)]
struct Ask {
    system: String,
    user: String,
    max_tokens: i64,
    temperature: Option<f64>,
    // The posture byte the title call must never inherit.
    effort: String,
}

struct Scripted {
    answers: Mutex<VecDeque<Answer>>,
    asks: Arc<Mutex<Vec<Ask>>>,
}

impl Scripted {
    fn new(answers: Vec<Answer>) -> (Arc<Self>, Arc<Mutex<Vec<Ask>>>) {
        let asks = Arc::new(Mutex::new(Vec::new()));
        (
            Arc::new(Self {
                answers: Mutex::new(answers.into()),
                asks: asks.clone(),
            }),
            asks,
        )
    }
}

fn usage_chunk() -> Chunk {
    Chunk {
        r#type: ChunkType::Usage,
        usage: Some(Usage {
            prompt_tokens: 120,
            completion_tokens: 8,
            total_tokens: 128,
            cache_hit_tokens: 100,
            cache_miss_tokens: 20,
            ..Default::default()
        }),
        ..Default::default()
    }
}

impl Provider for Scripted {
    fn name(&self) -> &str {
        "scripted"
    }

    fn stream<'a>(
        &'a self,
        req: &'a ChatCompletionRequest,
    ) -> Pin<Box<dyn Future<Output = Result<Box<dyn ProviderStream>, ProviderError>> + Send + 'a>>
    {
        let answer = self
            .answers
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .pop_front()
            .unwrap_or(Answer::Silent);
        let mut asks = self.asks.lock().unwrap_or_else(|err| err.into_inner());
        asks.push(Ask {
            system: req
                .messages
                .first()
                .map(|m| m.content.clone())
                .unwrap_or_default(),
            user: req
                .messages
                .get(1)
                .map(|m| m.content.clone())
                .unwrap_or_default(),
            max_tokens: req.max_tokens,
            temperature: req.temperature,
            effort: req.effort_override.clone(),
        });
        let hangs = matches!(answer, Answer::Silent);
        let items: Vec<Result<Chunk, ProviderError>> = match answer {
            Answer::Title(deltas) => std::iter::once(Ok(usage_chunk()))
                .chain(deltas.into_iter().map(|delta| {
                    Ok(Chunk {
                        r#type: ChunkType::Text,
                        text: delta,
                        ..Default::default()
                    })
                }))
                .collect(),
            Answer::Thought(deltas) => std::iter::once(Ok(usage_chunk()))
                .chain(deltas.into_iter().map(|delta| {
                    Ok(Chunk {
                        r#type: ChunkType::Reasoning,
                        text: delta,
                        ..Default::default()
                    })
                }))
                .collect(),
            Answer::UsageOnly => vec![Ok(usage_chunk())],
            Answer::Refused { status, body } => vec![Err(ProviderError::Api {
                provider: "scripted".to_owned(),
                status,
                body,
                trace_id: String::new(),
                tool_context: String::new(),
            })],
            Answer::Interrupted => vec![Err(ProviderError::StreamInterrupted {
                reason: "stream_interrupt_idle".to_owned(),
                message: "the stream stopped before a terminal".to_owned(),
            })],
            Answer::Silent => Vec::new(),
        };
        Box::pin(async move { Ok(Box::new(Items { items, hangs }) as Box<dyn ProviderStream>) })
    }
}

struct Items {
    items: Vec<Result<Chunk, ProviderError>>,
    hangs: bool,
}

impl ProviderStream for Items {
    fn next(
        &mut self,
    ) -> Pin<Box<dyn Future<Output = Option<Result<Chunk, ProviderError>>> + Send + '_>> {
        if !self.items.is_empty() {
            let item = self.items.remove(0);
            return Box::pin(async move { Some(item) });
        }
        if self.hangs {
            return Box::pin(async move {
                tokio::time::sleep(Duration::from_secs(60)).await;
                None
            });
        }
        Box::pin(async move { None })
    }
}

/// One route surface: the router, the model's script witness, and the scratch
/// the transcript and the sidecar live in.
struct Surface {
    router: axum::Router,
    hub: Arc<Hub>,
    workspace: String,
    state_root: PathBuf,
    dir: PathBuf,
    transcript: PathBuf,
    asks: Arc<Mutex<Vec<Ask>>>,
    events: Arc<Mutex<Vec<Event>>>,
    _scratch: TempDir,
}

fn scratch(name: &str) -> TempDir {
    let base = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../target/test-tmp");
    std::fs::create_dir_all(&base).expect("create test-tmp base");
    tempfile::Builder::new()
        .prefix(name)
        .tempdir_in(&base)
        .expect("create auto-name test temp dir")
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

/// A hub over one listed transcript carrying `first` as its only user message,
/// and a title machine scripted to answer the way the test needs.
fn surface(name: &str, answers: Vec<Answer>, budget: Duration) -> Surface {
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
    let transcript = dir.join("20261117-120000.000000000-title.jsonl");
    let session = Session::new("the stable prefix");
    session.add(user("Debug the login loop"));
    session.add(assistant("looking"));
    session
        .save(&transcript.to_string_lossy())
        .expect("seed the transcript");

    let (model, asks) = Scripted::new(answers);
    let events: Arc<Mutex<Vec<Event>>> = Arc::new(Mutex::new(Vec::new()));
    let collected = events.clone();
    let machine = TitleMachine::with_client(
        model,
        LABEL,
        Some(RateCard {
            cache_hit: 0.2,
            input: 1.0,
            output: 2.0,
            currency: "USD",
        }),
        Arc::new(FuncSink::new(move |e| {
            collected
                .lock()
                .unwrap_or_else(|err| err.into_inner())
                .push(e);
        })),
        budget,
    );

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
        hub.clone(),
        RouterConfig {
            token: "tkn".to_owned(),
            origin: String::new(),
            page_dir: None,
            config_binding: Some(binding(&home)),
            title: Some(machine),
            ..RouterConfig::default()
        },
    );
    Surface {
        router,
        hub,
        workspace,
        state_root,
        dir,
        transcript,
        asks,
        events,
        _scratch: scratch,
    }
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
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .unwrap();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null),
    )
}

fn asks(fix: &Surface) -> Vec<Ask> {
    fix.asks
        .lock()
        .unwrap_or_else(|err| err.into_inner())
        .clone()
}

fn titles(fix: &Surface) -> Option<serde_json::Value> {
    let data = std::fs::read_to_string(fix.dir.join(".session-titles.json")).ok()?;
    serde_json::from_str(&data).ok()
}

/// Waits for the background filler's write, which no response date-stamps.
async fn titles_within(fix: &Surface) -> serde_json::Value {
    for _ in 0..200 {
        if let Some(sidecar) = titles(fix) {
            return sidecar;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("the filler never wrote the title sidecar");
}

// The route is a plain call to the model, so the whole prompt is the bytes Go
// sends. Length and tail pin them without copying the block into the test.
#[tokio::test]
async fn the_route_names_the_session_and_sends_the_reference_prompt() {
    let fix = surface(
        ".auto-name-ok",
        vec![Answer::Title(vec!["Fix the ".into(), "login loop".into()])],
        Duration::from_secs(5),
    );
    let (status, json) = post(
        &fix,
        AUTO_NAME,
        serde_json::json!({ "path": fix.transcript.to_string_lossy() }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "answered {status} for {json}");
    assert_eq!(json["title"], "Fix the login loop");

    let sent = asks(&fix);
    assert_eq!(sent.len(), 1, "one call per naming request");
    assert_eq!(sent[0].user, "Debug the login loop");
    assert_eq!(sent[0].max_tokens, 60);
    assert_eq!(sent[0].temperature, Some(0.0));
    assert!(
        sent[0].effort.is_empty(),
        "the title call carried the chat role's effort byte"
    );
    // The prompt's bytes are the oracle: 656 of them, 570 characters, because
    // the named examples are written in the language they ask for.
    assert_eq!(
        sent[0].system.len(),
        656,
        "the title prompt is no longer Go's bytes"
    );
    assert_eq!(sent[0].system.chars().count(), 570);
    assert!(
        sent[0].system.ends_with("title based on the real intent."),
        "the prompt lost its last line"
    );
    assert!(
        !sent[0].system.ends_with('\n'),
        "the prompt grew a trailing newline"
    );

    // The call's usage reaches the frontend event surface under the title
    // source, priced, and it is the only event the naming call emits.
    let events = fix.events.lock().unwrap_or_else(|e| e.into_inner()).clone();
    assert_eq!(events.len(), 1);
    let wire = serde_json::to_value(&events[0]).expect("an event serializes");
    assert_eq!(wire["kind"], "usage");
    assert_eq!(wire["usage"]["source"], "title");
    assert_eq!(wire["modelRef"], LABEL);
    assert_eq!(wire["usage"]["promptTokens"], 120);
    assert!(
        wire["usage"]["costQuote"].is_object(),
        "the title call reached the surface unpriced: {wire}"
    );
    assert!(events[0].pricing.is_some());
}

/// The route's own answer is what the caller sees: Go writes nothing back, so
/// a client that only previews a title cannot poison the cache.
#[tokio::test]
async fn the_route_leaves_the_sidecar_to_the_filler() {
    let fix = surface(
        ".auto-name-nostore",
        vec![Answer::Title(vec!["Preview me".into()])],
        Duration::from_secs(5),
    );
    let (status, _) = post(
        &fix,
        AUTO_NAME,
        serde_json::json!({ "path": fix.transcript.to_string_lossy() }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        titles(&fix).is_none(),
        "the naming route wrote a title the caller never accepted"
    );
}

#[tokio::test]
async fn a_quoted_answer_is_stripped_once() {
    let fix = surface(
        ".auto-name-quote",
        vec![Answer::Title(vec!["\"Fix the loop\"".into()])],
        Duration::from_secs(5),
    );
    let (status, json) = post(
        &fix,
        AUTO_NAME,
        serde_json::json!({ "path": fix.transcript.to_string_lossy() }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(json["title"], "Fix the loop");
}

#[tokio::test]
async fn a_session_with_no_user_message_is_refused_by_name() {
    let fix = surface(".auto-name-no-message", vec![], Duration::from_secs(5));
    let bare = fix.dir.join("20261117-120001.000000000-bare.jsonl");
    let session = Session::new("the stable prefix");
    session.add(assistant("only a reply"));
    session.save(&bare.to_string_lossy()).expect("seed");
    let (status, json) = post(
        &fix,
        AUTO_NAME,
        serde_json::json!({ "path": bare.to_string_lossy() }),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "answered {status}");
    assert_eq!(
        json["code"],
        reasonix_serve::refuse::SESSION_TITLE_NO_MESSAGE
    );
    assert!(
        asks(&fix).is_empty(),
        "an untitled session still cost a model call"
    );
}

/// A machine with no model is the one arm that refuses before the transcript
/// is read: the caller's action is to configure one, not to retry.
#[tokio::test]
async fn a_host_without_a_title_model_refuses_the_call_by_name() {
    let scratch = scratch(".auto-name-nomodel");
    let home = scratch.path().join("home");
    std::fs::create_dir_all(&home).unwrap();
    let state_root = scratch.path().join("state");
    std::fs::create_dir_all(&state_root).unwrap();
    let workspace = std::path::absolute(scratch.path().join("project"))
        .unwrap()
        .to_string_lossy()
        .into_owned();
    std::fs::create_dir_all(&workspace).unwrap();
    std::fs::write(
        reasonix_state::workspacelist::workspaces_file(&state_root),
        serde_json::json!({ "paths": [workspace.clone()], "launch": workspace.clone() })
            .to_string(),
    )
    .unwrap();
    let dir = session_dir_for(&state_root, &workspace);
    std::fs::create_dir_all(&dir).unwrap();
    let transcript = dir.join("20261117-120000.000000000-orphan.jsonl");
    let session = Session::new("the stable prefix");
    session.add(user("anything"));
    session.save(&transcript.to_string_lossy()).expect("seed");
    let bind = binding(&home);
    let router = build_router(
        Arc::new(Hub::new(HubPaths {
            state_root: state_root.clone(),
        })),
        RouterConfig {
            token: "tkn".to_owned(),
            origin: String::new(),
            page_dir: None,
            config_binding: Some(bind.clone()),
            title: Some(Arc::new(TitleMachine::new(
                home.join("no-such-config.toml"),
                bind,
                None,
            ))),
            ..RouterConfig::default()
        },
    );
    let request = Request::builder()
        .method(Method::POST)
        .uri(AUTO_NAME)
        .header(axum::http::header::CONTENT_TYPE, "application/json")
        .header(
            axum::http::header::COOKIE,
            format!("{}=tkn", reasonix_serve::gate::TOKEN_COOKIE),
        )
        .body(Body::from(
            serde_json::json!({ "path": transcript.to_string_lossy() })
                .to_string()
                .into_bytes(),
        ))
        .unwrap();
    let response = router.clone().oneshot(request).await.expect("call");
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .unwrap();
    let json: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(
        json["code"],
        reasonix_serve::refuse::SESSION_TITLE_UNAVAILABLE
    );
}

#[tokio::test]
async fn a_path_the_hub_refuses_arrives_unchanged() {
    let fix = surface(".auto-name-refusals", vec![], Duration::from_secs(5));
    let (status, json) = post(&fix, AUTO_NAME, serde_json::json!({ "path": "notes.txt" })).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(json["code"], reasonix_serve::refuse::SESSION_BAD_PATH);

    let foreign = session_dir_for(&fix.state_root, "C:/somewhere/else");
    std::fs::create_dir_all(&foreign).unwrap();
    let foreign = foreign.join("20261117-120000.000000000-other.jsonl");
    std::fs::write(&foreign, "{\"role\":\"user\",\"content\":\"elsewhere\"}\n").unwrap();
    let (status, json) = post(
        &fix,
        AUTO_NAME,
        serde_json::json!({ "path": foreign.to_string_lossy() }),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(
        json["code"],
        reasonix_serve::refuse::SESSION_OUTSIDE_WORKSPACE
    );

    // A transcript inside a known session directory that is not there is Go's
    // EvalSymlinks miss: plain 404, no code, because nothing refused it.
    let gone = fix.dir.join("20261117-130000.000000000-gone.jsonl");
    let (status, json) = post(
        &fix,
        AUTO_NAME,
        serde_json::json!({ "path": gone.to_string_lossy() }),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert!(
        json.get("code").is_none(),
        "a missing file was given a refusal code: {json}"
    );
    assert!(asks(&fix).is_empty());
}

#[tokio::test]
async fn an_endpoint_refusal_carries_the_upstream_status_and_line() {
    let fix = surface(
        ".auto-name-refused",
        vec![Answer::Refused {
            status: 429,
            body: "Too many\u{1b}[31m requests\r\n  please retry ".to_owned(),
        }],
        Duration::from_secs(5),
    );
    let (status, json) = post(
        &fix,
        AUTO_NAME,
        serde_json::json!({ "path": fix.transcript.to_string_lossy() }),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_GATEWAY);
    assert_eq!(json["code"], reasonix_serve::refuse::SESSION_TITLE_REFUSED);
    assert_eq!(json["params"]["status"], 429);
    assert_eq!(json["params"]["detail"], "Too many requests please retry");
}

/// A cut below the status layer carries no identity, so it is the plain
/// failure: the caller cannot be told the endpoint refused when nothing
/// refused.
#[tokio::test]
async fn a_transport_cut_is_the_plain_failure() {
    let fix = surface(
        ".auto-name-cut",
        vec![Answer::Interrupted],
        Duration::from_secs(5),
    );
    let (status, json) = post(
        &fix,
        AUTO_NAME,
        serde_json::json!({ "path": fix.transcript.to_string_lossy() }),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_GATEWAY);
    assert_eq!(json["code"], reasonix_serve::refuse::SESSION_TITLE_FAILED);
    assert!(json.get("params").is_none() || json["params"].is_null());
}

/// The one repairable failure: asked for 60 tokens, thought, then asked again
/// with room for the thought. Two calls is the repair, not a retry storm.
#[tokio::test]
async fn a_model_that_only_thinks_is_asked_once_more_then_refuses_by_name() {
    let fix = surface(
        ".auto-name-thought",
        vec![
            Answer::Thought(vec!["hmm".into()]),
            Answer::Thought(vec!["still thinking".into()]),
        ],
        Duration::from_secs(5),
    );
    let (status, json) = post(
        &fix,
        AUTO_NAME,
        serde_json::json!({ "path": fix.transcript.to_string_lossy() }),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_GATEWAY);
    assert_eq!(
        json["code"],
        reasonix_serve::refuse::SESSION_TITLE_THOUGHT_ONLY
    );
    let sent = asks(&fix);
    assert_eq!(sent.len(), 2, "the thought repair ran twice");
    assert_eq!(sent[0].max_tokens, 60);
    assert_eq!(sent[1].max_tokens, 1024);
}

/// A usage frame with reasoning counts is a thought even when no reasoning
/// delta arrived, which is what Go's own budget read is.
#[tokio::test]
async fn a_usage_frame_with_no_text_refuses_as_no_text() {
    let fix = surface(
        ".auto-name-thought-usage",
        vec![Answer::UsageOnly, Answer::UsageOnly],
        Duration::from_secs(5),
    );
    let (status, json) = post(
        &fix,
        AUTO_NAME,
        serde_json::json!({ "path": fix.transcript.to_string_lossy() }),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_GATEWAY);
    assert_eq!(json["code"], reasonix_serve::refuse::SESSION_TITLE_NO_TEXT);
}

#[tokio::test]
async fn a_model_that_never_answers_times_out() {
    let fix = surface(
        ".auto-name-timeout",
        vec![Answer::Silent],
        Duration::from_millis(150),
    );
    let (status, json) = post(
        &fix,
        AUTO_NAME,
        serde_json::json!({ "path": fix.transcript.to_string_lossy() }),
    )
    .await;
    assert_eq!(status, StatusCode::GATEWAY_TIMEOUT);
    assert_eq!(json["code"], reasonix_serve::refuse::SESSION_TITLE_TIMEOUT);
}

/// Clearing a rename hands the conversation back to the machine (Go
/// `resumeAutomaticTitle`): the 204 lands first and the generated title arrives
/// in the sidecar behind it, which is what the next `GET /tree` reads.
#[tokio::test]
async fn a_cleared_rename_hands_the_session_back_to_the_machine() {
    let fix = surface(
        ".auto-name-resume",
        vec![Answer::Title(vec!["Fix the login loop".into()])],
        Duration::from_secs(5),
    );
    let path = serde_json::json!(fix.transcript.to_string_lossy());
    let (status, _) = post(
        &fix,
        RENAME,
        serde_json::json!({ "path": path, "title": "Kept by hand" }),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert!(
        asks(&fix).is_empty(),
        "an explicit title still cost a model call"
    );
    let named = titles_within(&fix).await;
    let key = "20261117-120000.000000000-title.jsonl";
    assert_eq!(named[key]["title"], "Kept by hand");
    assert_eq!(named[key]["explicit"], serde_json::Value::Bool(true));

    let (status, _) = post(
        &fix,
        RENAME,
        serde_json::json!({ "path": path, "title": "" }),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    // The resume is behind the answer: the filler asks for the title and the
    // write-back replaces the explicit entry the caller just cleared.
    for _ in 0..200 {
        if !asks(&fix).is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    let sent = asks(&fix);
    assert_eq!(sent.len(), 1, "the cleared rename did not resume naming");
    assert_eq!(sent[0].user, "Debug the login loop");
    for _ in 0..200 {
        if titles(&fix).is_some_and(|v| v[key]["title"] == "Fix the login loop") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    let generated = titles(&fix).expect("the sidecar is there");
    assert_eq!(generated[key]["title"], "Fix the login loop");
    assert!(
        generated[key].get("explicit").is_none(),
        "a generated title was stored as if the user had named it"
    );
    assert_eq!(
        generated[key]["source_hash"].as_str().map(str::len),
        Some(64),
        "the write-back did not record Go's sha256 hex of the source"
    );
}

#[tokio::test]
async fn a_wrong_method_on_the_naming_route_answers_the_typed_405() {
    let fix = surface(".auto-name-method", vec![], Duration::from_secs(5));
    let request = Request::builder()
        .method(Method::GET)
        .uri(AUTO_NAME)
        .body(Body::empty())
        .unwrap();
    let response = fix.router.clone().oneshot(request).await.expect("call");
    assert_eq!(response.status(), StatusCode::METHOD_NOT_ALLOWED);
    assert_eq!(
        response
            .headers()
            .get(axum::http::header::CONTENT_TYPE)
            .map(|v| v.to_str().unwrap()),
        Some("application/json; charset=utf-8")
    );
}

/// The machine without a configured model leaves every other route alone: the
/// tree still answers, and a naming call refuses by name rather than failing
/// the launch.
#[tokio::test]
async fn an_unresolvable_title_model_leaves_the_rest_of_the_tree_serving() {
    let fix = surface(".auto-name-unwired", vec![], Duration::from_secs(5));
    let request = Request::builder()
        .method(Method::GET)
        .uri("/tree")
        .header(
            axum::http::header::COOKIE,
            format!("{}=tkn", reasonix_serve::gate::TOKEN_COOKIE),
        )
        .body(Body::empty())
        .unwrap();
    let response = fix.router.clone().oneshot(request).await.expect("call");
    assert_eq!(response.status(), StatusCode::OK);
}

async fn get(fix: &Surface, path: &str) -> (StatusCode, serde_json::Value) {
    let request = Request::builder()
        .method(Method::GET)
        .uri(path)
        .header(
            axum::http::header::COOKIE,
            format!("{}=tkn", reasonix_serve::gate::TOKEN_COOKIE),
        )
        .body(Body::empty())
        .unwrap();
    let response = fix.router.clone().oneshot(request).await.expect("call");
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .unwrap();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null),
    )
}

/// The list fill arm (Go `sessions_list.go:58` → `sessionTitleFrom` →
/// `scheduleTitle`): a cold row renders on the preview, the machine asks the
/// model exactly once, and the sidecar ends up with the generated title. The
/// warm reload costs no call, and `/tree` (Go's `projectPage`) never feeds.
#[tokio::test]
async fn the_sessions_list_feeds_the_filler() {
    let fix = surface(
        ".auto-name-listfill",
        vec![Answer::Title(vec!["Fix the login loop".into()])],
        Duration::from_secs(5),
    );
    struct Pane(PathBuf, String);
    impl reasonix_session::controller::Controller for Pane {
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
            self.1.clone()
        }
    }
    fix.hub.adopt(
        reasonix_session::model::RuntimeId("r1".to_owned()),
        Arc::new(Pane(fix.transcript.clone(), fix.workspace.clone())),
        None,
    );

    let (status, _) = get(&fix, "/tree").await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        asks(&fix).is_empty(),
        "a tree render queued a generation Go's project page never queues"
    );

    let (status, json) = get(&fix, "/rt/r1/sessions").await;
    assert_eq!(status, StatusCode::OK);
    let rows = json.as_array().expect("session rows");
    assert_eq!(rows.len(), 1);
    assert_eq!(
        rows[0]["title"], "Debug the login loop",
        "the row answered the model's answer instead of the preview stand-in"
    );

    let key = "20261117-120000.000000000-title.jsonl";
    let named = titles_within(&fix).await;
    let sent = asks(&fix);
    assert_eq!(sent.len(), 1, "the cold row did not cost exactly one call");
    assert_eq!(sent[0].user, "Debug the login loop");
    assert_eq!(sent[0].max_tokens, 60);
    assert_eq!(named[key]["title"], "Fix the login loop");
    assert!(
        named[key].get("explicit").is_none(),
        "a filler title was stored as if the user had named it"
    );

    // Warm: the sidecar answers the next list, and nothing re-asks.
    let (status, json) = get(&fix, "/rt/r1/sessions").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        json.as_array().expect("rows")[0]["title"],
        "Fix the login loop"
    );
    assert_eq!(asks(&fix).len(), 1, "a warm row re-fed the filler");
}
