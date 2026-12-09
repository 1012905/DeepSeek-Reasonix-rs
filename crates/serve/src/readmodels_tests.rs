use super::*;
use axum::body::Body;
use axum::http::header::{CACHE_CONTROL, CONTENT_TYPE};
use axum::http::{Method, StatusCode};
use reasonix_agent::config::AgentConfig;
use reasonix_agent::sink::Sink;
use reasonix_contract::eventwire::event::Event;
use reasonix_contract::eventwire::tool::Tool;
use reasonix_contract::memory_recall::MemoryRecallAudit;
use reasonix_provider::config::{ClientConfig, build_client};
use reasonix_session::turns::{TurnController, TurnControllerParts};
use tower::ServiceExt as _;

struct BlackHole;

impl Sink for BlackHole {
    fn emit(&self, _e: Event) {}

    fn record_memory_recall(&self, _a: MemoryRecallAudit) {}
}

fn controller(root: &str, model_ref: &str) -> Arc<TurnController> {
    let ctrl = TurnController::new(TurnControllerParts {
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

    let router = readmodel_routes(Some(ctrl.clone()), tmp.path().join("config.toml"));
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
            readmodel_routes(Some(ctrl), tmp.path().join("config.toml")),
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
    let router = readmodel_routes(None, tmp.path().join("config.toml"));

    for (method, path) in [
        (Method::GET, "/todos"),
        (Method::GET, "/context"),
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
    let router = readmodel_routes(Some(ctrl), tmp.path().join("config.toml"));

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
    std::fs::write(
        &config,
        "[[providers]]\nname = \"vendor\"\nkind = \"openai\"\nbase_url = \"http://127.0.0.1:1/v1\"\nmodel = \"m\"\n\n[providers.model_overrides.M]\ncontext_window = 1024\n",
    )
    .expect("config");

    let ctrl = controller(&tmp.path().to_string_lossy(), "vendor/M");
    let router = readmodel_routes(Some(ctrl), config.clone());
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
            readmodel_routes(Some(ctrl), tmp.path().join("config.toml")),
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
