//! The six machine-config settings panes against the production router. Each
//! pane's write is pinned by what lands on disk — the config bytes — because a
//! pane that answers the request it was handed while writing nothing is exactly
//! the failure the render contract exists to miss. Each test names the Go line
//! it ports.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::extract::Request;
use axum::http::Method;
use axum::http::StatusCode;
use axum::http::header::{CONTENT_TYPE, COOKIE};
use reasonix_agent::sink::Sink;
use reasonix_config::Config;
use reasonix_config::RootEnv;
use reasonix_config::paths::DirEnv;
use reasonix_contract::eventwire::event::Event;
use reasonix_contract::memory_recall::MemoryRecallAudit;
use reasonix_serve::gate::TOKEN_COOKIE;
use reasonix_serve::host_grants::HostGrants;
use reasonix_serve::refuse::{
    ASK_TIMEOUT_OUT_OF_RANGE, BAD_BODY, CONFIG_EDITING_DISABLED, CONFIG_NOT_REPAIRABLE,
    EFFORT_NO_PROVIDER, EFFORT_NOT_CONFIGURABLE, EFFORT_UNSUPPORTED_LEVEL, LOCAL_RUNTIME_REQUIRED,
    METHOD_NOT_ALLOWED, MISSING_FIELD, PERSONA_TOO_LARGE, PROGRESS_WATCH_OUT_OF_RANGE,
    SESSION_REF_OUT_OF_RANGE, SETTINGS_UNKNOWN_PRESET, TOOLS_EDITING_DISABLED, TOOLS_HOST_REQUIRED,
    TOOLS_NO_CHOICE,
};
use reasonix_serve::router::{RouterConfig, build_router, build_router_with_token_mode};
use reasonix_session::controller::Controller;
use reasonix_session::fanout::{BroadcasterHandle, Subscription, SubscriptionMode};
use reasonix_session::hub::{
    Hub, HubOptions, HubPaths, ProviderPosture, RuntimeKit, RuntimeKitFactory, RuntimeSpec,
};
use reasonix_session::model::{OpenRuntimeRequest, RuntimeId};
use reasonix_session::plan_mode::Phase;
use reasonix_tools::{FEATURE_GOAL_MODE, FEATURE_PLAN_STEPS, FEATURE_TURN_EXIT};
use tempfile::TempDir;
use tower::ServiceExt as _;

const TOKEN: &str = "tkn";

fn scratch(name: &str) -> TempDir {
    let base = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../target/test-tmp");
    std::fs::create_dir_all(&base).expect("create test-tmp base");
    tempfile::Builder::new()
        .prefix(name)
        .tempdir_in(&base)
        .expect("create settings test temp dir")
}

/// A profile whose roots are the temp dir, so a write lands where the test can
/// read it back instead of in the developer's real user config.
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

struct Surface {
    app: Router,
    hub: Arc<Hub>,
    config: PathBuf,
    _scratch: TempDir,
}

/// `surface` behind the token gate the serve CLI boots (`router.rs:174-195`):
/// plain `build_router` mints the none-mode gate, so a refusal a pane test
/// sees must be the grant guard's, not the missing auth's.
fn surface_authed(name: &str, seed: &str, grants: HostGrants) -> Surface {
    let scratch = scratch(name);
    let home = scratch.path().join("home");
    std::fs::create_dir_all(&home).expect("create home");
    let binding = binding(&home);
    let config = binding.user_config_load_path();
    std::fs::create_dir_all(config.parent().unwrap()).expect("create config dir");
    std::fs::write(&config, seed).expect("seed the config");
    let hub = Arc::new(Hub::new(HubPaths {
        state_root: scratch.path().join("state"),
    }));
    let app = build_router_with_token_mode(
        hub.clone(),
        RouterConfig {
            token: TOKEN.to_owned(),
            config_binding: Some(binding),
            config_path: Some(config.clone()),
            grants,
            ..RouterConfig::default()
        },
        true,
    );
    Surface {
        app,
        hub,
        config,
        _scratch: scratch,
    }
}

/// `seed` is the file's bytes before the route touches it; an empty seed leaves
/// no section, which is the default every pane reads.
fn surface(name: &str, seed: &str) -> Surface {
    let scratch = scratch(name);
    let home = scratch.path().join("home");
    std::fs::create_dir_all(&home).expect("create home");
    let binding = binding(&home);
    let config = binding.user_config_load_path();
    std::fs::create_dir_all(config.parent().unwrap()).expect("create config dir");
    std::fs::write(&config, seed).expect("seed the config");
    let hub = Arc::new(Hub::new(HubPaths {
        state_root: scratch.path().join("state"),
    }));
    let app = build_router(
        hub.clone(),
        RouterConfig {
            token: TOKEN.to_owned(),
            config_binding: Some(binding),
            config_path: Some(config.clone()),
            ..RouterConfig::default()
        },
    );
    Surface {
        app,
        hub,
        config,
        _scratch: scratch,
    }
}

fn written(path: &Path) -> String {
    std::fs::read_to_string(path).expect("config reads")
}

async fn call(
    app: &Router,
    method: Method,
    path: &str,
    body: &str,
) -> (StatusCode, serde_json::Value) {
    let request = Request::builder()
        .method(method)
        .uri(path)
        .header(COOKIE, format!("{TOKEN_COOKIE}={TOKEN}"))
        .header(CONTENT_TYPE, "application/json")
        .body(Body::from(body.to_owned()))
        .expect("static request");
    let response = app.clone().oneshot(request).await.expect("router call");
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .expect("body reads");
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null),
    )
}

struct HostRuntime;

impl Controller for HostRuntime {
    fn session_path(&self) -> String {
        String::new()
    }
    fn session_dir(&self) -> String {
        String::new()
    }
    fn workspace_root(&self) -> String {
        String::new()
    }
}

// ---------------------------------------------------------------------------
// /persona (Go persona_settings.go)
// ---------------------------------------------------------------------------

/// Go `personaSettings`/`savePersonaSettings`: the read answers the normalized
/// persona with the runtime-context default resolved, and the write lands in
/// the file the next load reads.
#[tokio::test]
async fn the_persona_pane_round_trips_through_the_user_file() {
    let host = surface("persona-roundtrip", "");
    let (status, json) = call(&host.app, Method::GET, "/persona", "").await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["include_runtime_context"], true);
    assert_eq!(json["path"], host.config.to_string_lossy().as_ref());
    assert_eq!(
        json["presets"].as_array().map(Vec::len),
        Some(4),
        "the page cannot drift from the kernel's list: {json}"
    );
    assert_eq!(json["presets"][0]["id"], "engineer");

    let (status, json) = call(
        &host.app,
        Method::POST,
        "/persona",
        r#"{"prefix":"Be terse.","suffix":"Reply in English.","include_runtime_context":false}"#,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["include_runtime_context"], false);
    assert_eq!(json["prefix"], "Be terse.");
    let file = written(&host.config);
    assert!(
        file.contains("[agent.persona]"),
        "the persona write did not reach the file: {file}"
    );
    let reloaded = Config::load_for_edit(&host.config);
    assert_eq!(reloaded.agent.persona.prefix, "Be terse.");
    assert_eq!(reloaded.agent.persona.suffix, "Reply in English.");
    assert_eq!(reloaded.agent.persona.include_runtime_context, Some(false));

    // An omitted flag keeps the default instead of storing a false the client
    // never showed (the pointer decode at persona_settings.go:25-28).
    let (status, json) = call(
        &host.app,
        Method::POST,
        "/persona",
        r#"{"prefix":"","suffix":""}"#,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["include_runtime_context"], true);
    assert!(
        !written(&host.config).contains("[agent.persona]"),
        "a persona that contributes nothing leaves no table: {}",
        written(&host.config)
    );
}

/// An oversized persona is the user's value (400 `persona.too_large`,
/// persona_settings.go:43), and the file holds what it held before.
#[tokio::test]
async fn an_oversized_persona_refuses_and_writes_nothing() {
    let host = surface("persona-too-large", "");
    let big = "x".repeat(64 * 1024 + 1);
    let body = format!(r#"{{"prefix":"{big}","suffix":""}}"#);
    let (status, json) = call(&host.app, Method::POST, "/persona", &body).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{json}");
    assert_eq!(json["code"], PERSONA_TOO_LARGE, "{json}");
    assert!(
        !written(&host.config).contains("[agent.persona]"),
        "a refused persona must not land: {}",
        written(&host.config)
    );
}

// ---------------------------------------------------------------------------
// /ask-timeout (Go ask_timeout_settings.go)
// ---------------------------------------------------------------------------

/// Go `saveAskTimeoutSettings`: 45 reaches the file, and restoring 0 removes
/// the key rather than storing the default as if it were a choice.
#[tokio::test]
async fn the_ask_timeout_pane_round_trips_and_restores_to_no_key() {
    let host = surface("ask-timeout-roundtrip", "");
    let (status, json) = call(&host.app, Method::POST, "/ask-timeout", r#"{"seconds":45}"#).await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["seconds"], 45);
    assert_eq!(json["defaultSeconds"], 300);
    assert_eq!(json["minSeconds"], 10);
    assert_eq!(json["maxSeconds"], 86400);
    assert!(
        written(&host.config).contains("ask_timeout_seconds = 45"),
        "the write did not reach the file: {}",
        written(&host.config)
    );

    let (status, json) = call(&host.app, Method::POST, "/ask-timeout", r#"{"seconds":0}"#).await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["seconds"], 0);
    assert!(
        !written(&host.config).contains("ask_timeout_seconds"),
        "the default is not a stored choice: {}",
        written(&host.config)
    );
    let (status, json) = call(&host.app, Method::GET, "/ask-timeout", "").await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["seconds"], 0);
    assert!(json.get("invalid").is_none(), "{json}");
}

/// The range arm is the user's value (400 `ask_timeout.out_of_range`), and the
/// file holds what it held before.
#[tokio::test]
async fn an_out_of_range_ask_timeout_refuses_and_leaves_the_file() {
    let host = surface("ask-timeout-range", "");
    let before = written(&host.config);
    let (status, json) = call(&host.app, Method::POST, "/ask-timeout", r#"{"seconds":5}"#).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{json}");
    assert_eq!(json["code"], ASK_TIMEOUT_OUT_OF_RANGE, "{json}");
    assert_eq!(written(&host.config), before, "a refused write is no write");
}

/// A body without the choice is refused, never read as off
/// (`ask_timeout_settings.go:29`: the nil pointer is the shared `badBody`).
#[tokio::test]
async fn an_ask_timeout_body_without_the_choice_is_refused() {
    let host = surface("ask-timeout-empty", "");
    let before = written(&host.config);
    let (status, json) = call(&host.app, Method::POST, "/ask-timeout", "{}").await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{json}");
    assert_eq!(json["code"], BAD_BODY, "{json}");
    assert_eq!(written(&host.config), before);
}

/// Go `AskTimeoutSettings`: a value the file holds that nothing can apply reads
/// as zero with the code, because the model never waits on it.
#[tokio::test]
async fn an_invalid_stored_timeout_reads_as_zero_with_the_code() {
    let host = surface("ask-timeout-invalid", "[agent]\nask_timeout_seconds = 7\n");
    let (status, json) = call(&host.app, Method::GET, "/ask-timeout", "").await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["seconds"], 0);
    assert_eq!(json["invalid"], "ask_timeout.out_of_range");
}

// ---------------------------------------------------------------------------
// /session-ref-settings (Go session_ref_settings.go)
// ---------------------------------------------------------------------------

/// Go `saveSessionRefSettings`: the number reaches the file, 0 resolves to the
/// default on the read, and the range arm is the user's value.
#[tokio::test]
async fn the_session_ref_pane_round_trips_and_resolves_zero() {
    let host = surface("session-ref-roundtrip", "");
    let (status, json) = call(
        &host.app,
        Method::POST,
        "/session-ref-settings",
        r#"{"tokens":12000}"#,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["tokens"], 12000);
    assert_eq!(json["minTokens"], 500);
    assert_eq!(json["maxTokens"], 200000);
    assert!(
        written(&host.config).contains("session_ref_tokens = 12000"),
        "the write did not reach the file: {}",
        written(&host.config)
    );

    let (status, json) = call(
        &host.app,
        Method::POST,
        "/session-ref-settings",
        r#"{"tokens":0}"#,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["tokens"], 8000, "zero reads as the default: {json}");
    assert!(
        !written(&host.config).contains("session_ref_tokens"),
        "the default is not a stored choice: {}",
        written(&host.config)
    );

    let before = written(&host.config);
    let (status, json) = call(
        &host.app,
        Method::POST,
        "/session-ref-settings",
        r#"{"tokens":499}"#,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{json}");
    assert_eq!(json["code"], SESSION_REF_OUT_OF_RANGE, "{json}");
    assert_eq!(written(&host.config), before);
}

// ---------------------------------------------------------------------------
// /progress-watch (Go progress_watch_settings.go)
// ---------------------------------------------------------------------------

/// Go `saveProgressWatchSettings`: the section lands with the camelCase body
/// spelling, the stored retry budget survives a save that does not mention it,
/// and an all-defaults save removes the section again.
#[tokio::test]
async fn the_progress_watch_pane_round_trips_and_carries_the_retry_budget() {
    let host = surface("progress-watch-roundtrip", "");
    let (status, json) = call(
        &host.app,
        Method::POST,
        "/progress-watch",
        r#"{"pause":true,"rounds":30,"tokenMultiple":12}"#,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["pause"], true);
    assert_eq!(json["rounds"], 30);
    assert_eq!(json["tokenMultiple"], 12);
    let file = written(&host.config);
    for line in [
        "[progress_watch]",
        "pause = true",
        "rounds = 30",
        "token_multiple = 12",
    ] {
        assert!(file.contains(line), "missing {line} in\n{file}");
    }

    host.hub
        .adopt(RuntimeId("r1".to_owned()), Arc::new(HostRuntime), None);
    let (status, json) = call(
        &host.app,
        Method::POST,
        "/progress-watch",
        r#"{"pause":false,"rounds":0,"tokenMultiple":0}"#,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert!(
        !written(&host.config).contains("[progress_watch]"),
        "an all-defaults watch leaves no section: {}",
        written(&host.config)
    );
}

/// A stored retry budget the pane does not edit is carried through the save
/// (`progress_watch_settings.go:63-66`: saving the pause never clears it).
#[tokio::test]
async fn saving_the_watch_never_clears_a_stored_retry_budget() {
    let host = surface(
        "progress-watch-retries",
        "[progress_watch]\nperseveration_retries = -1\n",
    );
    let (status, json) = call(
        &host.app,
        Method::POST,
        "/progress-watch",
        r#"{"pause":true,"rounds":0,"tokenMultiple":0}"#,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{json}");
    let file = written(&host.config);
    assert!(
        file.contains("perseveration_retries = -1"),
        "the save cleared a budget the pane does not own: {file}"
    );
    assert!(file.contains("pause = true"), "{file}");
}

/// A negative round is the user's value (400 `progress_watch.out_of_range`).
#[tokio::test]
async fn a_negative_watch_round_refuses() {
    let host = surface("progress-watch-range", "");
    let before = written(&host.config);
    let (status, json) = call(
        &host.app,
        Method::POST,
        "/progress-watch",
        r#"{"pause":true,"rounds":-1,"tokenMultiple":0}"#,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{json}");
    assert_eq!(json["code"], PROGRESS_WATCH_OUT_OF_RANGE, "{json}");
    assert_eq!(written(&host.config), before);
}

// ---------------------------------------------------------------------------
// /feedback-level-notices (Go feedback_level_notice.go)
// ---------------------------------------------------------------------------

/// Go `saveFeedbackLevelNotices`: the flag reaches the file, and a body without
/// it is the shared `badBody` (the nil pointer at feedback_level_notice.go:24).
#[tokio::test]
async fn the_feedback_notices_pane_toggles_and_refuses_an_empty_body() {
    let host = surface("feedback-notices", "");
    let (status, json) = call(
        &host.app,
        Method::POST,
        "/feedback-level-notices",
        r#"{"enabled":true}"#,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["enabled"], true);
    assert!(
        written(&host.config).contains("feedback_level_notices = true"),
        "the write did not reach the file: {}",
        written(&host.config)
    );

    let before = written(&host.config);
    let (status, json) = call(&host.app, Method::POST, "/feedback-level-notices", "{}").await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{json}");
    assert_eq!(json["code"], BAD_BODY, "{json}");
    assert_eq!(written(&host.config), before);
}

// ---------------------------------------------------------------------------
// /settings-changed (Go changed_settings.go)
// ---------------------------------------------------------------------------

/// Go `ChangedSettings`: an untouched install reads an empty list, and the keys
/// a pane wrote are named leaf by leaf.
#[tokio::test]
async fn changed_settings_names_the_keys_a_pane_wrote() {
    let host = surface("settings-changed", "");
    let (status, json) = call(&host.app, Method::GET, "/settings-changed", "").await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(
        json["keys"].as_array().map(Vec::len),
        Some(0),
        "an untouched install has changed nothing: {json}"
    );
    assert_eq!(json["path"], host.config.to_string_lossy().as_ref());

    call(
        &host.app,
        Method::POST,
        "/persona",
        r#"{"prefix":"Be terse.","suffix":"","include_runtime_context":false}"#,
    )
    .await;
    call(&host.app, Method::POST, "/ask-timeout", r#"{"seconds":45}"#).await;
    let (status, json) = call(&host.app, Method::GET, "/settings-changed", "").await;
    assert_eq!(status, StatusCode::OK, "{json}");
    let keys = json["keys"].as_array().expect("keys array");
    for wanted in [
        "agent.persona.prefix",
        "agent.persona.include_runtime_context",
        "agent.ask_timeout_seconds",
    ] {
        assert!(
            keys.iter().any(|key| key == wanted),
            "missing {wanted} in {keys:?}"
        );
    }
}

// ---------------------------------------------------------------------------
// verbs, prefix spellings, and the file the loader refused
// ---------------------------------------------------------------------------

/// Every mounted family answers a wrong method with the typed 405 envelope.
#[tokio::test]
async fn the_panes_reject_wrong_methods_with_the_envelope() {
    let host = surface("settings-verbs", "");
    for (method, path) in [
        (Method::PUT, "/persona"),
        (Method::DELETE, "/ask-timeout"),
        (Method::PUT, "/session-ref-settings"),
        (Method::DELETE, "/progress-watch"),
        (Method::PUT, "/feedback-level-notices"),
        (Method::POST, "/settings-changed"),
        (Method::PUT, "/tools"),
        (Method::DELETE, "/tools/disabled"),
        (Method::DELETE, "/config/repair"),
        (Method::PUT, "/tool-approval-mode"),
        (Method::PUT, "/plan"),
        (Method::PUT, "/preset"),
        (Method::DELETE, "/effort"),
    ] {
        let (status, json) = call(&host.app, method, path, "").await;
        assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED, "{path}: {json}");
        assert_eq!(json["code"], METHOD_NOT_ALLOWED, "{path}: {json}");
    }
}

/// The desktop's settings port drives the same panes through `/host/settings`,
/// whose registration is the second mux the family is merged into. The three
/// grant-gated tool-boundary panes answer here only because the token-mode
/// window holds the provider-edit grant a paired device never carries.
#[tokio::test]
async fn the_panes_answer_under_the_settings_prefix() {
    let host = surface_authed(
        "settings-prefixed",
        "",
        HostGrants::NONE.allow_provider_edit(),
    );
    let (status, json) = call(&host.app, Method::GET, "/host/settings/persona", "").await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["include_runtime_context"], true);

    let (status, json) = call(
        &host.app,
        Method::GET,
        "/host/settings/settings-changed",
        "",
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["keys"].as_array().map(Vec::len), Some(0), "{json}");

    let (status, json) = call(&host.app, Method::GET, "/host/settings/tools", "").await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["tools"].as_array().map(Vec::len), Some(0), "{json}");

    let (status, json) = call(
        &host.app,
        Method::POST,
        "/host/settings/tools/disabled",
        r#"{"name":"read_file","disabled":true}"#,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{json}");

    let (status, json) = call(&host.app, Method::GET, "/host/settings/config/problem", "").await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert!(json.is_null(), "a clean file is no problem: {json}");

    let (status, json) = call(&host.app, Method::POST, "/host/settings/config/repair", "").await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{json}");
    assert_eq!(json["code"], CONFIG_NOT_REPAIRABLE, "{json}");

    let (status, _json) = call(
        &host.app,
        Method::POST,
        "/host/settings/tool-approval-mode",
        r#"{"mode":"auto"}"#,
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{_json}");
}

/// Go registers the panes on the runtime mux too (`routes.go:56-60`), so a
/// window driving `/rt/<id>` reaches them while a session is open.
#[tokio::test]
async fn a_pinned_runtime_reaches_the_panes_under_its_prefix() {
    let host = surface("settings-runtime-prefix", "");
    let (status, json) = call(&host.app, Method::GET, "/rt/r9/persona", "").await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{json}");

    host.hub
        .adopt(RuntimeId("r1".to_owned()), Arc::new(HostRuntime), None);
    let (status, json) = call(&host.app, Method::GET, "/rt/r1/persona", "").await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["include_runtime_context"], true);

    let (status, json) = call(&host.app, Method::GET, "/rt/r1/ask-timeout", "").await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["seconds"], 0);

    let (status, json) = call(&host.app, Method::GET, "/rt/r1/tools", "").await;
    assert_eq!(status, StatusCode::OK, "{json}");
    let (status, _json) = call(
        &host.app,
        Method::POST,
        "/rt/r1/tool-approval-mode",
        r#"{"mode":"ask"}"#,
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{_json}");
    // The gated twins answer the grant code under the runtime prefix too: the
    // stripped path is what the guard judges, never the spelling it rode in on.
    let (status, json) = call(
        &host.app,
        Method::POST,
        "/rt/r1/tools/disabled",
        r#"{"name":"read_file","disabled":true}"#,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{json}");
    assert_eq!(json["code"], TOOLS_EDITING_DISABLED, "{json}");
    let (status, json) = call(&host.app, Method::GET, "/rt/r1/config/problem", "").await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{json}");
    assert_eq!(json["code"], CONFIG_EDITING_DISABLED, "{json}");
}

/// A config the loader could not parse is the shared `config.unparsed` conflict
/// (Go's `saveFailed` → `refuseUnparsedConfig`), never a 400 blaming a caller
/// who sent a well-formed body.
#[tokio::test]
async fn an_unparsable_user_config_refuses_the_write_as_the_file_it_is() {
    // The token-mode window holds the provider-edit grant, so the two gated
    // saves reach the loader instead of the grant guard; the refusal under
    // test is the file's, and the guard's own arm is pinned separately.
    let host = surface_authed(
        "settings-unparsed",
        "[ui\nfold_turn_work = true\n",
        HostGrants::NONE.allow_provider_edit(),
    );
    let before = written(&host.config);
    for (path, body) in [
        ("/persona", r#"{"prefix":"","suffix":""}"#),
        ("/ask-timeout", r#"{"seconds":45}"#),
        ("/session-ref-settings", r#"{"tokens":12000}"#),
        (
            "/progress-watch",
            r#"{"pause":true,"rounds":0,"tokenMultiple":0}"#,
        ),
        ("/feedback-level-notices", r#"{"enabled":true}"#),
        ("/tools/disabled", r#"{"name":"read_file","disabled":true}"#),
        ("/tool-approval-mode", r#"{"mode":"auto"}"#),
    ] {
        let (status, json) = call(&host.app, Method::POST, path, body).await;
        assert_eq!(status, StatusCode::CONFLICT, "{path}: {json}");
        assert_eq!(json["code"], "config.unparsed", "{path}: {json}");
        assert_eq!(
            json["params"]["path"].as_str().unwrap_or_default(),
            host.config.to_string_lossy(),
            "{path} must name the file to fix"
        );
    }
    // The repair is the one write that answers the file itself: no rewrite
    // guesses at this break, so the family's own 422 names it
    // (unparsed.go RepairUnparsedConfig → config_file.go:36).
    let (status, json) = call(&host.app, Method::POST, "/config/repair", "").await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{json}");
    assert_eq!(json["code"], CONFIG_NOT_REPAIRABLE, "{json}");
    assert_eq!(
        written(&host.config),
        before,
        "a refused write leaves the broken file for the user to fix"
    );
}

// ---------------------------------------------------------------------------
// /tools and /tools/disabled (Go tool_settings.go) — the tool-boundary panes
// ---------------------------------------------------------------------------

/// Go `toolSettings`/`saveToolDisabled` (tool_settings.go:12-45): the read
/// answers the user file's removals as Go's JSON spells them, and the save
/// lands in the file the next session's load reads.
#[tokio::test]
async fn the_tools_pane_round_trips_a_removal_through_the_user_file() {
    let host = surface_authed(
        "tools-roundtrip",
        "",
        HostGrants::NONE.allow_provider_edit(),
    );
    let (status, json) = call(&host.app, Method::GET, "/tools", "").await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["tools"].as_array().map(Vec::len), Some(0), "{json}");
    assert_eq!(json["path"], host.config.to_string_lossy().as_ref());

    let (status, json) = call(
        &host.app,
        Method::POST,
        "/tools/disabled",
        r#"{"name":"read_file","disabled":true}"#,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{json}");
    let tools = json["tools"].as_array().expect("tools array");
    assert_eq!(tools.len(), 1, "{json}");
    assert_eq!(tools[0]["name"], "read_file");
    assert_eq!(tools[0]["disabled"], true);
    assert_eq!(tools[0]["description"], "");
    let file = written(&host.config);
    assert!(
        file.contains("[tools]") && file.contains("read_file"),
        "the removal did not reach the file: {file}"
    );
    let reloaded = Config::load_for_edit(&host.config);
    assert_eq!(reloaded.tools.disabled, vec!["read_file".to_owned()]);

    // Restoring is the same save with the flag down: the name leaves the list
    // instead of being pinned as a disabled=false choice (mutator.rs:453-465).
    let (status, json) = call(
        &host.app,
        Method::POST,
        "/tools/disabled",
        r#"{"name":"read_file","disabled":false}"#,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["tools"].as_array().map(Vec::len), Some(0), "{json}");
    let reloaded = Config::load_for_edit(&host.config);
    assert!(
        reloaded.tools.disabled.is_empty(),
        "a restored tool stays in the list: {:?}",
        reloaded.tools.disabled
    );
}

/// The read is the user file alone (Go `ToolSettings` reads
/// `config.LoadForEdit(UserConfigPath())`): removals come back sorted, a
/// removal carries no description, and the project-file leg Go names
/// `byProject` is never claimed by a build that reads one file.
#[tokio::test]
async fn the_tools_pane_answers_from_the_user_file_alone() {
    let host = surface_authed(
        "tools-user-file",
        "[tools]\ndisabled = [\"grep\", \"glob\"]\n",
        HostGrants::NONE.allow_provider_edit(),
    );
    let (status, json) = call(&host.app, Method::GET, "/tools", "").await;
    assert_eq!(status, StatusCode::OK, "{json}");
    let tools = json["tools"].as_array().expect("tools array");
    let names: Vec<&str> = tools
        .iter()
        .map(|entry| entry["name"].as_str().expect("name"))
        .collect();
    assert_eq!(names, vec!["glob", "grep"], "{json}");
    for entry in tools {
        assert_eq!(entry["disabled"], true, "{entry}");
        assert!(entry.get("byProject").is_none(), "{entry}");
        assert!(entry.get("requiredBy").is_none(), "{entry}");
    }
}

/// Go refuses to remove a tool the host needs with 409 `tools.host_required`
/// carrying `{tool, by}` (tool_settings.go:37-40); the `by` is the feature id
/// the tool's own capability names, so the test compares against
/// `reasonix-tools`' constants, not a copied string.
#[tokio::test]
async fn the_tools_pane_refuses_a_host_required_tool_with_its_feature() {
    let host = surface_authed(
        "tools-host-required",
        "",
        HostGrants::NONE.allow_provider_edit(),
    );
    let before = written(&host.config);
    for (name, by) in [
        ("todo_write", FEATURE_PLAN_STEPS),
        ("await_user", FEATURE_TURN_EXIT),
        ("update_goal", FEATURE_GOAL_MODE),
    ] {
        let body = format!(r#"{{"name":"{name}","disabled":true}}"#);
        let (status, json) = call(&host.app, Method::POST, "/tools/disabled", &body).await;
        assert_eq!(status, StatusCode::CONFLICT, "{name}: {json}");
        assert_eq!(json["code"], TOOLS_HOST_REQUIRED, "{name}: {json}");
        assert_eq!(json["params"]["tool"], name, "{json}");
        assert_eq!(json["params"]["by"], by, "{json}");
    }
    assert_eq!(
        written(&host.config),
        before,
        "a refused removal wrote the list it was naming"
    );
}

/// Go answers a body without the choice with 400 `tools.no_choice`
/// (tool_settings.go:31-34), never reading a missing flag as off.
#[tokio::test]
async fn a_tools_body_without_the_choice_refuses() {
    let host = surface_authed(
        "tools-no-choice",
        "",
        HostGrants::NONE.allow_provider_edit(),
    );
    let before = written(&host.config);
    for body in [
        "{}",
        r#"{"name":"read_file"}"#,
        r#"{"name":"  ","disabled":true}"#,
    ] {
        let (status, json) = call(&host.app, Method::POST, "/tools/disabled", body).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}: {json}");
        assert_eq!(json["code"], TOOLS_NO_CHOICE, "{body}: {json}");
    }
    assert_eq!(
        written(&host.config),
        before,
        "a refused body wrote nothing"
    );
}

// ---------------------------------------------------------------------------
// /config/problem and /config/repair (Go config_file.go, config_problem.go)
// ---------------------------------------------------------------------------

/// Go `configProblem` (config_file.go:17-23) over `ConfigProblemOf`
/// (config_problem.go:49-62): the file the loader refused is mirrored field
/// for field, with `detail` the file's own sentence.
#[tokio::test]
async fn the_config_problem_pane_mirrors_the_unparsed_file() {
    let host = surface_authed(
        "config-problem",
        "[ui\nfold_turn_work = true\n",
        HostGrants::NONE.allow_provider_edit(),
    );
    let (status, json) = call(&host.app, Method::GET, "/config/problem", "").await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["path"], host.config.to_string_lossy().as_ref());
    assert_eq!(json["line"], 1, "{json}");
    assert_eq!(json["excerpt"], "[ui", "{json}");
    assert!(
        json["detail"]
            .as_str()
            .unwrap_or_default()
            .contains("does not parse"),
        "{json}"
    );
    assert!(
        !json["recovered"].as_str().unwrap_or_default().is_empty(),
        "the loader says what is on screen instead: {json}"
    );
}

/// A file that reads is no problem (Go answers literal `null`), and repairing
/// it is refused with 422 `config.not_repairable` — no rewrite can guess at a
/// file that already parses (unparsed.rs:389-391).
#[tokio::test]
async fn a_clean_config_answers_a_null_problem_and_refuses_repair() {
    let host = surface_authed("config-clean", "", HostGrants::NONE.allow_provider_edit());
    let before = written(&host.config);
    let (status, json) = call(&host.app, Method::GET, "/config/problem", "").await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert!(json.is_null(), "a clean file is no problem: {json}");
    let (status, json) = call(&host.app, Method::POST, "/config/repair", "").await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{json}");
    assert_eq!(json["code"], CONFIG_NOT_REPAIRABLE, "{json}");
    assert!(
        !json["params"]["detail"]
            .as_str()
            .unwrap_or_default()
            .is_empty(),
        "{json}"
    );
    assert_eq!(
        written(&host.config),
        before,
        "a refused repair wrote nothing"
    );
}

/// Go `repairConfigFile` (config_file.go:29-43): the original is copied
/// beside the file, the repaired body replaces it, and the response names the
/// backup with the problem that is left (none). **The recorded divergence:**
/// Go then runs `s.rebuildInPlace(r.Context())` (config_file.go:39) so the
/// running session stops living on what it booted with; this build has no
/// in-place rebuild machine, and the repaired values take effect at the
/// file's next load — sessions opened after — which this test pins by reading
/// the file fresh.
#[tokio::test]
async fn the_repaired_config_takes_effect_at_its_next_load() {
    let seed = "[desktop]\ndefault_tool_approval_mode = \"ask\\hoisted\"\n";
    let host = surface_authed(
        "config-repair",
        seed,
        HostGrants::NONE.allow_provider_edit(),
    );
    assert!(
        Config::load_for_edit(&host.config).unparsed().is_some(),
        "the seed must be the file the loader refused"
    );
    let (status, json) = call(&host.app, Method::POST, "/config/repair", "").await;
    assert_eq!(status, StatusCode::OK, "{json}");
    let backup = json["backup"].as_str().expect("backup path");
    assert!(
        std::path::Path::new(backup).exists(),
        "the original was kept beside the file: {backup}"
    );
    assert!(
        backup.contains(".broken-"),
        "the backup carries the stamp: {backup}"
    );
    assert!(json["problem"].is_null(), "the file now reads: {json}");
    let after = written(&host.config);
    assert!(
        after.contains("default_tool_approval_mode = \"ask\\\\hoisted\""),
        "the escape was said the other way on disk: {after}"
    );
    // The pin the divergence hangs on: no live rebuild ran, and the repaired
    // file is what a session opened after reads.
    let reloaded = Config::load_for_edit(&host.config);
    assert!(
        reloaded.unparsed().is_none(),
        "the repaired file loads whole again"
    );
    assert_eq!(
        reloaded.desktop.default_tool_approval_mode, "ask\\hoisted",
        "the repaired value is what the next session reads"
    );
}

// ---------------------------------------------------------------------------
// /tool-approval-mode (Go settings.go:121-176)
// ---------------------------------------------------------------------------

/// Go `toolApprovalMode` (settings.go:121-136) canonicalises the posture
/// through `ParseToolApprovalMode` and persists the desktop default
/// (`persistDesktopApprovalMode`, settings.go:161-176) for the three postures
/// the desktop file can hold (contract edit.go:95-107).
#[tokio::test]
async fn the_approval_mode_pane_persists_the_storable_postures() {
    let host = surface_authed(
        "approval-storable",
        "",
        HostGrants::NONE.allow_provider_edit(),
    );
    for (mode, stored) in [
        ("ask", "ask"),
        ("auto", "auto"),
        ("yolo", "yolo"),
        ("full", "yolo"),
    ] {
        let body = format!(r#"{{"mode":"{mode}"}}"#);
        let (status, json) = call(&host.app, Method::POST, "/tool-approval-mode", &body).await;
        assert_eq!(status, StatusCode::NO_CONTENT, "{mode}: {json}");
        let file = written(&host.config);
        assert!(
            file.contains(&format!("default_tool_approval_mode = \"{stored}\"")),
            "{mode} did not reach the file: {file}"
        );
        let reloaded = Config::load_for_edit(&host.config);
        assert_eq!(
            reloaded.desktop.default_tool_approval_mode, stored,
            "{mode} must survive a fresh load"
        );
    }
}

/// The two postures the desktop default cannot hold are refused at the persist
/// arm and logged (settings.go:161-176 over edit.go:103-104): the request still
/// answers 204 and the file holds what it held. The live-posture half Go
/// applies alongside is not ported (see the ledger row).
#[tokio::test]
async fn the_approval_mode_pane_leaves_the_file_for_the_non_storable_postures() {
    let host = surface_authed(
        "approval-non-storable",
        "",
        HostGrants::NONE.allow_provider_edit(),
    );
    let before = written(&host.config);
    for mode in ["readOnly", "dontAsk"] {
        let body = format!(r#"{{"mode":"{mode}"}}"#);
        let (status, json) = call(&host.app, Method::POST, "/tool-approval-mode", &body).await;
        assert_eq!(status, StatusCode::NO_CONTENT, "{mode}: {json}");
    }
    assert_eq!(
        written(&host.config),
        before,
        "a posture the desktop default cannot hold persists nothing"
    );
}

/// An unknown posture is the user's value: 400 naming the legal set
/// (settings.go:130-133 badValue), the five canonical names.
#[tokio::test]
async fn an_unknown_approval_mode_names_the_legal_set() {
    let host = surface_authed(
        "approval-unknown",
        "",
        HostGrants::NONE.allow_provider_edit(),
    );
    let (status, json) = call(
        &host.app,
        Method::POST,
        "/tool-approval-mode",
        r#"{"mode":"surprise"}"#,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{json}");
    assert_eq!(json["code"], "request.bad_value", "{json}");
    assert_eq!(json["params"]["field"], "mode", "{json}");
    let allowed = json["params"]["allowed"].as_array().expect("allowed list");
    let names: Vec<&str> = allowed
        .iter()
        .map(|name| name.as_str().expect("a name"))
        .collect();
    assert_eq!(
        names,
        vec!["readOnly", "ask", "auto", "dontAsk", "yolo"],
        "the legal set is the kernel's five postures: {json}"
    );
}

// ---------------------------------------------------------------------------
// the grant guard over the new families (tool_settings.go:19, config_file.go:19
// and :30 each open with the providerEdit check)
// ---------------------------------------------------------------------------

/// Go gates the two tool/config writes and the config-problem read with
/// `providerEdit`; a host that granted nothing refuses its own window at every
/// prefix the panes answer.
#[tokio::test]
async fn an_ungranted_host_refuses_the_tool_and_config_panes() {
    let host = surface_authed("panes-ungranted", "", HostGrants::default());
    let before = written(&host.config);
    let (status, json) = call(
        &host.app,
        Method::POST,
        "/tools/disabled",
        r#"{"name":"read_file","disabled":true}"#,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{json}");
    assert_eq!(json["code"], TOOLS_EDITING_DISABLED, "{json}");
    let (status, json) = call(&host.app, Method::GET, "/config/problem", "").await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{json}");
    assert_eq!(json["code"], CONFIG_EDITING_DISABLED, "{json}");
    let (status, json) = call(&host.app, Method::POST, "/config/repair", "").await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{json}");
    assert_eq!(json["code"], CONFIG_EDITING_DISABLED, "{json}");
    assert_eq!(
        written(&host.config),
        before,
        "a refused pane wrote nothing"
    );
}

/// The granted window is the caller the routes exist for: the save lands.
#[tokio::test]
async fn the_granted_window_still_disables_a_tool() {
    let host = surface_authed("panes-granted", "", HostGrants::NONE.allow_provider_edit());
    let (status, _json) = call(
        &host.app,
        Method::POST,
        "/tools/disabled",
        r#"{"name":"read_file","disabled":true}"#,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{_json}");
    assert!(
        written(&host.config).contains("read_file"),
        "the granted save wrote nothing"
    );
}
// ---------------------------------------------------------------------------
// /preset and /effort (Go settings.go:20-35, :178-195 + effort_switch.go)
// ---------------------------------------------------------------------------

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

struct SessionKit;

impl RuntimeKitFactory for SessionKit {
    fn kit(&self) -> RuntimeKit {
        RuntimeKit {
            broadcaster: Arc::new(NullBroadcaster),
            sink: Arc::new(NullSink),
            approval: None,
        }
    }
}

struct SessionSurface {
    app: Router,
    hub: Arc<Hub>,
    config: PathBuf,
    _scratch: TempDir,
}

/// A hub whose machine is installed, so `open_runtime` builds a real turn
/// group: the session-state verbs write controller state, and a fixture
/// without the machine could only answer the adopted 500.
fn session_surface(name: &str, seed: &str, spec: RuntimeSpec) -> SessionSurface {
    let scratch = scratch(name);
    let home = scratch.path().join("home");
    std::fs::create_dir_all(&home).expect("create home");
    let binding = binding(&home);
    let config = binding.user_config_load_path();
    std::fs::create_dir_all(config.parent().unwrap()).expect("create config dir");
    std::fs::write(&config, seed).expect("seed the config");
    let workspace = scratch.path().join("proj");
    std::fs::create_dir_all(&workspace).expect("create workspace");
    let root = workspace.to_string_lossy().into_owned();
    let hub = Arc::new(Hub::with_options(
        HubPaths {
            state_root: scratch.path().join("state"),
        },
        HubOptions {
            spec: RuntimeSpec {
                workspace_root: root.clone(),
                provider_posture: ProviderPosture::Unconfigured,
                ..spec
            },
            kit: Arc::new(SessionKit),
            extension_surfaces: None,
            legacy_migration: None,
            legacy_listings: None,
        },
    ));
    hub.open_runtime(OpenRuntimeRequest {
        root,
        ..OpenRuntimeRequest::default()
    })
    .expect("session open");
    let app = build_router_with_token_mode(
        hub.clone(),
        RouterConfig {
            token: TOKEN.to_owned(),
            config_binding: Some(binding),
            config_path: Some(config.clone()),
            grants: HostGrants::NONE,
            ..RouterConfig::default()
        },
        true,
    );
    SessionSurface {
        app,
        hub,
        config,
        _scratch: scratch,
    }
}

/// A provider the `/effort` resolution can run against: the ladder is the
/// entry's own (`supported_efforts`), so every arm below is deterministic.
const EFFORT_SEED: &str = "[[providers]]\nname = \"deepseek\"\nkind = \"openai\"\nbase_url = \"https://api.example.test\"\nmodels = [\"chat\"]\nreasoning_protocol = \"openai\"\nsupported_efforts = [\"low\", \"high\"]\n";

/// The same block with no ladder at all: nothing to normalize against.
const BARE_PROVIDER_SEED: &str = "[[providers]]\nname = \"bare\"\nkind = \"openai\"\nbase_url = \"https://bare.example.test\"\nmodels = [\"chat\"]\n";

/// The session-state verbs have no runtime to read this machine's settings
/// from until one opens: the machine face's own typed refusal, not a save.
#[tokio::test]
async fn the_session_verbs_refuse_while_no_runtime_is_open() {
    let host = surface("session-verbs-cold", "");
    for path in ["/preset", "/effort", "/plan"] {
        let (status, json) = call(&host.app, Method::POST, path, "{}").await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{path}: {json}");
        assert_eq!(json["code"], LOCAL_RUNTIME_REQUIRED, "{path}: {json}");
    }
}

/// The posture write lands on the turn group, never the file, and an unknown
/// name learns the choice it must make (Go `IsValid` over `settings.go:20`).
#[tokio::test]
async fn the_preset_posture_moves_without_a_rebuild() {
    let host = session_surface("preset-posture", "", RuntimeSpec::default());
    let (status, json) = call(
        &host.app,
        Method::POST,
        "/preset",
        r#"{"preset":"delivery"}"#,
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{json}");
    let ctrl = host
        .hub
        .turn_controller(RuntimeId("r1".to_owned()))
        .expect("turn controller");
    assert_eq!(ctrl.agent_preset(), "delivery");
    assert_eq!(written(&host.config), "", "a posture write touched no file");

    for body in [r#"{"preset":"light"}"#, "{}"] {
        let (status, json) = call(&host.app, Method::POST, "/preset", body).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}: {json}");
        assert_eq!(json["code"], SETTINGS_UNKNOWN_PRESET, "{body}: {json}");
        assert_eq!(
            ctrl.agent_preset(),
            "delivery",
            "a refused preset wrote nothing"
        );
    }
    let (status, json) = call(&host.app, Method::POST, "/preset", "not json").await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{json}");
    assert_eq!(json["code"], BAD_BODY, "{json}");
}

/// The same pane answers at the machine prefix (the real machine dispatch)
/// and under a runtime's own prefix, and an adopted runtime — whose write
/// side the host carries — says so instead of faking a save.
#[tokio::test]
async fn the_preset_answers_through_both_prefixes_and_says_who_cannot() {
    let host = session_surface("preset-prefixes", "", RuntimeSpec::default());
    let (status, json) = call(
        &host.app,
        Method::POST,
        "/host/settings/preset",
        r#"{"preset":"delivery"}"#,
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{json}");
    let ctrl = host
        .hub
        .turn_controller(RuntimeId("r1".to_owned()))
        .expect("turn controller");
    assert_eq!(ctrl.agent_preset(), "delivery");

    let (status, json) = call(
        &host.app,
        Method::POST,
        "/rt/r1/preset",
        r#"{"preset":"balanced"}"#,
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{json}");
    assert_eq!(ctrl.agent_preset(), "balanced");

    host.hub
        .adopt(RuntimeId("r2".to_owned()), Arc::new(HostRuntime), None);
    let (status, json) = call(
        &host.app,
        Method::POST,
        "/rt/r2/preset",
        r#"{"preset":"delivery"}"#,
    )
    .await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{json}");
}

/// The effort write persists onto the resolved provider's block, the level
/// the ladder does not carry is refused with the menu it was offered, and
/// the empty and unreadable bodies fold into the missing-field arm.
#[tokio::test]
async fn the_effort_write_lands_in_the_provider_block() {
    let host = session_surface(
        "effort-write",
        EFFORT_SEED,
        RuntimeSpec {
            provider_ref: "deepseek/chat".to_owned(),
            ..RuntimeSpec::default()
        },
    );
    let (status, json) = call(&host.app, Method::POST, "/effort", r#"{"effort":"high"}"#).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{json}");
    let after = written(&host.config);
    assert!(after.contains("effort = \"high\""), "{after}");
    assert!(after.contains("name = \"deepseek\""), "{after}");

    let (status, json) = call(&host.app, Method::POST, "/effort", r#"{"effort":"bogus"}"#).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{json}");
    assert_eq!(json["code"], EFFORT_UNSUPPORTED_LEVEL, "{json}");
    assert_eq!(json["params"]["provider"], "deepseek", "{json}");
    assert_eq!(json["params"]["level"], "bogus", "{json}");
    assert_eq!(json["params"]["levels"], "auto | low | high", "{json}");

    for body in ["", "not json"] {
        let (status, json) = call(&host.app, Method::POST, "/effort", body).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}: {json}");
        assert_eq!(json["code"], MISSING_FIELD, "{body}: {json}");
        assert_eq!(json["params"]["field"], "effort", "{body}: {json}");
    }
}

/// A provider that declares no ladder is the capability arm, never a level
/// the entry could not have meant (`effort_switch.go` not_configurable).
#[tokio::test]
async fn the_effort_refuses_a_provider_with_no_ladder() {
    let host = session_surface(
        "effort-no-ladder",
        BARE_PROVIDER_SEED,
        RuntimeSpec {
            provider_ref: "bare/chat".to_owned(),
            ..RuntimeSpec::default()
        },
    );
    let (status, json) = call(&host.app, Method::POST, "/effort", r#"{"effort":"high"}"#).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{json}");
    assert_eq!(json["code"], EFFORT_NOT_CONFIGURABLE, "{json}");
    assert_eq!(json["params"]["provider"], "bare", "{json}");
    assert!(
        !written(&host.config).contains("effort"),
        "a refused effort wrote nothing"
    );
}

/// The session's model ref names no configured provider: the resolution arm
/// is a 409, never a 400 blaming the body (Go `effort.no_provider`).
#[tokio::test]
async fn the_effort_refuses_when_no_provider_resolves() {
    let host = session_surface(
        "effort-no-provider",
        "",
        RuntimeSpec {
            provider_ref: "ghost/chat".to_owned(),
            ..RuntimeSpec::default()
        },
    );
    let (status, json) = call(&host.app, Method::POST, "/effort", r#"{"effort":"high"}"#).await;
    assert_eq!(status, StatusCode::CONFLICT, "{json}");
    assert_eq!(json["code"], EFFORT_NO_PROVIDER, "{json}");
    assert!(
        json["error"]
            .as_str()
            .unwrap_or_default()
            .contains("ghost/chat"),
        "{json}"
    );
}

/// The plan switch moves the lifecycle on the turn group and nothing else. Go
/// answers 204 with no body (`plan.go:43`) because the shell's port is
/// `Promise<void>` (`port.ts:750`), and `{}` is the zero value that turns the
/// workflow off (`plan.go:35-37`), not a no-op.
#[tokio::test]
async fn the_plan_switch_moves_the_lifecycle_on_the_turn_group() {
    let host = session_surface("plan-switch", "", RuntimeSpec::default());
    let ctrl = host
        .hub
        .turn_controller(RuntimeId("r1".to_owned()))
        .expect("turn controller");
    assert_eq!(ctrl.plan_phase(), Phase::Inactive);

    let (status, json) = call(&host.app, Method::POST, "/plan", r#"{"on":true}"#).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{json}");
    assert_eq!(json, serde_json::Value::Null, "the verb answers no body");
    assert!(ctrl.plan_mode());
    assert_eq!(ctrl.plan_phase(), Phase::Planning);
    assert_eq!(written(&host.config), "", "a plan write touched no file");
    let epoch = ctrl.plan_runtime().state().epoch;

    // Every face the family is merged into moves the same runtime, and repeating
    // the current value is not a transition (`plan_mode.rs:160-165`), so a
    // double click cannot raise the authority that admits a card's work.
    for path in ["/plan", "/host/settings/plan", "/rt/r1/plan"] {
        let (status, json) = call(&host.app, Method::POST, path, r#"{"on":true}"#).await;
        assert_eq!(status, StatusCode::NO_CONTENT, "{path}: {json}");
        assert_eq!(ctrl.plan_runtime().state().epoch, epoch, "{path}: {json}");
    }

    let (status, json) = call(&host.app, Method::POST, "/plan", "{}").await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{json}");
    assert!(!ctrl.plan_mode(), "an absent field reads as off");

    // The typed arms: an undecodable or mistyped body is Go's `badBody`, and the
    // lifecycle keeps the last accepted value; an unknown field is ignored the
    // way Go's plain decoder ignores it, so the write still lands.
    let (status, json) = call(&host.app, Method::POST, "/plan", r#"{"on":true}"#).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{json}");
    for body in ["not json", r#"{"on":"yes"}"#] {
        let (status, json) = call(&host.app, Method::POST, "/plan", body).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}: {json}");
        assert_eq!(json["code"], BAD_BODY, "{body}: {json}");
        assert!(ctrl.plan_mode(), "{body}: a refused body wrote nothing");
    }
    let (status, json) = call(&host.app, Method::POST, "/plan", r#"{"mode":"plan"}"#).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{json}");
    assert!(!ctrl.plan_mode(), "an unknown field is not an absent one");

    // A runtime the host adopted has no plan lifecycle for this kernel to move.
    host.hub
        .adopt(RuntimeId("r2".to_owned()), Arc::new(HostRuntime), None);
    let (status, json) = call(&host.app, Method::POST, "/rt/r2/plan", r#"{"on":true}"#).await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{json}");
}
