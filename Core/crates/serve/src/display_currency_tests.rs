//! The pinned-currency pane's own arms, driven over a real TOML file: the read
//! in the shell's three spellings, the write that lands and announces, and the
//! three refusals Go distinguishes.
//!
//! Asserted throughout: counts, status codes, typed codes, and the field set —
//! never a message string.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::body::Body;
use axum::extract::Request;
use axum::http::{Method, StatusCode};
use reasonix_agent::config::AgentConfig;
use reasonix_agent::sink::Sink;
use reasonix_config::RootEnv;
use reasonix_config::paths::DirEnv;
use reasonix_contract::eventwire::event::Event;
use reasonix_contract::memory_recall::MemoryRecallAudit;
use reasonix_provider::config::{ClientConfig, build_client};
use reasonix_session::turns::{TurnController, TurnControllerParts};
use reasonix_tools::Registry;
use tower::ServiceExt as _;

use super::*;

/// Every event the emitted notice could reach, kept for counting.
#[derive(Default)]
struct Recorder {
    events: Mutex<Vec<Event>>,
}

impl Sink for Recorder {
    fn emit(&self, e: Event) {
        self.events.lock().unwrap().push(e);
    }

    fn record_memory_recall(&self, _audit: MemoryRecallAudit) {}
}

fn controller(sink: Arc<Recorder>) -> Arc<TurnController> {
    TurnController::new(TurnControllerParts {
        config: AgentConfig::default(),
        provider: Arc::new(
            build_client(&ClientConfig::new("t", "http://127.0.0.1:1", "m"))
                .expect("client builds"),
        ),
        registry: Arc::new(Registry::new()),
        sink,
        workspace_root: String::new(),
        session_dir: String::new(),
        label: "m".to_owned(),
        approval: None,
        policy: reasonix_agent::approval::Policy::default(),
        memory: None,
    })
}

/// A binding whose home is the scratch dir, so the pane reads and writes the
/// file this file created rather than the developer's live one.
fn binding(home: &std::path::Path) -> RootEnv {
    let mut vars = std::collections::BTreeMap::new();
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

/// The pane over a config file the caller writes. The scratch home travels with
/// it: dropping it would delete the file mid-test.
struct Surface {
    app: Router,
    path: std::path::PathBuf,
    _home: tempfile::TempDir,
}

fn surface(ctrl: Option<Arc<TurnController>>) -> Surface {
    let home = crate::test_support::tempdir();
    let config_home = home.path().join("home");
    std::fs::create_dir_all(&config_home).expect("home");
    let env = binding(&config_home);
    let path = env.user_config_load_path();
    std::fs::create_dir_all(path.parent().expect("config dir")).expect("config dir");
    Surface {
        app: display_currency_routes(ctrl, env),
        path,
        _home: home,
    }
}

async fn call(
    app: Router,
    method: Method,
    path: &str,
    body: &str,
) -> (StatusCode, serde_json::Value) {
    let request = Request::builder()
        .method(method)
        .uri(path)
        .body(Body::from(body.to_owned()))
        .expect("static request");
    let response = app.oneshot(request).await.expect("router call");
    let status = response.status();
    let raw = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .expect("body reads");
    (
        status,
        serde_json::from_slice(&raw).unwrap_or(serde_json::Value::Null),
    )
}

const PINNED_CNY: &str = r#"
[billing]
display_currency = "CNY"

[[providers]]
name = "deepseek"
base_url = "https://api.deepseek.com"
model = "deepseek-chat"
models = ["deepseek-chat"]

[providers.price]
cache_hit = 0.02
input = 1.0
output = 5.0
currency = "EUR"
source_url = "https://example.test/rates"
"#;

/// The empty answer, in the shape `mock_boundary.ts:386` shows: `auto`, a
/// stated path, and an empty list rather than a missing key.
#[tokio::test]
async fn a_file_that_stated_nothing_reads_as_auto_with_an_empty_list() {
    let surface = surface(None);
    std::fs::write(
        &surface.path,
        "default_model = \"deepseek/deepseek-chat\"\n",
    )
    .expect("write");
    let (status, body) = call(surface.app.clone(), Method::GET, "/display-currency", "").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["mode"], "auto");
    assert_eq!(body["unconverted"], serde_json::json!([]));
    assert_eq!(
        body.get("unconverted")
            .and_then(|v| v.as_array())
            .map(|rows| rows.len()),
        Some(0),
        "the key is present and a list, not absent and not null"
    );
    assert!(!body["path"].as_str().unwrap_or_default().is_empty());
    let keys: Vec<&str> = body
        .as_object()
        .expect("object")
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(keys, vec!["mode", "path", "unconverted"]);
}

/// The CONFIG-038 producer reaches this body: a card the vendor's own table
/// does not hold is named, in camelCase, once.
#[tokio::test]
async fn a_pinned_currency_carries_the_rows_the_producer_found() {
    let surface = surface(None);
    std::fs::write(&surface.path, PINNED_CNY).expect("write");
    let (status, body) = call(surface.app.clone(), Method::GET, "/display-currency", "").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["mode"], "CNY");
    let rows = body["unconverted"].as_array().expect("a list");
    assert_eq!(rows.len(), 1, "{body}");
    assert_eq!(rows[0]["provider"], "deepseek");
    assert_eq!(rows[0]["model"], "deepseek-chat");
    assert_eq!(rows[0]["currency"], "EUR");
    let keys: Vec<&str> = rows[0]
        .as_object()
        .expect("row")
        .keys()
        .map(String::as_str)
        .collect();
    // A JSON object's key order is not the struct's, so the set is the claim.
    assert_eq!(keys, vec!["currency", "model", "provider"]);
}

/// The shell's union is `"auto" | "CNY" | "USD"`, so a lowercase stored code has
/// to be answered uppercased and a blank one as the word `auto`.
#[tokio::test]
async fn the_mode_is_always_one_of_the_three_the_shell_declares() {
    let surface = surface(None);
    std::fs::write(&surface.path, "[billing]\ndisplay_currency = \" usd \"\n").expect("write");
    let (_, body) = call(surface.app.clone(), Method::GET, "/display-currency", "").await;
    assert_eq!(body["mode"], "USD");
    let lower = currency_display("usd");
    assert_eq!(lower, "USD");
    assert_eq!(currency_display(""), "auto");
}

/// Go `ParseDisplayCurrency` folds case and nothing else: `EUR` and `RMB` are
/// both invalid here even though the config setter would fold `RMB` to `CNY`.
#[test]
fn the_parse_accepts_case_but_no_other_currency() {
    assert_eq!(parse_display_currency("").as_deref(), Some(""));
    assert_eq!(parse_display_currency(" Auto ").as_deref(), Some(""));
    assert_eq!(parse_display_currency("cny").as_deref(), Some("CNY"));
    assert_eq!(parse_display_currency("USD").as_deref(), Some("USD"));
    assert_eq!(parse_display_currency("EUR"), None);
    assert_eq!(parse_display_currency("RMB"), None);
}

/// Go's 400 `display_currency.invalid` (display_currency_settings.go:35), typed
/// rather than a sentence, and no write happened.
#[tokio::test]
async fn a_mode_outside_the_three_is_refused_and_writes_nothing() {
    let surface = surface(None);
    std::fs::write(&surface.path, "").expect("write");
    let before = std::fs::read_to_string(&surface.path).expect("read");
    let (status, body) = call(
        surface.app.clone(),
        Method::POST,
        "/display-currency",
        r#"{"mode":"EUR"}"#,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["code"], "display_currency.invalid");
    assert!(
        body["params"]["detail"]
            .as_str()
            .is_some_and(|d| d.contains("EUR")),
        "the cause rides as a param, as Go's saveFailed sends it: {body}"
    );
    assert_eq!(
        std::fs::read_to_string(&surface.path).expect("read after"),
        before,
        "a refused mode never reaches the file"
    );
}

/// Go's 409 `display_currency.runtime_changed`: the pane is pointed at a runtime
/// that no longer owns a controller, so the write has nowhere to announce.
#[tokio::test]
async fn a_write_with_no_live_controller_is_the_runtime_conflict() {
    let surface = surface(None);
    std::fs::write(&surface.path, "").expect("write");
    let (status, body) = call(
        surface.app.clone(),
        Method::POST,
        "/display-currency",
        r#"{"mode":"USD"}"#,
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(body["code"], "display_currency.runtime_changed");
    assert_eq!(std::fs::read_to_string(&surface.path).expect("read"), "");
}

/// Go bounds this body at 4 KiB and answers `badBody` for anything the decoder
/// rejects — which is its own code, never one of the family's three.
#[tokio::test]
async fn an_unparseable_or_oversized_body_is_the_bad_body_refusal() {
    let surface = surface(None);
    std::fs::write(&surface.path, "").expect("write");
    let (status, body) = call(
        surface.app.clone(),
        Method::POST,
        "/display-currency",
        "{not json",
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["code"], "request.bad_body");

    let padded = serde_json::json!({"mode": "USD", "pad": "x".repeat(5000)}).to_string();
    let (status, body) = call(
        surface.app.clone(),
        Method::POST,
        "/display-currency",
        &padded,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["code"], "request.bad_body");
}

/// Go `saveFailed` runs `refuseUnparsedConfig` first (fail.go:139): a source that
/// does not parse is the loader's own conflict, and overwriting it would erase
/// what the user can still fix. The read still answers, because recovery is what
/// `LoadForEdit` does.
#[tokio::test]
async fn a_file_that_will_not_parse_is_the_unparsed_conflict_not_a_save_failure() {
    let recorder = Arc::new(Recorder::default());
    let ctrl = controller(recorder.clone());
    let surface = surface(Some(ctrl));
    std::fs::write(&surface.path, "[billing]\ndisplay_currency = \n").expect("write");
    let before = std::fs::read_to_string(&surface.path).expect("read");

    let (status, body) = call(
        surface.app.clone(),
        Method::POST,
        "/display-currency",
        r#"{"mode":"USD"}"#,
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["code"], "config.unparsed");
    assert_eq!(
        body["params"]["path"].as_str().expect("a named file"),
        surface.path.to_string_lossy(),
        "the refusal names the file to fix"
    );
    assert_eq!(
        std::fs::read_to_string(&surface.path).expect("read after"),
        before,
        "the refused save left the damaged file alone"
    );
    assert_eq!(
        recorder
            .events
            .lock()
            .unwrap()
            .iter()
            .filter(|e| e.kind == "notice" && e.code == "display_currency")
            .count(),
        0,
        "a refused save announces nothing"
    );

    let (status, body) = call(surface.app.clone(), Method::GET, "/display-currency", "").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["mode"], "auto", "a recovered read answers auto");
}

/// Only the two verbs Go registers.
#[tokio::test]
async fn the_route_refuses_a_method_the_shell_never_drives() {
    let surface = surface(None);
    let (status, body) = call(surface.app.clone(), Method::DELETE, "/display-currency", "").await;
    assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED);
    assert_eq!(body["code"], "request.method_not_allowed");
    let (status, _) = call(
        surface.app.clone(),
        Method::PUT,
        "/display-currency",
        r#"{"mode":"USD"}"#,
    )
    .await;
    assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED);
}

/// The whole success arm: the file holds what Go would hold, exactly one notice
/// with the family's code reaches the sink carrying the stored value, and the
/// body is the fresh read rather than an echo of the request.
#[tokio::test]
async fn a_saved_currency_lands_in_the_file_and_emits_one_notice() {
    let recorder = Arc::new(Recorder::default());
    let ctrl = controller(recorder.clone());
    let surface = surface(Some(ctrl));
    std::fs::write(&surface.path, PINNED_CNY).expect("write");

    let (status, body) = call(
        surface.app.clone(),
        Method::POST,
        "/display-currency",
        r#"{"mode":"auto"}"#,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["mode"], "auto");
    assert_eq!(
        body["unconverted"].as_array().expect("a list").len(),
        0,
        "auto prices every card in the currency it was billed in"
    );

    let notices: Vec<Event> = recorder
        .events
        .lock()
        .unwrap()
        .iter()
        .filter(|e| e.kind == "notice" && e.code == "display_currency")
        .cloned()
        .collect();
    assert_eq!(notices.len(), 1, "one notice, not a re-echo per frame");
    assert_eq!(notices[0].level, "info");
    assert_eq!(notices[0].detail, "", "auto is the empty stored value");

    let reloaded = reasonix_config::Config::load_for_edit(&surface.path);
    assert_eq!(reloaded.display_currency_pref(), "");

    let (status, body) = call(
        surface.app.clone(),
        Method::POST,
        "/display-currency",
        r#"{"mode":"usd"}"#,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["mode"], "USD");
    assert_eq!(
        reasonix_config::Config::load_for_edit(&surface.path).display_currency_pref(),
        "USD"
    );
    assert_eq!(
        recorder
            .events
            .lock()
            .unwrap()
            .iter()
            .filter(|e| e.kind == "notice" && e.code == "display_currency")
            .count(),
        2
    );
}

/// The pane's list tracks the file: pinning a currency and holding a card that
/// needs an FX answer the rate book does not ship is one row, not none.
#[tokio::test]
async fn pinning_a_currency_moves_the_list_with_the_file() {
    let recorder = Arc::new(Recorder::default());
    let ctrl = controller(recorder.clone());
    let surface = surface(Some(ctrl));
    std::fs::write(&surface.path, "").expect("write");
    let (_, body) = call(surface.app.clone(), Method::GET, "/display-currency", "").await;
    assert_eq!(body["unconverted"].as_array().expect("list").len(), 0);

    let (status, _) = call(
        surface.app.clone(),
        Method::POST,
        "/display-currency",
        r#"{"mode":"CNY"}"#,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    std::fs::write(&surface.path, PINNED_CNY).expect("rewrite the file");
    let (_, body) = call(surface.app.clone(), Method::GET, "/display-currency", "").await;
    assert_eq!(body["mode"], "CNY");
    assert_eq!(body["unconverted"].as_array().expect("list").len(), 1);
    assert!(
        recorder
            .events
            .lock()
            .unwrap()
            .iter()
            .any(|e| e.kind == "notice" && e.code == "display_currency" && e.detail == "CNY"),
        "the notice carries the stored code, not the word the pane sent"
    );
}
