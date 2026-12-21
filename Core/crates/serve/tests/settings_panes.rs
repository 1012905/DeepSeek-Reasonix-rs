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
use reasonix_config::Config;
use reasonix_config::RootEnv;
use reasonix_config::paths::DirEnv;
use reasonix_serve::gate::TOKEN_COOKIE;
use reasonix_serve::refuse::{
    ASK_TIMEOUT_OUT_OF_RANGE, BAD_BODY, METHOD_NOT_ALLOWED, PERSONA_TOO_LARGE,
    PROGRESS_WATCH_OUT_OF_RANGE, SESSION_REF_OUT_OF_RANGE,
};
use reasonix_serve::router::{RouterConfig, build_router};
use reasonix_session::controller::Controller;
use reasonix_session::hub::{Hub, HubPaths};
use reasonix_session::model::RuntimeId;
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
    ] {
        let (status, json) = call(&host.app, method, path, "").await;
        assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED, "{path}: {json}");
        assert_eq!(json["code"], METHOD_NOT_ALLOWED, "{path}: {json}");
    }
}

/// The desktop's settings port drives the same panes through `/host/settings`,
/// whose registration is the second mux the family is merged into.
#[tokio::test]
async fn the_panes_answer_under_the_settings_prefix() {
    let host = surface("settings-prefixed", "");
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
}

/// A config the loader could not parse is the shared `config.unparsed` conflict
/// (Go's `saveFailed` → `refuseUnparsedConfig`), never a 400 blaming a caller
/// who sent a well-formed body.
#[tokio::test]
async fn an_unparsable_user_config_refuses_the_write_as_the_file_it_is() {
    let host = surface("settings-unparsed", "[ui\nfold_turn_work = true\n");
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
    assert_eq!(
        written(&host.config),
        before,
        "a refused write leaves the broken file for the user to fix"
    );
}
