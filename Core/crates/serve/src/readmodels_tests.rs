use super::*;
use axum::body::Body;
use axum::http::header::{CACHE_CONTROL, CONTENT_TYPE, ETAG};
use axum::http::{Method, StatusCode};
use reasonix_agent::config::AgentConfig;
use reasonix_agent::sink::Sink;
use reasonix_agent::window::{Window, WindowConfig};
use reasonix_contract::eventwire::ask::AskQuestion;
use reasonix_contract::eventwire::event::Event;
use reasonix_contract::eventwire::tool::Tool;
use reasonix_contract::memory_recall::MemoryRecallAudit;
use reasonix_provider::config::{ClientConfig, build_client};
use reasonix_session::turns::{TurnController, TurnControllerParts};
use reasonix_state::sessionstore::eventlog::record::CreatedAt;
use tower::ServiceExt as _;

struct BlackHole;

impl Sink for BlackHole {
    fn emit(&self, _e: Event) {}

    fn record_memory_recall(&self, _a: MemoryRecallAudit) {}
}

fn controller(root: &str, model_ref: &str) -> Arc<TurnController> {
    controller_from(root, model_ref, AgentConfig::default())
}

/// The controller one launch opens with: the hub copies the runtime spec's
/// window fields onto the agent config (Go `build.go:530-531`) and the
/// controller installs the window machine itself.
fn controller_from(root: &str, model_ref: &str, config: AgentConfig) -> Arc<TurnController> {
    let ctrl = TurnController::new(TurnControllerParts {
        config,
        provider: std::sync::Arc::new(
            build_client(&ClientConfig::new("t", "http://127.0.0.1:1", "m"))
                .expect("client builds"),
        ),
        registry: std::sync::Arc::new(reasonix_tools::Registry::new()),
        sink: std::sync::Arc::new(BlackHole),
        workspace_root: root.to_owned(),
        session_dir: String::new(),
        label: "m".to_owned(),
        approval: None,
        policy: reasonix_agent::approval::Policy::default(),
        memory: None,
    });
    if !model_ref.is_empty() {
        ctrl.set_provider_ref(model_ref);
    }
    ctrl
}

fn tool_result(name: &str, args: serde_json::Value, failed: bool) -> Event {
    Event {
        kind: "tool_result".to_owned(),
        tool: Some(Tool {
            name: name.to_owned(),
            args: args.to_string(),
            err: if failed {
                "refused".to_owned()
            } else {
                String::new()
            },
            ..Tool::default()
        }),
        ..Event::default()
    }
}

async fn send(
    app: Router,
    method: Method,
    path: &str,
    headers: &[(&str, &str)],
    body: &str,
) -> Response {
    let mut request = axum::extract::Request::builder().method(method).uri(path);
    for (name, value) in headers {
        request = request.header(*name, *value);
    }
    app.oneshot(request.body(Body::from(body.to_owned())).unwrap())
        .await
        .expect("router call")
}

async fn json_body(response: Response) -> (StatusCode, serde_json::Value, String) {
    let status = response.status();
    let raw = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .expect("body");
    let text = String::from_utf8_lossy(&raw).into_owned();
    let json = serde_json::from_str(&text).unwrap_or(serde_json::Value::Null);
    (status, json, text)
}

/// `GET /todos` reads the controller's canonical list, not the transcript: a
/// successful `todo_write` replaces it and a successful `complete_step`
/// advances the serial row. The desktop shape keeps `level` only where the
/// declaration set one and `activeForm` only where it is non-empty.
#[tokio::test]
async fn todos_serves_the_canonical_list_in_the_desktop_shape() {
    let tmp = crate::test_support::tempdir();
    let ctrl = controller(&tmp.path().to_string_lossy(), "vendor/m");

    let router = readmodel_routes(
        Some(ctrl.clone()),
        None,
        tmp.path().join("config.toml"),
        binding(tmp.path()),
    );
    let (status, json, _) =
        json_body(send(router.clone(), Method::GET, "/todos", &[], "").await).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(json, serde_json::json!([]));

    ctrl.emit_sink().emit(tool_result(
        "todo_write",
        serde_json::json!({"todos": [
            {"content": "first", "status": "in_progress", "activeForm": "First", "level": 2},
            {"content": "second", "status": "pending"}
        ]}),
        false,
    ));
    ctrl.emit_sink().emit(tool_result(
        "complete_step",
        serde_json::json!({"step_index": 1, "step": "first"}),
        false,
    ));

    let (status, json, raw) = json_body(send(router, Method::GET, "/todos", &[], "").await).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(json.as_array().map(Vec::len), Some(2));
    assert_eq!(json[0]["content"], "first");
    assert_eq!(json[0]["status"], "completed");
    assert_eq!(json[0]["activeForm"], "First");
    assert_eq!(json[0]["level"], 2);
    assert_eq!(json[1]["status"], "in_progress");
    assert!(
        json[1].get("activeForm").is_none() && json[1].get("level").is_none(),
        "an empty activeForm and a zero level are omitted: {raw}"
    );
}

/// A refused `todo_write` never becomes the displayed plan (Go keeps the
/// canonical state beside the transcript, and a refusal never wrote there).
#[tokio::test]
async fn a_refused_todo_write_leaves_the_list_alone() {
    let tmp = crate::test_support::tempdir();
    let ctrl = controller(&tmp.path().to_string_lossy(), "vendor/m");
    ctrl.emit_sink().emit(tool_result(
        "todo_write",
        serde_json::json!({"todos": [{"content": "kept", "status": "pending"}]}),
        false,
    ));
    ctrl.emit_sink().emit(tool_result(
        "todo_write",
        serde_json::json!({"todos": [{"content": "refused", "status": "pending"}]}),
        true,
    ));
    let (status, json, _) = json_body(
        send(
            readmodel_routes(
                Some(ctrl),
                None,
                tmp.path().join("config.toml"),
                binding(tmp.path()),
            ),
            Method::GET,
            "/todos",
            &[],
            "",
        )
        .await,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(json[0]["content"], "kept");
}

/// A host with no runtime controller answers the unsupported-build refusal on
/// every read model, not an empty list that would read as "no work".
#[tokio::test]
async fn readmodels_require_a_runtime_controller() {
    let tmp = crate::test_support::tempdir();
    let router = readmodel_routes(
        None,
        None,
        tmp.path().join("config.toml"),
        binding(tmp.path()),
    );

    for (method, path) in [
        (Method::GET, "/todos"),
        (Method::GET, "/context"),
        (Method::GET, "/compaction"),
        (Method::GET, "/execution-graph"),
        (Method::GET, "/adjudications"),
        (Method::POST, "/context/window"),
    ] {
        let response = send(router.clone(), method, path, &[], r#"{"window":4096}"#).await;
        assert_eq!(
            response.status(),
            StatusCode::INTERNAL_SERVER_ERROR,
            "{path}"
        );
        assert_eq!(
            response.headers().get(CONTENT_TYPE),
            Some(&axum::http::HeaderValue::from_static(
                "text/plain; charset=utf-8"
            )),
            "{path}"
        );
        let raw = axum::body::to_bytes(response.into_body(), 1 << 20)
            .await
            .expect("body");
        assert_eq!(
            String::from_utf8_lossy(&raw),
            "runtime state is not part of this build\n",
            "{path}"
        );
    }
}

/// `GET /context` is the Go `contextView` shape: the fixed gauge keys, no
/// `largest` when no message is large enough to name, and a body ETag that
/// answers the reconnecting client with 304.
#[tokio::test]
async fn context_serves_the_gauge_shape_and_honours_its_body_etag() {
    let tmp = crate::test_support::tempdir();
    let ctrl = controller(&tmp.path().to_string_lossy(), "vendor/m");
    let router = readmodel_routes(
        Some(ctrl),
        None,
        tmp.path().join("config.toml"),
        binding(tmp.path()),
    );

    let (status, json, _) =
        json_body(send(router.clone(), Method::GET, "/context", &[], "").await).await;
    assert_eq!(status, StatusCode::OK);
    for key in [
        "used",
        "window",
        "system",
        "tools",
        "user",
        "reply",
        "output",
        "compact_at",
        "boundary",
        "capacity_at",
    ] {
        assert!(json.get(key).is_some(), "/context must carry {key}: {json}");
    }
    assert!(
        json.get("largest").is_none(),
        "an empty breakdown names no holder"
    );
    let response = send(router.clone(), Method::GET, "/context", &[], "").await;
    let etag = response
        .headers()
        .get(ETAG)
        .and_then(|v| v.to_str().ok())
        .expect("strong ETag")
        .to_owned();
    assert!(etag.starts_with('"') && etag.ends_with('"') && etag.len() == 66);
    assert_eq!(
        response
            .headers()
            .get(CACHE_CONTROL)
            .and_then(|v| v.to_str().ok()),
        Some("private, max-age=0, must-revalidate")
    );

    let cached = send(
        router,
        Method::GET,
        "/context",
        &[("If-None-Match", etag.as_str())],
        "",
    )
    .await;
    assert_eq!(cached.status(), StatusCode::NOT_MODIFIED);
    assert!(
        cached.headers().get(ETAG).is_none(),
        "Go's 304 carries no validator"
    );
}

/// `POST /context/window` refuses a negative declaration, then writes the
/// positive one against the model override the reader resolves. The save keeps
/// the reader's existing key spelling, preserves the entry's other fields, and
/// the reloaded config carries the declared window.
#[tokio::test]
async fn context_window_saves_the_model_override_and_reports_the_deferred_apply() {
    let tmp = crate::test_support::tempdir();
    let config = tmp.path().join("config.toml");
    std::fs::write(&config, PROVIDER_CONFIG).expect("config");

    let ctrl = controller(&tmp.path().to_string_lossy(), "vendor/M");
    let router = readmodel_routes(Some(ctrl), None, config.clone(), binding(tmp.path()));
    let (status, json, _) = json_body(
        send(
            router.clone(),
            Method::POST,
            "/context/window",
            &[],
            r#"{"window":-1}"#,
        )
        .await,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(json["code"], "provider.bad_context_window");

    let (status, json, _) = json_body(
        send(
            router,
            Method::POST,
            "/context/window",
            &[],
            r#"{"window":4096}"#,
        )
        .await,
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(json["code"], "context.window_after_this_turn");
    assert_eq!(json["params"]["provider"], "vendor");
    assert_eq!(json["params"]["model"], "M");
    assert_eq!(json["params"]["window"], 4096);

    let saved = Config::load_for_edit(&config);
    let entry = &saved.providers[0];
    assert_eq!(
        entry.model_overrides.keys().cloned().collect::<Vec<_>>(),
        vec!["M".to_owned()],
        "the reader's existing key keeps its spelling; no second entry is made"
    );
    assert_eq!(entry.model_overrides["M"].context_window, 4096);
    assert_eq!(
        entry.base_url, "http://127.0.0.1:1/v1",
        "the save keeps the fields the route did not touch"
    );
    let raw = std::fs::read_to_string(&config).expect("saved config");
    assert!(raw.contains("context_window = 4096"), "{raw}");
}

/// Without a resolved model reference there is nothing to declare a window
/// for (Go `provider.no_current_model`).
#[tokio::test]
async fn context_window_refuses_without_a_current_model() {
    let tmp = crate::test_support::tempdir();
    let ctrl = controller(&tmp.path().to_string_lossy(), "");
    let (status, json, _) = json_body(
        send(
            readmodel_routes(
                Some(ctrl),
                None,
                tmp.path().join("config.toml"),
                binding(tmp.path()),
            ),
            Method::POST,
            "/context/window",
            &[],
            r#"{"window":4096}"#,
        )
        .await,
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(json["code"], "provider.no_current_model");
}

/// The route's file, and the same file with a line no parser accepts.
const PROVIDER_CONFIG: &str = "[[providers]]\nname = \"vendor\"\nkind = \"openai\"\nbase_url = \"http://127.0.0.1:1/v1\"\nmodel = \"m\"\n\n[providers.model_overrides.M]\ncontext_window = 1024\n";
const DAMAGED_CONFIG: &str = "[[providers]]\nname = \"vendor\"\nkind = \"openai\"\nmodels = [\n";

/// A source that does not parse reads back as the loader's recovery, which names
/// no provider, so this route never reaches its write and the damaged text
/// stands. Go answers 409 here only when its last-known-good snapshot restores
/// the provider; this build's edit loader has no snapshot recovery yet.
#[tokio::test]
async fn a_damaged_source_is_never_rewritten_by_the_window_route() {
    let tmp = crate::test_support::tempdir();
    let config = tmp.path().join("config.toml");
    std::fs::write(&config, DAMAGED_CONFIG).expect("config");
    let before = std::fs::read(&config).expect("bytes");

    let ctrl = controller(&tmp.path().to_string_lossy(), "vendor/M");
    let (status, json, _) = json_body(
        send(
            readmodel_routes(Some(ctrl), None, config.clone(), binding(tmp.path())),
            Method::POST,
            "/context/window",
            &[],
            r#"{"window":4096}"#,
        )
        .await,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{json}");
    assert_eq!(std::fs::read(&config).expect("bytes after"), before);
    assert_eq!(stray_temps(tmp.path()), Vec::<String>::new());
}

/// The write on a source that does not parse is the `config.unparsed` conflict
/// naming that file — not a save that quietly replaces the user's own text with
/// the recovery. This is what the raw write pair did: no guard, and a success it
/// never earned.
#[test]
fn the_window_write_refuses_an_unparsable_source_and_keeps_its_bytes() {
    let tmp = crate::test_support::tempdir();
    let config = tmp.path().join("config.toml");
    std::fs::write(&config, DAMAGED_CONFIG).expect("config");
    let before = std::fs::read(&config).expect("bytes");
    let edit = Config::load_for_edit(&config);
    let outcome = save_window(&edit, &binding(tmp.path()), &config);
    assert_eq!(
        std::fs::read(&config).expect("bytes after"),
        before,
        "the damaged file was rewritten from the recovery"
    );
    assert_eq!(stray_temps(tmp.path()), Vec::<String>::new());
    assert_eq!(outcome.expect("a refusal").status(), StatusCode::CONFLICT);
}

/// The same refusal read as an envelope: the shell's `config.unparsed` sentence
/// interpolates `params.path`, and the position the save error never carried
/// stays unwritten rather than invented.
#[tokio::test]
async fn the_unparsable_source_refusal_names_the_file_it_refused() {
    let tmp = crate::test_support::tempdir();
    let config = tmp.path().join("config.toml");
    std::fs::write(&config, DAMAGED_CONFIG).expect("config");
    let edit = Config::load_for_edit(&config);

    let (status, json, _) =
        json_body(save_window(&edit, &binding(tmp.path()), &config).expect("a refusal")).await;
    assert_eq!(status, StatusCode::CONFLICT, "{json}");
    assert_eq!(json["code"], "config.unparsed");
    assert_eq!(
        json["params"]["path"].as_str().expect("a named file"),
        config.to_string_lossy(),
        "the refusal names the file to fix"
    );
    assert!(json["params"].get("line").is_none(), "{json}");
}

/// Nothing was written because nowhere resolved is not the disk refusing: the
/// shared projection gives it the profile-availability code across every family.
#[tokio::test]
async fn an_unresolvable_config_path_keeps_the_availability_code() {
    let tmp = crate::test_support::tempdir();
    let config = tmp.path().join("config.toml");
    std::fs::write(&config, PROVIDER_CONFIG).expect("config");
    let edit = Config::load_for_edit(&config);

    let (status, json, _) =
        json_body(save_window(&edit, &binding(tmp.path()), Path::new("   ")).expect("a refusal"))
            .await;
    assert_eq!(status, StatusCode::NOT_IMPLEMENTED, "{json}");
    assert_eq!(json["code"], refuse::CONFIG_UNAVAILABLE);
}

/// A write the disk refused carries the family's own identity and the cause as
/// `params.detail`; the raw pair answered the same failure as bare text, which a
/// frontend cannot tell apart from any other 500.
#[tokio::test]
async fn a_refused_window_write_names_the_family_that_failed() {
    let tmp = crate::test_support::tempdir();
    let config = tmp.path().join("config.toml");
    std::fs::write(tmp.path().join("seed.toml"), PROVIDER_CONFIG).expect("seed");
    std::fs::create_dir(&config).expect("a directory where the user config belongs");
    let edit = Config::load_for_edit(tmp.path().join("seed.toml"));

    let (status, json, _) =
        json_body(save_window(&edit, &binding(tmp.path()), &config).expect("a refusal")).await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{json}");
    assert_eq!(json["code"], refuse::SETTINGS_SAVE_FAILED);
    assert!(
        !json["params"]["detail"].as_str().unwrap_or("").is_empty(),
        "the cause rides along: {json}"
    );
}

/// Temp files the save prepared but never published, by name.
fn stray_temps(dir: &Path) -> Vec<String> {
    std::fs::read_dir(dir)
        .expect("read dir")
        .filter_map(|entry| {
            let name = entry.ok()?.file_name().to_string_lossy().into_owned();
            name.ends_with(".tmp").then_some(name)
        })
        .collect()
}

/// Go `executionGraphView` embeds the snapshot, so the wire object is flat:
/// a nested `"snapshot"` key would reach the shell as an empty graph. The
/// envelope names the conversation and the frame the snapshot is at least as
/// new as, and the body ETag answers a reconnecting client with 304.
#[tokio::test]
async fn execution_graph_answers_the_flat_read_the_shell_bootstraps_from() {
    let tmp = crate::test_support::tempdir();
    let ctrl = controller(&tmp.path().to_string_lossy(), "vendor/m");
    ctrl.set_session_dir(&tmp.path().to_string_lossy());
    ctrl.set_session_path(&tmp.path().join("alpha.jsonl").to_string_lossy());
    let bc = Arc::new(crate::broadcaster::Broadcaster::new());
    bc.emit(Event {
        kind: "turn_done".to_owned(),
        ..Event::default()
    });
    let router = readmodel_routes(
        Some(ctrl),
        Some(bc.clone()),
        tmp.path().join("config.toml"),
        binding(tmp.path()),
    );

    let response = send(router.clone(), Method::GET, "/execution-graph", &[], "").await;
    let etag = response
        .headers()
        .get(ETAG)
        .and_then(|v| v.to_str().ok())
        .expect("strong ETag")
        .to_owned();
    assert_eq!(
        response
            .headers()
            .get(CACHE_CONTROL)
            .and_then(|v| v.to_str().ok()),
        Some("private, max-age=0, must-revalidate")
    );
    let (status, json, raw) = json_body(response).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(json["schemaVersion"], 1, "flat envelope: {raw}");
    assert_eq!(json["sessionId"], "alpha", "the transcript stem: {raw}");
    assert_eq!(json["watermark"], 1);
    assert!(json["graph"].is_object(), "the graph rides flat: {raw}");
    assert!(
        json.get("snapshot").is_none(),
        "the snapshot is never nested: {raw}"
    );
    assert!(
        json.get("interruptions").is_none() && json.get("identityUnknown").is_none(),
        "an empty list stays off the wire: {raw}"
    );

    let matched = send(
        router.clone(),
        Method::GET,
        "/execution-graph",
        &[("If-None-Match", etag.as_str())],
        "",
    )
    .await;
    assert_eq!(matched.status(), StatusCode::NOT_MODIFIED);
    assert!(
        matched.headers().get(ETAG).is_none(),
        "Go's 304 carries no validator"
    );
    assert_eq!(
        axum::body::to_bytes(matched.into_body(), 1 << 20)
            .await
            .expect("body")
            .len(),
        0,
        "a 304 has no body"
    );
    let stale = send(
        router,
        Method::GET,
        "/execution-graph",
        &[("If-None-Match", "\"deadbeef\"")],
        "",
    )
    .await;
    assert_eq!(stale.status(), StatusCode::OK);
    assert_eq!(
        stale.headers().get(ETAG).and_then(|v| v.to_str().ok()),
        Some(etag.as_str())
    );
}

/// The route states one number, taken before the rebuild (Go
/// `executiongraph.go:31-33`), and the frame that lands at that instant stays
/// covered: resuming after the stated watermark still delivers it, so the
/// client sees a duplicate rather than a gap. A second read after the rebuild
/// would report the advanced log instead.
#[tokio::test]
async fn execution_graph_numbers_the_frame_read_before_the_snapshot_was_built() {
    struct FrameAfterTheRead {
        bc: Arc<crate::broadcaster::Broadcaster>,
        reads: std::sync::atomic::AtomicUsize,
    }
    impl reasonix_session::controller::BroadcasterHandle for FrameAfterTheRead {
        fn subscribe(
            &self,
            mode: reasonix_session::fanout::SubscriptionMode,
        ) -> reasonix_session::fanout::Subscription {
            self.bc.subscribe(mode)
        }
        /// The number the log holds at the instant of the read; the frame then
        /// lands, so any later read reports the advanced log.
        fn watermark(&self) -> i64 {
            self.reads
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let seen = self.bc.watermark();
            self.bc.emit(Event {
                kind: "turn_done".to_owned(),
                ..Event::default()
            });
            seen
        }
        fn replay(&self, after: i64) -> (Vec<axum::body::Bytes>, bool) {
            self.bc.replay(after)
        }
    }

    let tmp = crate::test_support::tempdir();
    let ctrl = controller(&tmp.path().to_string_lossy(), "vendor/m");
    ctrl.set_session_dir(&tmp.path().to_string_lossy());
    let bc = Arc::new(crate::broadcaster::Broadcaster::new());
    let racy = Arc::new(FrameAfterTheRead {
        bc: bc.clone(),
        reads: std::sync::atomic::AtomicUsize::new(0),
    });
    let (status, json, _) = json_body(
        send(
            readmodel_routes(
                Some(ctrl),
                Some(racy.clone()),
                tmp.path().join("config.toml"),
                binding(tmp.path()),
            ),
            Method::GET,
            "/execution-graph",
            &[],
            "",
        )
        .await,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(json["watermark"], 0, "the number read before the frame");
    assert_eq!(
        racy.reads.load(std::sync::atomic::Ordering::Relaxed),
        1,
        "one read answers the frame"
    );
    assert_eq!(bc.watermark(), 1, "the frame landed after that read");
    assert_eq!(
        bc.replay(0).0.len(),
        1,
        "resuming after the stated watermark still carries it"
    );
}

/// Go `executionGraphSessionID` is a string rule over the stored path, not
/// `Path::file_stem`: a Windows separator and the transcript's own extension
/// both have to come off, and an unbound session says nothing.
#[test]
fn execution_graph_session_id_cuts_both_separators_and_the_extension() {
    assert_eq!(
        execution_graph_session_id(r"C:\sessions\alpha.jsonl"),
        "alpha"
    );
    assert_eq!(execution_graph_session_id("/sessions/alpha.jsonl"), "alpha");
    assert_eq!(execution_graph_session_id("  /sessions/beta  "), "beta");
    assert_eq!(execution_graph_session_id("gamma"), "gamma");
    assert_eq!(execution_graph_session_id(""), "");
    assert_eq!(execution_graph_session_id(r"a/b\c.jsonl"), "c");
    assert_eq!(
        execution_graph_session_id("not_a_jsonl.json"),
        "not_a_jsonl.json",
        "only the transcript's own suffix comes off"
    );
}

/// The route answers a method the shell never drives with the typed 405, the
/// same envelope every other mounted family gives.
#[tokio::test]
async fn execution_graph_refuses_a_method_the_shell_never_drives() {
    let tmp = crate::test_support::tempdir();
    let ctrl = controller(&tmp.path().to_string_lossy(), "vendor/m");
    let (status, json, _) = json_body(
        send(
            readmodel_routes(
                Some(ctrl),
                None,
                tmp.path().join("config.toml"),
                binding(tmp.path()),
            ),
            Method::POST,
            "/execution-graph",
            &[],
            "{}",
        )
        .await,
    )
    .await;
    assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED);
    assert_eq!(json["code"], crate::refuse::METHOD_NOT_ALLOWED);
}

/// A controller holding an approval broker, so a prompt can be live: the
/// journal alone cannot tell an interruption from a question being asked.
fn approving_controller(root: &str) -> Arc<TurnController> {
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
        label: "m".to_owned(),
        approval: Some(reasonix_agent::approval::ApprovalConfig {
            mode: reasonix_agent::approval::mode::ASK,
            timeout: std::time::Duration::from_secs(30),
        }),
        policy: reasonix_agent::approval::Policy::default(),
        memory: None,
    })
}

fn adjudication_router(ctrl: Arc<TurnController>, tmp: &Path) -> Router {
    readmodel_routes(Some(ctrl), None, tmp.join("config.toml"), binding(tmp))
}

/// A profile whose user config is `<home>/config.toml`, so a scratch file is
/// saved in the user scope the route writes instead of as a project config.
fn binding(home: &Path) -> RootEnv {
    RootEnv::for_home(&home.to_string_lossy())
}

/// The route's own stamp rule: a moment rather than a day, and the zero time
/// says nothing instead of naming year 1.
#[test]
fn rfc3339_names_a_moment_and_leaves_the_zero_time_silent() {
    assert_eq!(rfc3339(&CreatedAt::zero()), "");
    let stamp = rfc3339(&CreatedAt::now());
    assert!(stamp.contains('T') && stamp.ends_with('Z'), "{stamp}");
    chrono::DateTime::parse_from_rfc3339(&stamp).expect("parses back");
}

/// `GET /adjudications` folds a real journal on disk into the shell's view: an
/// open barrier with no live owner reads `interrupted`, a closed one reads its
/// disposition, and every key is the snake_case the port declares.
#[tokio::test]
async fn adjudications_serves_the_journal_split_in_snake_case() {
    let tmp = crate::test_support::tempdir();
    let root = tmp.path();
    let transcript = root.join("s1.jsonl");
    let ctrl = controller(&root.to_string_lossy(), "vendor/m");
    ctrl.set_session_path(&transcript.to_string_lossy());
    reasonix_session::adjudication::open_barrier(&transcript, "ask-dead", "ask", "which library")
        .expect("seed the dead barrier");
    reasonix_session::adjudication::open_barrier(&transcript, "ask-done", "ask", "pick a branch")
        .expect("seed the resolved barrier");
    // `close_barrier` and `supersede_barrier` are best-effort writes: the
    // answer already reached its owner, so they report nothing.
    reasonix_session::adjudication::close_barrier(
        &transcript,
        "ask-done",
        reasonix_session::adjudication::BARRIER_RESOLVED,
    );
    reasonix_session::adjudication::open_barrier(&transcript, "ask-taken", "approval", "may I")
        .expect("seed the handed-over barrier");
    reasonix_session::adjudication::supersede_barrier(&transcript, "ask-taken", "turn-9");

    let (status, json, raw) = json_body(
        send(
            adjudication_router(ctrl, root),
            Method::GET,
            "/adjudications",
            &[],
            "",
        )
        .await,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(json["schema_version"], 1);

    let active: Vec<&str> = json["active"]
        .as_array()
        .expect("active array")
        .iter()
        .map(|row| row["barrier_id"].as_str().expect("id"))
        .collect();
    assert_eq!(active, vec!["ask-dead"]);
    let dead = &json["active"][0];
    assert_eq!(dead["state"], "interrupted");
    assert_eq!(dead["kind"], "ask");
    assert_eq!(dead["question"], "which library");
    assert!(
        dead.get("settled_at").is_none(),
        "an open row settles nothing"
    );
    assert!(dead.get("superseded_by").is_none());
    let opened = dead["opened_at"].as_str().expect("opened_at");
    chrono::DateTime::parse_from_rfc3339(opened).expect("RFC3339 opened_at");

    let history: Vec<(&str, &str)> = json["history"]
        .as_array()
        .expect("history array")
        .iter()
        .map(|row| {
            (
                row["barrier_id"].as_str().expect("id"),
                row["state"].as_str().expect("state"),
            )
        })
        .collect();
    assert_eq!(
        history,
        vec![("ask-done", "resolved"), ("ask-taken", "superseded")]
    );
    let taken = &json["history"][1];
    assert_eq!(taken["superseded_by"], "turn-9");
    assert!(
        taken["settled_at"]
            .as_str()
            .is_some_and(|s| s.ends_with('Z')),
        "a closed row carries its moment"
    );

    let mut keys: Vec<String> = dead.as_object().expect("object").keys().cloned().collect();
    keys.sort();
    assert_eq!(
        keys,
        vec!["barrier_id", "kind", "opened_at", "question", "state"]
    );
    for camel in [
        "barrierId",
        "schemaVersion",
        "openedAt",
        "settledAt",
        "supersededBy",
    ] {
        assert!(!raw.contains(camel), "camelCase leaked: {camel}");
    }
    assert!(
        !raw.contains("0001-01-01"),
        "a zero time reached the body: {raw}"
    );
}

/// No journal and no barriers is still an answer: both arrays are present and
/// empty, because the pane replaces its copy from this body.
#[tokio::test]
async fn adjudications_answer_empty_arrays_when_nothing_was_recorded() {
    let tmp = crate::test_support::tempdir();
    let root = tmp.path();
    let transcript = root.join("empty.jsonl");
    let ctrl = controller(&root.to_string_lossy(), "vendor/m");
    ctrl.set_session_path(&transcript.to_string_lossy());

    let (status, _, raw) = json_body(
        send(
            adjudication_router(ctrl, root),
            Method::GET,
            "/adjudications",
            &[],
            "",
        )
        .await,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(raw, r#"{"schema_version":1,"active":[],"history":[]}"#);
}

/// A barrier someone is answering right now is a question rather than an
/// interruption: the live ids are read at request time, so the record the ask
/// itself journaled stays out of `active` while a dead one does not.
#[tokio::test]
async fn a_barrier_with_a_live_owner_is_not_reported_as_interrupted() {
    let tmp = crate::test_support::tempdir();
    let root = tmp.path();
    let transcript = root.join("live.jsonl");
    let ctrl = approving_controller(&root.to_string_lossy());
    ctrl.set_session_path(&transcript.to_string_lossy());
    reasonix_session::adjudication::open_barrier(&transcript, "ask-dead", "ask", "a lost question")
        .expect("seed the dead barrier");

    let asker = ctrl.clone();
    std::thread::spawn(move || {
        asker.ask(&[AskQuestion {
            header: "Library".to_owned(),
            prompt: "which library".to_owned(),
            ..AskQuestion::default()
        }])
    });
    let live_id = tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            if let Some(ask) = ctrl.pending_prompts().asks.first() {
                break ask.id.clone();
            }
            tokio::time::sleep(std::time::Duration::from_millis(2)).await;
        }
    })
    .await
    .expect("an ask became live");

    let (_, json, _) = json_body(
        send(
            adjudication_router(ctrl.clone(), root),
            Method::GET,
            "/adjudications",
            &[],
            "",
        )
        .await,
    )
    .await;
    let active: Vec<&str> = json["active"]
        .as_array()
        .expect("active array")
        .iter()
        .map(|row| row["barrier_id"].as_str().expect("id"))
        .collect();
    assert_eq!(
        active,
        vec!["ask-dead"],
        "the live ask {live_id} was named an interruption"
    );
    assert!(
        json["history"]
            .as_array()
            .expect("history array")
            .iter()
            .all(|row| row["barrier_id"] != serde_json::json!(live_id)),
        "a prompt nobody answered is not history yet"
    );

    ctrl.answer(&live_id, vec![]);
}

/// The read is body-cached like the other runtime models: the validator is the
/// hash of exactly the bytes sent, and the match is answered bare.
#[tokio::test]
async fn adjudications_are_cached_by_a_hash_of_the_body() {
    let tmp = crate::test_support::tempdir();
    let root = tmp.path();
    let transcript = root.join("cached.jsonl");
    let ctrl = controller(&root.to_string_lossy(), "vendor/m");
    ctrl.set_session_path(&transcript.to_string_lossy());
    reasonix_session::adjudication::open_barrier(&transcript, "ask-one", "ask", "first")
        .expect("seed the journal");
    let router = adjudication_router(ctrl, root);

    let first = send(router.clone(), Method::GET, "/adjudications", &[], "").await;
    let etag = first
        .headers()
        .get(ETAG)
        .expect("etag")
        .to_str()
        .expect("etag text")
        .to_owned();
    let body = axum::body::to_bytes(first.into_body(), 1 << 20)
        .await
        .expect("body");
    assert_eq!(
        etag,
        format!("\"{:x}\"", <sha2::Sha256 as sha2::Digest>::digest(&body)),
        "the validator is the hash of the bytes the client got"
    );

    let (status, _, raw) = json_body(
        send(
            router.clone(),
            Method::GET,
            "/adjudications",
            &[("if-none-match", etag.as_str())],
            "",
        )
        .await,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_MODIFIED);
    assert_eq!(raw, "");

    let other = send(
        router,
        Method::GET,
        "/adjudications",
        &[("if-none-match", "\"not-the-validator\"")],
        "",
    )
    .await;
    assert_eq!(other.status(), StatusCode::OK);
    assert!(other.headers().contains_key(CACHE_CONTROL));
}

/// The route is a read: a method the shell never drives is the typed 405.
#[tokio::test]
async fn adjudications_refuse_a_method_the_shell_never_drives() {
    let tmp = crate::test_support::tempdir();
    let root = tmp.path();
    let ctrl = controller(&root.to_string_lossy(), "vendor/m");
    let (status, json, _) = json_body(
        send(
            adjudication_router(ctrl, root),
            Method::POST,
            "/adjudications",
            &[],
            "{}",
        )
        .await,
    )
    .await;
    assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED);
    assert_eq!(json["code"], crate::refuse::METHOD_NOT_ALLOWED);
}

/// The installed window this pane must read (Go: `c.executor`), carrying a
/// ratio no file declares so the answer cannot come from the config side.
fn installed_window(ctrl: &Arc<TurnController>, ratio: f64, context_window: i64) {
    let window = Window::new(
        WindowConfig {
            context_window,
            compact_ratio: ratio,
            ..WindowConfig::default()
        },
        Arc::new(reasonix_state::sessionstore::Session::new("sys")),
        Arc::new(reasonix_tools::Registry::new()),
        Arc::new(BlackHole),
    );
    ctrl.agent().set_window(Arc::new(window));
}

/// Go `control.CompactionSettings` (`compaction_settings.go:20-35`) answers the
/// ratio the session runs under, not the one the file declares: boot bound the
/// executor with a resolved value, and a pane reading the file shows a number
/// that is not the one that fires.
#[tokio::test]
async fn compaction_answers_the_installed_ratio_and_not_the_declared_one() {
    let tmp = crate::test_support::tempdir();
    let config = tmp.path().join("config.toml");
    std::fs::write(&config, "[agent]\ncompact_ratio = 0.5\n").expect("seed config");
    let ctrl = controller(&tmp.path().to_string_lossy(), "vendor/m");
    installed_window(&ctrl, 0.9, 200_000);
    let router = readmodel_routes(Some(ctrl), None, config, binding(tmp.path()));

    let (status, json, _) =
        json_body(send(router.clone(), Method::GET, "/compaction", &[], "").await).await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["ratio"], 0.9, "the declared 0.5 was reported: {json}");
    assert_eq!(json["context_window"], 200_000, "{json}");
    assert!(json["trigger"].is_number(), "{json}");
    assert!(
        json["path"].as_str().is_some_and(|p| !p.is_empty()),
        "the pane names the file it reads: {json}"
    );
}

/// HOST-104: a launched controller always carries its window machine (Go's
/// agent is never without one, `context_window_host.go:41`), so `/compaction`
/// answers the numbers the launch was assembled with. The zeros are the
/// undeclared config's own answer, not a missing bind.
#[tokio::test]
async fn compaction_answers_the_ratio_the_launch_installed() {
    let tmp = crate::test_support::tempdir();
    let config = tmp.path().join("config.toml");
    std::fs::write(&config, "[agent]\ncompact_ratio = 0.5\n").expect("seed config");
    let ctrl = controller_from(
        &tmp.path().to_string_lossy(),
        "vendor/m",
        AgentConfig {
            context_window: 128_000,
            compact_ratio: 0.5,
            ..AgentConfig::default()
        },
    );
    assert!(
        ctrl.agent().window().is_some(),
        "the launch installs the window machine"
    );
    let router = readmodel_routes(Some(ctrl), None, config, binding(tmp.path()));

    let (status, json, _) =
        json_body(send(router.clone(), Method::GET, "/compaction", &[], "").await).await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(
        json["ratio"], 0.5,
        "the installed ratio was not reported: {json}"
    );
    assert_eq!(json["context_window"], 128_000, "{json}");
    assert_eq!(json["trigger"], 64_000, "{json}");
}

/// Go's `path` is `config.UserConfigPath()` (`paths.go:230`): the bound home's
/// `config.toml`, resolved through the owner of the path roots. The file the
/// launch happened to be handed is a write target, not the answer the pane
/// names, and the two differ whenever a host states its own scratch config.
#[tokio::test]
async fn compaction_names_the_bound_user_config_and_not_the_handed_file() {
    let tmp = crate::test_support::tempdir();
    let home = tmp.path().join("home");
    std::fs::create_dir_all(&home).expect("bound home");
    let handed = tmp.path().join("handed.toml");
    let ctrl = controller(&tmp.path().to_string_lossy(), "vendor/m");
    installed_window(&ctrl, 0.5, 128_000);
    let router = readmodel_routes(
        Some(ctrl),
        None,
        handed.clone(),
        RootEnv::for_home(&home.to_string_lossy()),
    );

    let (status, json, _) =
        json_body(send(router.clone(), Method::GET, "/compaction", &[], "").await).await;
    assert_eq!(status, StatusCode::OK, "{json}");
    let expected = reasonix_config::paths::clean_path(&home)
        .join("config.toml")
        .to_string_lossy()
        .into_owned();
    let handed_text = handed.to_string_lossy().into_owned();
    assert_eq!(
        json["path"].as_str(),
        Some(expected.as_str()),
        "Go resolves the user config: {json}"
    );
    assert_ne!(
        json["path"].as_str().unwrap_or_default(),
        handed_text.as_str(),
        "the handed file is not Go's answer: {json}"
    );
}

/// `ratio` is the live share (`Window::compact_ratio`), never the share
/// `capacity_compact_trigger` substitutes for an undeclared one: the two fields
/// answer different accessors, so a route that derived one from the other reads
/// the wrong pair. An undeclared ratio is constructed here — the config load
/// refills a non-positive one (`root_load.rs:211`), so a launched runtime never
/// reaches it; the pin is that the route forwards rather than re-derives.
#[tokio::test]
async fn compaction_answers_the_live_share_and_not_the_substituted_fallback() {
    let tmp = crate::test_support::tempdir();
    let ctrl = controller(&tmp.path().to_string_lossy(), "vendor/m");
    installed_window(&ctrl, 0.0, 200_000);
    let router = readmodel_routes(
        Some(ctrl),
        None,
        tmp.path().join("config.toml"),
        binding(tmp.path()),
    );

    let (status, json, _) =
        json_body(send(router.clone(), Method::GET, "/compaction", &[], "").await).await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(
        json["ratio"], 0.0,
        "the substituted 0.90 was reported as the live share: {json}"
    );
    assert_eq!(
        json["trigger"], 180_000,
        "the fallback still bounds the fold: {json}"
    );
}

/// `/compaction` is GET-only in Go (`compaction_settings.go:9`); a write has no
/// handler to reach and answers the family's typed 405.
#[tokio::test]
async fn compaction_refuses_a_verb_go_never_registered() {
    let tmp = crate::test_support::tempdir();
    let ctrl = controller(&tmp.path().to_string_lossy(), "vendor/m");
    let router = readmodel_routes(
        Some(ctrl),
        None,
        tmp.path().join("config.toml"),
        binding(tmp.path()),
    );
    let (status, json, _) =
        json_body(send(router, Method::POST, "/compaction", &[], "{}").await).await;
    assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED);
    assert_eq!(json["code"], crate::refuse::METHOD_NOT_ALLOWED);
}
