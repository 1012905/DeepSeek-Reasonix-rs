use super::*;
use crate::gate::{GateInput, RefusalCode};
use crate::test_support::tempdir;
use bytes::Bytes;
use reasonix_contract::eventwire::event::Event;
use reasonix_contract::eventwire::tool::Tool;
use reasonix_contract::eventwire::usage::Usage;
use reasonix_session::hub::HubPaths;
use std::time::Duration;

/// Parses one SSE frame's `id:`/`data:` lines, returning the optional seq and
/// the decoded JSON value. The frame bytes ride the real encoder, so this only
/// checks the wire shape, it never rebuilds an event by hand.
fn sse_frame(chunk: &[u8]) -> (Option<i64>, serde_json::Value) {
    let text = String::from_utf8_lossy(chunk);
    let mut seq = None;
    let mut data: Option<&str> = None;
    for line in text.split('\n') {
        if let Some(rest) = line.strip_prefix("id: ") {
            seq = rest.trim().parse().ok();
        } else if let Some(rest) = line.strip_prefix("data: ") {
            data = Some(rest);
        }
    }
    let data = data.expect("an SSE frame carries a data line");
    let value: serde_json::Value = serde_json::from_str(data).expect("frame data is JSON");
    (seq, value)
}

fn router(cfg: RouterConfig) -> Router {
    let tmp = tempdir();
    build_router(
        Arc::new(Hub::new(HubPaths {
            state_root: tmp.path().to_path_buf(),
        })),
        cfg,
    )
}

#[test]
fn the_assembled_state_resolves_its_roots_and_records_its_origin() {
    let tmp = tempdir();
    let binding = reasonix_config::RootEnv::for_home(&tmp.path().to_string_lossy());
    let hub = Arc::new(Hub::new(HubPaths {
        state_root: tmp.path().to_path_buf(),
    }));
    let auth = Arc::new(AuthGate::none("state-token").expect("a none-mode gate"));
    let state = RouterState::assemble(
        hub,
        RouterConfig {
            config_binding: Some(binding.clone()),
            origin: "http://10.1.2.3:8787".to_owned(),
            ..RouterConfig::default()
        },
        auth.clone(),
    );
    assert_eq!(state.home_dir, binding.dir(reasonix_config::RootId::Home));
    assert_eq!(state.config_path, binding.user_config_load_path());
    assert!(
        Arc::ptr_eq(&state.auth, &auth),
        "the tower gates on this gate"
    );
    assert!(
        state.auth.hosts().admits("10.1.2.3:8787"),
        "the listener address is on the shared allowlist before anything serves"
    );
}

fn request_get(path: &str, origin: Option<&str>) -> Request<Body> {
    let mut builder = axum::extract::Request::builder().uri(path);
    if let Some(origin) = origin {
        builder = builder.header(axum::http::header::ORIGIN, origin);
    }
    builder.body(Body::empty()).unwrap()
}

async fn oneshot(router: Router, request: Request<Body>) -> Response {
    use tower::ServiceExt as _ServiceExt;
    router
        .oneshot(request)
        .await
        .expect("router call cannot fail")
}

async fn envelope_of(response: Response) -> (StatusCode, serde_json::Value) {
    let status = response.status();
    let body = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .unwrap();
    let json = serde_json::from_slice(&body)
        .unwrap_or_else(|e| panic!("non-JSON body for status {status}: {e}; body {body:?}"));
    (status, json)
}

#[tokio::test]
async fn runtimes_answers_an_empty_array() {
    let response = oneshot(
        router(RouterConfig::default()),
        request_get("/runtimes", None),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .unwrap();
    assert_eq!(body.as_ref(), b"[]\n");
}

#[tokio::test]
async fn wrong_methods_answer_the_envelope() {
    let response = oneshot(
        router(RouterConfig {
            token: "tkn".to_owned(),
            ..RouterConfig::default()
        }),
        axum::extract::Request::builder()
            .method(Method::DELETE)
            .uri("/runtimes")
            .header(
                axum::http::header::COOKIE,
                format!("{}=tkn", crate::gate::TOKEN_COOKIE),
            )
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    let (status, json) = envelope_of(response).await;
    assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED);
    assert_eq!(json["code"], crate::refuse::METHOD_NOT_ALLOWED);
}

#[tokio::test]
async fn open_runtime_answers_the_unsupported_build_refusal() {
    let response = oneshot(
        router(RouterConfig {
            token: "tkn".to_owned(),
            ..RouterConfig::default()
        }),
        axum::extract::Request::builder()
            .method(Method::POST)
            .uri("/runtimes")
            .header(CONTENT_TYPE, "application/json")
            .header(
                axum::http::header::COOKIE,
                format!("{}=tkn", crate::gate::TOKEN_COOKIE),
            )
            .body(Body::from(br#"{"root":"/w"}"#.to_vec()))
            .unwrap(),
    )
    .await;
    assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(
        response.headers().get(CONTENT_TYPE),
        Some(&HeaderValue::from_static("text/plain; charset=utf-8"))
    );
    let body = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .unwrap();
    assert_eq!(
        String::from_utf8_lossy(&body),
        "runtime open is not part of this build\n"
    );
}

#[tokio::test]
async fn open_runtime_rejects_an_unknown_body_field_as_bad_body() {
    let response = oneshot(
        router(RouterConfig {
            token: "tkn".to_owned(),
            ..RouterConfig::default()
        }),
        axum::extract::Request::builder()
            .method(Method::POST)
            .uri("/runtimes")
            .header(CONTENT_TYPE, "application/json")
            .header(
                axum::http::header::COOKIE,
                format!("{}=tkn", crate::gate::TOKEN_COOKIE),
            )
            .body(Body::from(br#"{"root":"/w","extra":1}"#.to_vec()))
            .unwrap(),
    )
    .await;
    let (status, json) = envelope_of(response).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(json["code"], crate::refuse::BAD_BODY);
}

// OPT-004: the cap is on the stream, not the declared length — a body
// over the 64KiB budget refuses as one kind however it announces itself.
#[tokio::test]
async fn oversized_body_refuses_as_bad_body() {
    let oversized = format!("{{\"root\":\"{}\"}}", "w".repeat(70 * 1024));
    let r = router(RouterConfig {
        token: "tkn".to_owned(),
        ..RouterConfig::default()
    });
    for builder in [
        // Lying Content-Length: the header says small, the stream is big.
        axum::extract::Request::builder()
            .method(Method::POST)
            .uri("/runtimes")
            .header(CONTENT_TYPE, "application/json")
            .header(axum::http::header::CONTENT_LENGTH, "16")
            .header(
                axum::http::header::COOKIE,
                format!("{}=tkn", crate::gate::TOKEN_COOKIE),
            )
            .body(Body::from(oversized.clone().into_bytes()))
            .unwrap(),
        // No Content-Length (chunked) with the same overrun.
        axum::extract::Request::builder()
            .method(Method::POST)
            .uri("/runtimes")
            .header(CONTENT_TYPE, "application/json")
            .header(axum::http::header::TRANSFER_ENCODING, "chunked")
            .header(
                axum::http::header::COOKIE,
                format!("{}=tkn", crate::gate::TOKEN_COOKIE),
            )
            .body(Body::from(oversized.into_bytes()))
            .unwrap(),
    ] {
        let response = oneshot(r.clone(), builder).await;
        let (status, json) = envelope_of(response).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(json["code"], crate::refuse::BAD_BODY);
    }
}

#[tokio::test]
async fn close_runtime_of_an_unknown_id_is_a_typed_404() {
    let response = oneshot(
        router(RouterConfig {
            token: "tkn".to_owned(),
            ..RouterConfig::default()
        }),
        axum::extract::Request::builder()
            .method(Method::POST)
            .uri("/runtimes/r9/close")
            .header(CONTENT_TYPE, "application/json")
            .header(
                axum::http::header::COOKIE,
                format!("{}=tkn", crate::gate::TOKEN_COOKIE),
            )
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    let (status, json) = envelope_of(response).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(json["code"], crate::refuse::NOT_FOUND);
    assert_eq!(json["params"]["kind"], "runtime");
    assert_eq!(json["params"]["name"], "r9");
}

/// The two hub refusals the lifecycle wave added must reach the wire with
/// their own identity: a caller branches on the code, never on the prose.
#[test]
fn composition_and_missing_runtime_refusals_carry_their_code() {
    match open_refusal(HubRefusal::CompositionUnavailable {
        id: "c1".to_owned(),
    }) {
        RefuseError::Coded { status, reason } => {
            assert_eq!(status, StatusCode::CONFLICT);
            assert_eq!(
                reason.code,
                reasonix_contract::agentcomposition::UNAVAILABLE_CODE
            );
            assert_eq!(reason.params["id"], "c1");
        }
        other => panic!("expected a coded refusal, got {other:?}"),
    }
    match open_refusal(HubRefusal::RuntimeNotFound {
        id: "r9".to_owned(),
    }) {
        RefuseError::Coded { status, reason } => {
            assert_eq!(status, StatusCode::NOT_FOUND);
            assert_eq!(reason.code, crate::refuse::NOT_FOUND);
        }
        other => panic!("expected a coded refusal, got {other:?}"),
    }
}

#[test]
fn already_open_and_missing_runtime_refusals_fill_their_sentence() {
    // The two shell sentences interpolate {detail} and {kind}/{name}; a
    // refusal that omits them renders the braces to the user.
    match open_refusal(HubRefusal::AlreadyOpen {
        id: "r7".to_owned(),
    }) {
        RefuseError::Coded { status, reason } => {
            assert_eq!(status, StatusCode::CONFLICT);
            assert_eq!(reason.code, crate::refuse::SESSION_IN_USE);
            assert_eq!(reason.params["id"], "r7");
            assert_eq!(reason.params["detail"], reason.error);
        }
        other => panic!("expected a coded refusal, got {other:?}"),
    }
    match open_refusal(HubRefusal::RuntimeNotFound {
        id: "r9".to_owned(),
    }) {
        RefuseError::Coded { reason, .. } => {
            assert_eq!(reason.params["kind"], "runtime");
            assert_eq!(reason.params["name"], "r9");
        }
        other => panic!("expected a coded refusal, got {other:?}"),
    }
}

#[tokio::test]
async fn unknown_runtime_prefix_is_a_typed_404_but_the_bare_id_falls_through() {
    let r = router(RouterConfig::default());
    let (status, json) = envelope_of(oneshot(r.clone(), request_get("/rt/r9/", None)).await).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(json["params"]["kind"], "runtime");
    let (status, json) =
        envelope_of(oneshot(r.clone(), request_get("/rt/r9/tree", None)).await).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(json["code"], crate::refuse::NOT_FOUND);
    // Without the trailing slash the request reaches routeDefault.
    let (status, json) = envelope_of(oneshot(r.clone(), request_get("/rt/r9", None)).await).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(json["code"], NO_RUNTIME_OPEN);
}

#[tokio::test]
async fn tree_answers_an_array_and_sessions_falls_to_route_default() {
    let r = router(RouterConfig::default());
    let response = oneshot(r.clone(), request_get("/tree", None)).await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .unwrap();
    assert_eq!(body.as_ref(), b"[]\n");
    // The hub mux does not register /sessions (http.md §1.2); the request
    // reaches routeDefault, which answers 503 with no runtime open.
    let response = oneshot(r, request_get("/sessions", None)).await;
    let (status, json) = envelope_of(response).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(json["code"], NO_RUNTIME_OPEN);
}

#[test]
fn tree_snapshot_runs_on_the_blocking_pool() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .max_blocking_threads(1)
        .build()
        .expect("tokio runtime");
    let (started_tx, started_rx) = std::sync::mpsc::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel();
    runtime.spawn_blocking(move || {
        started_tx.send(()).expect("signal occupied worker");
        release_rx.recv().expect("release occupied worker");
    });
    started_rx.recv().expect("blocking worker occupied");

    let mut response = Box::pin(oneshot(
        router(RouterConfig::default()),
        request_get("/tree", None),
    ));
    let waiting = runtime.block_on(async {
        tokio::time::timeout(std::time::Duration::from_millis(200), &mut response)
            .await
            .is_err()
    });
    release_tx.send(()).expect("release blocking worker");
    assert!(waiting, "tree snapshot bypassed the occupied blocking pool");

    let response = runtime.block_on(response);
    assert_eq!(response.status(), StatusCode::OK);
    let body = runtime.block_on(async {
        axum::body::to_bytes(response.into_body(), 1 << 20)
            .await
            .unwrap()
    });
    assert_eq!(body.as_ref(), b"[]\n");
}

#[tokio::test]
async fn runtime_sessions_handler_publishes_foreign_rows() {
    let tmp = tempdir();
    let workspace = tmp.path().join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    let dir = reasonix_session::paths::session_dir_for(tmp.path(), &workspace.to_string_lossy());
    let id = "0123456789abcdef0123456789abcdef";
    let foreign = crate::test_support::write_v4_fixture(
        &dir,
        id,
        vec![serde_json::json!({
            "kind": "message/complete",
            "payload": {"message": {"id": "m1", "role": "user", "content": "legacy preview"}}
        })],
    );
    crate::test_support::write_v4_fixture(&dir, "1123456789abcdef0123456789abcdef", Vec::new());
    let hub = Arc::new(Hub::new(HubPaths {
        state_root: tmp.path().to_path_buf(),
    }));
    // A machine with no config behind it: the foreign rows are still
    // reported as owed, and schedule stops at the missing provider.
    let machine = Arc::new(crate::title_machine::TitleMachine::new(
        tmp.path().join("config.json"),
        reasonix_config::RootEnv::for_home(&tmp.path().to_string_lossy()),
        None,
    ));
    let app = Router::new()
        .route("/sessions", get(runtime_sessions))
        .with_state((hub, workspace.to_string_lossy().into_owned(), machine));

    let (status, json) = envelope_of(oneshot(app, request_get("/sessions", None)).await).await;
    assert_eq!(status, StatusCode::OK);
    let rows = json.as_array().expect("session rows array");
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["name"], format!("v4-{id}"));
    assert_eq!(rows[0]["path"], foreign.to_string_lossy().into_owned());
    assert_eq!(rows[0]["turns"], 1);
}

#[tokio::test]
async fn route_default_answers_503_and_the_events_fallback_follows() {
    let r = router(RouterConfig::default());
    for path in ["/", "/definitely-not-a-route", "/events", "/events/replay"] {
        let (status, json) = envelope_of(oneshot(r.clone(), request_get(path, None)).await).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{path}");
        assert_eq!(json["code"], NO_RUNTIME_OPEN, "{path}");
    }
}

/// Hub-level route matrix (ROUTE-001/002/032): drive the real assembled
/// `build_router` instance, one request per mounted hub route, and pin the
/// method, status code and refusal envelope. Routes that belong to a runtime
/// mux this build has not opened fall through to `routeDefault`'s 503; they
/// are never answered with a faked 2xx.
#[tokio::test]
async fn hub_route_matrix_pins_status_code_and_envelope() {
    let router = router(RouterConfig::default());
    let cases: &[(&str, &str, StatusCode, Option<&str>)] = &[
        ("GET", "/runtimes", StatusCode::OK, None),
        ("GET", "/tree", StatusCode::OK, None),
        (
            "GET",
            "/rt/ghost/",
            StatusCode::NOT_FOUND,
            Some(crate::refuse::NOT_FOUND),
        ),
        (
            "GET",
            "/rt/ghost/tree",
            StatusCode::NOT_FOUND,
            Some(crate::refuse::NOT_FOUND),
        ),
        (
            "GET",
            "/sessions",
            StatusCode::SERVICE_UNAVAILABLE,
            Some(NO_RUNTIME_OPEN),
        ),
        (
            "GET",
            "/status",
            StatusCode::SERVICE_UNAVAILABLE,
            Some(NO_RUNTIME_OPEN),
        ),
        (
            "GET",
            "/events",
            StatusCode::SERVICE_UNAVAILABLE,
            Some(NO_RUNTIME_OPEN),
        ),
        (
            "GET",
            "/events/replay",
            StatusCode::SERVICE_UNAVAILABLE,
            Some(NO_RUNTIME_OPEN),
        ),
        (
            "GET",
            "/definitely-not-a-route",
            StatusCode::SERVICE_UNAVAILABLE,
            Some(NO_RUNTIME_OPEN),
        ),
    ];
    for (method, path, want_status, want_code) in cases {
        let request = axum::extract::Request::builder()
            .method(Method::from_bytes(method.as_bytes()).expect("method"))
            .uri(*path)
            .body(Body::empty())
            .expect("request");
        let response = oneshot(router.clone(), request).await;
        let (status, json) = envelope_of(response).await;
        assert_eq!(status, *want_status, "{method} {path}");
        if let Some(code) = want_code {
            assert_eq!(json["code"], *code, "{method} {path}");
        }
    }
}

/// The two list-shaped hub routes answer an empty JSON array when the hub is
/// empty (Go `listRuntimes`, `h.tree`): never null, never an object.
#[tokio::test]
async fn hub_list_routes_answer_empty_json_arrays() {
    let router = router(RouterConfig::default());
    for path in ["/runtimes", "/tree"] {
        let response = oneshot(router.clone(), request_get(path, None)).await;
        assert_eq!(response.status(), StatusCode::OK, "{path}");
        let body = axum::body::to_bytes(response.into_body(), 1 << 20)
            .await
            .unwrap();
        assert_eq!(body.as_ref(), b"[]\n", "{path}");
    }
}

/// The host's own stub of Go's `control.SessionAPI`: enough for the hub to
/// freeze a runtime the kernel did not build.
struct HostRuntime;

impl reasonix_session::controller::Controller for HostRuntime {
    fn session_path(&self) -> String {
        String::new()
    }
    fn session_dir(&self) -> String {
        String::new()
    }
    fn workspace_root(&self) -> String {
        "C:\\host\\workspace".to_owned()
    }
}

/// Go registers `GET /status` inside `Server.routes()`, so the hub-level path
/// is answered by `routeDefault`: 503 with no pane, the runtime's own reply
/// with one (`hub_test.go:402`).
#[tokio::test]
async fn status_is_a_runtime_route_the_hub_falls_through_to() {
    let tmp = tempdir();
    let hub = Arc::new(Hub::new(HubPaths {
        state_root: tmp.path().to_path_buf(),
    }));
    let app = build_router(hub.clone(), RouterConfig::default());
    let (status, json) =
        envelope_of(oneshot(app.clone(), request_get("/status", None)).await).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(json["code"], NO_RUNTIME_OPEN);

    let (status, json) =
        envelope_of(oneshot(app.clone(), request_get("/rt/r9/status", None)).await).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(json["code"], crate::refuse::NOT_FOUND);
    assert_eq!(json["params"]["kind"], "runtime");

    hub.adopt(
        reasonix_session::model::RuntimeId("r1".to_owned()),
        Arc::new(HostRuntime),
        None,
    );
    // The route is mounted: the runtime's own handler answers, and a host
    // runtime has no kernel-side snapshot to report.
    let response = oneshot(app.clone(), request_get("/rt/r1/status", None)).await;
    assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
    let body = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .unwrap();
    assert_eq!(body.as_ref(), b"session status is not part of this build\n");

    let response = oneshot(app, request_get("/rt/r1/definitely-not-a-route", None)).await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    let body = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .unwrap();
    assert_eq!(
        body.as_ref(),
        b"",
        "the /status mount did not widen the runtime mux's matched set"
    );
}

#[tokio::test]
async fn csrf_guard_rejects_a_non_json_post() {
    let r = router(RouterConfig::default());
    let response = oneshot(
        r,
        axum::extract::Request::builder()
            .method(Method::POST)
            .uri("/runtimes")
            .header(CONTENT_TYPE, "text/plain")
            .body(Body::from("x"))
            .unwrap(),
    )
    .await;
    let (status, json) = envelope_of(response).await;
    assert_eq!(status, StatusCode::UNSUPPORTED_MEDIA_TYPE);
    assert_eq!(json["code"], crate::refuse::BAD_CONTENT_TYPE);
}

#[tokio::test]
async fn mutation_gate_demands_the_launch_token_without_one() {
    let r = router(RouterConfig {
        token: "tkn".to_owned(),
        ..RouterConfig::default()
    });
    let (status, _json) =
        envelope_of(oneshot(r.clone(), request_get("/runtimes", None)).await).await;
    assert_eq!(status, StatusCode::OK, "a read needs no token");
    let response = oneshot(
        r,
        axum::extract::Request::builder()
            .method(Method::POST)
            .uri("/runtimes")
            .header(CONTENT_TYPE, "application/json")
            .body(Body::from(br#"{"root":"/w"}"#.to_vec()))
            .unwrap(),
    )
    .await;
    let (status, json) = envelope_of(response).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(json["code"], crate::refuse::AUTH_LAUNCH_TOKEN_REQUIRED);
}

#[tokio::test]
async fn mutation_gate_passes_a_bearer_token() {
    let r = router(RouterConfig {
        token: "tkn".to_owned(),
        ..RouterConfig::default()
    });
    let response = oneshot(
        r,
        axum::extract::Request::builder()
            .method(Method::POST)
            .uri("/runtimes")
            .header(CONTENT_TYPE, "application/json")
            .header(axum::http::header::AUTHORIZATION, "Bearer tkn")
            .body(Body::from(br#"{"root":"/w"}"#.to_vec()))
            .unwrap(),
    )
    .await;
    // Past the gates, the open machine's refusal is the answer.
    assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
}

#[tokio::test]
async fn mutation_gate_passes_the_loopback_gate_mark() {
    // build_router with an origin mounts the gate; a passing request
    // carries HostGated and the mutation goes through without a token.
    let r = router(RouterConfig {
        token: "tkn".to_owned(),
        origin: "http://127.0.0.1:8080".to_owned(),
        ..RouterConfig::default()
    });
    let request = axum::extract::Request::builder()
        .method(Method::POST)
        .uri("/runtimes")
        .header(axum::http::header::HOST, "127.0.0.1:8080")
        .header(axum::http::header::ORIGIN, "http://127.0.0.1:8080")
        .header(
            axum::http::header::COOKIE,
            format!("{}=tkn", crate::gate::TOKEN_COOKIE),
        )
        .header(CONTENT_TYPE, "application/json")
        .body(Body::from(br#"{"root":"/w"}"#.to_vec()))
        .unwrap();
    let response = oneshot(r, request).await;
    assert_eq!(
        response.status(),
        StatusCode::INTERNAL_SERVER_ERROR,
        "gates passed; the build refusal is the answer"
    );
}

#[tokio::test]
async fn loopback_gate_rejects_a_wrong_host_before_anything_else() {
    let r = router(RouterConfig {
        token: "tkn".to_owned(),
        origin: "http://127.0.0.1:8080".to_owned(),
        ..RouterConfig::default()
    });
    let response = oneshot(
        r,
        axum::extract::Request::builder()
            .uri("/runtimes")
            .header(axum::http::header::HOST, "example.com:80")
            .header(axum::http::header::ORIGIN, "http://127.0.0.1:8080")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    let (status, json) = envelope_of(response).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(json["code"], crate::refuse::LOOPBACK_HOST_REJECTED);
}

#[tokio::test]
async fn host_guard_rejects_a_rebound_host_when_auth_is_off() {
    // No loopback gate mounted: the host guard answers by itself.
    let r = router(RouterConfig::default());
    let response = oneshot(
        r,
        axum::extract::Request::builder()
            .uri("/runtimes")
            .header(axum::http::header::HOST, "example.com:80")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    let (status, json) = envelope_of(response).await;
    assert_eq!(status, StatusCode::MISDIRECTED_REQUEST);
    assert_eq!(json["code"], crate::refuse::HOST_REJECTED);
}

/// A request the device gate has already marked as a paired device's.
fn request_as_device(method: Method, path: &str) -> Request<Body> {
    let mut request = axum::extract::Request::builder()
        .method(method)
        .uri(path)
        .body(Body::empty())
        .unwrap();
    crate::reach::mark_device_reach(&mut request, "d1", 1);
    request
}

// ROUTE-016's router-level point: the host-only table is judged before routing,
// so a route this build has not mounted still answers the frozen 404 instead of
// falling through to routeDefault or a 405.
#[tokio::test]
async fn a_device_is_refused_at_the_router_door_for_existing_and_unmounted_host_only_routes() {
    let cases = [
        (Method::GET, "/git/push"),
        (Method::GET, "/feedback/board/me"),
        (Method::GET, "/terminals"),
        (Method::GET, "/terminals/shells"),
        (Method::GET, "/terminals/t1/stream"),
    ];
    for (method, path) in cases {
        let label = format!("{method} {path}");
        let (status, json) = envelope_of(
            oneshot(
                router(RouterConfig::default()),
                request_as_device(method, path),
            )
            .await,
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{label} is host-only");
        assert_eq!(json["code"], crate::refuse::DEVICE_HOST_ONLY, "{label}");
        assert_eq!(json["error"], "a paired device cannot use this", "{label}");
    }
}

// The workspace-trust POST joins that frozen table: a paired device is refused
// at the door, bare or under a pane prefix, before the body is read.
#[tokio::test]
async fn a_paired_device_cannot_decide_workspace_trust() {
    for path in ["/workspace-trust", "/rt/r1/workspace-trust"] {
        let mut request = axum::extract::Request::builder()
            .method(Method::POST)
            .uri(path)
            .header(CONTENT_TYPE, "application/json")
            .body(Body::from(br#"{"trust":"trusted"}"#.to_vec()))
            .unwrap();
        crate::reach::mark_device_reach(&mut request, "d1", 1);
        let (status, json) =
            envelope_of(oneshot(router(RouterConfig::default()), request).await).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{path} is host-only");
        assert_eq!(json["code"], crate::refuse::DEVICE_HOST_ONLY, "{path}");
        assert_eq!(json["error"], "a paired device cannot use this", "{path}");
    }
}

// The door keeps the three reaches apart: the window's own route and the
// pane's host-only routes refuse a device, while a kernel route still answers
// it. The runtime dispatch repeats the host-only judgement for the pane prefix,
// and a device asking for a kernel route there is forwarded (and only then
// misses the runtime).
#[tokio::test]
async fn the_router_door_keeps_device_reach_off_the_window_and_the_pane_prefix() {
    let r = router(RouterConfig::default());
    let (status, json) = envelope_of(
        oneshot(
            r.clone(),
            request_as_device(Method::GET, "/studio/versions"),
        )
        .await,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(json["code"], crate::refuse::DEVICE_HOST_ONLY);

    let (status, json) = envelope_of(
        oneshot(
            r.clone(),
            request_as_device(Method::GET, "/rt/r1/terminals"),
        )
        .await,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(json["code"], crate::refuse::DEVICE_HOST_ONLY);

    let (status, json) =
        envelope_of(oneshot(r.clone(), request_as_device(Method::GET, "/rt/r1/status")).await)
            .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(json["code"], crate::refuse::NOT_FOUND);
    assert_eq!(json["params"]["kind"], "runtime");

    let response = oneshot(r, request_as_device(Method::GET, "/runtimes")).await;
    assert_eq!(response.status(), StatusCode::OK);
}

// The update family is the capability's own: a host that owns no install
// registers none of it, and a mounted family sits behind the same door.
#[tokio::test]
async fn the_update_family_answers_only_for_a_host_that_owns_an_install() {
    let (status, json) = envelope_of(
        oneshot(
            router(RouterConfig::default()),
            request_get("/update/install", None),
        )
        .await,
    )
    .await;
    assert_eq!(
        status,
        StatusCode::SERVICE_UNAVAILABLE,
        "a nil capability must not register the family"
    );
    assert_eq!(json["code"], crate::refuse::NO_RUNTIME_OPEN);

    let state = tempdir();
    let store =
        crate::updater::store::FsStore::new(state.path().join("updates"), "9.9.9".to_owned())
            .expect("install layout");
    let updater = crate::updater::Updater::new(
        crate::updater::UpdaterConfig::production("9.9.9".to_owned()),
        store,
    )
    .expect("updater");
    let r = router(RouterConfig {
        token: "tkn".to_owned(),
        updater: Some(updater),
        ..RouterConfig::default()
    });
    let mut request = request_get("/update/install", None);
    request.headers_mut().insert(
        axum::http::header::COOKIE,
        format!("{}=tkn", crate::gate::TOKEN_COOKIE)
            .try_into()
            .expect("a cookie value"),
    );
    let (status, json) = envelope_of(oneshot(r.clone(), request).await).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(json["phase"], "idle", "the progress projection: {json}");
    assert_eq!(json["version"], "");

    // A paired device never reaches the window's own routes, mounted or not.
    let mut request = request_as_device(Method::POST, "/update/health");
    request.headers_mut().insert(
        axum::http::header::CONTENT_TYPE,
        axum::http::HeaderValue::from_static("application/json"),
    );
    let (status, json) = envelope_of(oneshot(r, request).await).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(json["code"], crate::refuse::DEVICE_HOST_ONLY);
}

#[tokio::test]
async fn watch_tree_writes_trigger_after_a_2xx_only() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let fired = Arc::new(AtomicUsize::new(0));
    let counter = fired.clone();
    let r = router(RouterConfig {
        token: "tkn".to_owned(),
        on_tree_changed: Some(Arc::new(move || {
            counter.fetch_add(1, Ordering::SeqCst);
        })),
        ..RouterConfig::default()
    });
    // A POST /runtimes is a tree write, but the refusal is not a 2xx.
    let request = axum::extract::Request::builder()
        .method(Method::POST)
        .uri("/runtimes")
        .header(CONTENT_TYPE, "application/json")
        .header(
            axum::http::header::COOKIE,
            format!("{}=tkn", crate::gate::TOKEN_COOKIE),
        )
        .body(Body::from(br#"{"root":"/w"}"#.to_vec()))
        .unwrap();
    let _ = oneshot(r, request).await;
    assert_eq!(
        fired.load(Ordering::SeqCst),
        0,
        "a refusal triggers nothing"
    );
}

#[test]
fn tree_write_matches_the_go_predicate() {
    assert!(tree_write("/tree/sessions/remove"));
    assert!(tree_write("/tree/sessions/move"));
    assert!(tree_write("/tree/sessions/move-to"));
    assert!(tree_write("/tree/sessions/rename"));
    assert!(tree_write("/tree/sessions/auto-name"));
    assert!(!tree_write("/tree/sessions/export"));
    assert!(tree_write("/runtimes"));
    assert!(tree_write("/runtimes/r1/close"));
    assert!(!tree_write("/runtime"));
    assert!(tree_write("/rt/r1/new"));
    assert!(tree_write("/rt/r1/resume"));
    assert!(!tree_write("/rt/r1"));
    assert!(tree_write("/workspace"));
    assert!(tree_write("/delete-session"));
    assert!(tree_write("/summarize"));
    assert!(!tree_write("/submit"));
    // "/tree" with no trailing slash is not the /tree/ prefix; Go's
    // HasPrefix("/tree/") says no, and the export exception is exact.
    assert!(!tree_write("/tree"));
    assert!(tree_write("/tree/sessions/export/"));
}

#[tokio::test]
async fn route_default_serves_the_shell_when_a_page_is_configured() {
    let page = tempdir();
    std::fs::write(page.path().join("index.html"), b"<html>shell</html>").unwrap();
    let r = router(RouterConfig {
        page_dir: Some(page.path().to_path_buf()),
        ..RouterConfig::default()
    });
    let response = oneshot(r, request_get("/", None)).await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .unwrap();
    assert_eq!(body.as_ref(), b"<html>shell</html>");
}

#[tokio::test]
async fn a_panicking_handler_answers_500_text() {
    // The catch layer wraps every handler the way net/http's recover does;
    // drive it directly on a router with a panicking route.
    let app = Router::new()
        .route(
            "/boom",
            axum::routing::get(|| async {
                panic!("injected for the catch layer test");
                #[allow(unreachable_code)]
                axum::response::IntoResponse::into_response("unreachable")
            }),
        )
        .layer(CatchPanicLayer);
    let response = oneshot(
        app,
        axum::extract::Request::builder()
            .uri("/boom")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(
        response.headers().get(CONTENT_TYPE),
        Some(&HeaderValue::from_static("text/plain; charset=utf-8"))
    );
}

#[tokio::test]
async fn auth_token_bootstrap_trades_the_body_token_for_a_cookie() {
    let r = router(RouterConfig {
        token: "tkn".to_owned(),
        ..RouterConfig::default()
    });
    let request = axum::extract::Request::builder()
        .method(Method::POST)
        .uri("/auth/token")
        .header(CONTENT_TYPE, "application/json")
        .body(Body::from(br#"{"token":"tkn"}"#.to_vec()))
        .unwrap();
    let response = oneshot(r.clone(), request).await;
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    let cookie = response
        .headers()
        .get(axum::http::header::SET_COOKIE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    assert!(
        cookie.starts_with("reasonix_token=tkn; Path=/; Max-Age=2592000; HttpOnly; SameSite=Lax"),
        "cookie shape {cookie}"
    );
    // A wrong token is the generic deny, and a second JSON value is a
    // bad body — the body is where the credential lives, so its parsing
    // is strict.
    for (body, want) in [
        (
            &br#"{"token":"wrong"}"#.to_vec()[..],
            StatusCode::UNAUTHORIZED,
        ),
        (
            &br#"{"token":"tkn"}{}"#.to_vec()[..],
            StatusCode::BAD_REQUEST,
        ),
    ] {
        let request = axum::extract::Request::builder()
            .method(Method::POST)
            .uri("/auth/token")
            .header(CONTENT_TYPE, "application/json")
            .body(Body::from(body.to_vec()))
            .unwrap();
        let response = oneshot(r.clone(), request).await;
        assert_eq!(response.status(), want);
    }
    // GET is not accepted.
    let response = oneshot(r, request_get("/auth/token", None)).await;
    let (status, json) = envelope_of(response).await;
    assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED);
    assert_eq!(json["code"], crate::refuse::METHOD_NOT_ALLOWED);
}

#[tokio::test]
async fn token_mode_denies_without_the_cookie_and_redirects_a_query_token() {
    let tmp = tempdir();
    let r = build_router_with_auth(
        Arc::new(Hub::new(HubPaths {
            state_root: tmp.path().to_path_buf(),
        })),
        RouterConfig::default(),
        Arc::new(crate::auth::AuthGate::token_mode("tkn").unwrap()),
    );
    // API paths deny with the generic 401 text.
    let response = oneshot(r.clone(), request_get("/runtimes", None)).await;
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    let body = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .unwrap();
    assert_eq!(body.as_ref(), b"Unauthorized\n");
    // The shell bootstrap paths pass without a credential...
    let response = oneshot(r.clone(), request_get("/", None)).await;
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    let response = oneshot(r.clone(), request_get("/sessions/r1", None)).await;
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    // ...and a valid query token trades itself for a cookie and a
    // redirect with the parameter stripped.
    let response = oneshot(r.clone(), request_get("/tree?token=tkn", None)).await;
    assert_eq!(response.status(), StatusCode::FOUND);
    let cookie = response
        .headers()
        .get(axum::http::header::SET_COOKIE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    assert!(cookie.starts_with("reasonix_token=tkn;"), "cookie {cookie}");
    assert_eq!(
        response
            .headers()
            .get(axum::http::header::LOCATION)
            .and_then(|v| v.to_str().ok()),
        Some("/tree")
    );
    // A wrong query token denies.
    let response = oneshot(r, request_get("/tree?token=nope", None)).await;
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
}

#[test]
fn gate_input_shape_is_held_by_the_contract() {
    // The frozen decision surface: Allow or one of the four codes.
    let gate = LoopbackGate::new("http://127.0.0.1:8080", "tkn");
    let decision = gate.check_http(GateInput {
        method: "GET",
        host: "127.0.0.1:8080",
        origin: None,
        token_cookie: Some("tkn"),
    });
    assert_eq!(decision, GateDecision::Allow);
    // The origin check runs before the credential check, outermost first.
    let decision = gate.check_http(GateInput {
        method: "POST",
        host: "127.0.0.1:8080",
        origin: None,
        token_cookie: None,
    });
    assert_eq!(
        decision,
        GateDecision::Reject(RefusalCode::LoopbackOriginRejected)
    );
    let decision = gate.check_http(GateInput {
        method: "POST",
        host: "127.0.0.1:8080",
        origin: Some("http://127.0.0.1:8080"),
        token_cookie: None,
    });
    assert_eq!(
        decision,
        GateDecision::Reject(RefusalCode::LoopbackUnauthorized)
    );
}

#[test]
fn routine_success_drops_to_debug_but_failures_stay_info() {
    // requestlog.go:34-37: a routine success (<400) logs at Debug; a refused
    // routine request and every ordinary request keep the INFO line.
    assert_eq!(routine_level(true, 200), tracing::Level::DEBUG);
    assert_eq!(routine_level(true, 304), tracing::Level::DEBUG);
    assert_eq!(routine_level(true, 400), tracing::Level::INFO);
    assert_eq!(routine_level(true, 500), tracing::Level::INFO);
    assert_eq!(routine_level(false, 200), tracing::Level::INFO);
}

/// SSE-001: an adopted runtime emits internal events through the real
/// `build_router` assembly, and the online SSE frames carry the rebuilt
/// kind→payload, the recoverable-frame numbering, and a payload that
/// round-trips back through the contract decoder. The model/agent are test
/// doubles; the router, broadcaster, encoder and SSE transport are the real
/// ones.
#[tokio::test]
async fn adopted_runtime_emits_internal_events_to_sse_frames() {
    use tokio_stream::StreamExt as _;

    let tmp = tempdir();
    let hub = Arc::new(Hub::new(HubPaths {
        state_root: tmp.path().to_path_buf(),
    }));
    let bc = Arc::new(crate::broadcaster::Broadcaster::new());
    hub.adopt(
        reasonix_session::model::RuntimeId("r1".to_owned()),
        Arc::new(HostRuntime),
        Some(bc.clone()),
    );
    let app = build_router(hub.clone(), RouterConfig::default());

    // Live stream through the real router middleware and SSE transport.
    let response = oneshot(app.clone(), request_get("/rt/r1/events", None)).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response.headers().get(CONTENT_TYPE),
        Some(&HeaderValue::from_static("text/event-stream"))
    );
    let mut stream = response.into_body().into_data_stream();

    let connected = tokio::time::timeout(Duration::from_secs(2), stream.next())
        .await
        .expect("connect frame timed out")
        .expect("stream ended early")
        .expect("frame bytes");
    assert_eq!(connected, Bytes::from_static(b": connected\n\n"));

    // The internal turn's events, the way the kernel sink emits them, now that
    // the live subscriber is attached.
    bc.emit(Event {
        kind: "text".to_owned(),
        text: "hello".to_owned(),
        ..Event::default()
    });
    bc.emit(Event {
        kind: "tool_result".to_owned(),
        tool: Some(Tool {
            id: "t1".to_owned(),
            name: "bash".to_owned(),
            ..Tool::default()
        }),
        ..Event::default()
    });
    bc.emit(Event {
        kind: "usage".to_owned(),
        model_ref: "deepseek/deepseek-v4-flash".to_owned(),
        usage: Some(Usage {
            prompt_tokens: 1200,
            completion_tokens: 300,
            ..Usage::default()
        }),
        ..Event::default()
    });
    bc.emit(Event {
        kind: "turn_done".to_owned(),
        ..Event::default()
    });

    let mut seen: Vec<(String, Option<i64>, Event)> = Vec::new();
    loop {
        let chunk = tokio::time::timeout(Duration::from_secs(2), stream.next())
            .await
            .expect("frame timed out")
            .expect("stream ended early")
            .expect("frame bytes");
        let (seq, value) = sse_frame(&chunk);
        // The payload must rebuild as a contract Event under deny_unknown_fields.
        let event: Event = serde_json::from_value(value).expect("frame decodes under the contract");
        seen.push((event.kind.clone(), seq, event));
        if seen.last().expect("frame").0 == "turn_done" {
            break;
        }
    }

    let kinds: Vec<&str> = seen.iter().map(|(kind, _, _)| kind.as_str()).collect();
    assert_eq!(kinds, ["text", "tool_result", "usage", "turn_done"]);
    // Droppable deltas carry no `id:`; recoverable frames number 1..=3 in order.
    let numbering: Vec<(String, Option<i64>)> = seen
        .iter()
        .map(|(kind, seq, _)| (kind.clone(), *seq))
        .collect();
    assert_eq!(
        numbering,
        [
            ("text".to_owned(), None),
            ("tool_result".to_owned(), Some(1)),
            ("usage".to_owned(), Some(2)),
            ("turn_done".to_owned(), Some(3)),
        ]
    );
    // The usage payload rebuilt from its wire frame carries the token facts.
    let usage = &seen[2].2.usage.as_ref().expect("usage frame carries usage");
    assert_eq!(usage.prompt_tokens, 1200);
    assert_eq!(usage.completion_tokens, 300);
    assert_eq!(seen[1].2.tool.as_ref().expect("tool frame").id, "t1");

    // Replay endpoint: the numbered frames the live stream held, in order,
    // with the same payloads and numbering. A resume cursor reads the numbered
    // log; a bare attach owes only pending prompts, not the history.
    let replay = oneshot(app, request_get("/rt/r1/events/replay?lastEventId=0", None)).await;
    let body = axum::body::to_bytes(replay.into_body(), 1 << 20)
        .await
        .unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["complete"], true);
    assert_eq!(json["watermark"], 3);
    let frames = json["frames"].as_array().expect("frames array");
    assert_eq!(frames.len(), 3);
    let replay_kinds: Vec<&str> = frames
        .iter()
        .map(|f| f["kind"].as_str().expect("kind"))
        .collect();
    assert_eq!(replay_kinds, ["tool_result", "usage", "turn_done"]);
    for (i, frame) in frames.iter().enumerate() {
        let event: Event = serde_json::from_value(frame.clone()).expect("replay frame decodes");
        assert_eq!(event.seq, i as i64 + 1);
    }
}

/// The open refusal for a decision-only wire reaches the boundary as the
/// typed answers identity: 409 with the model's ref and both jobs, not the
/// 500 catch-all.
#[tokio::test]
async fn a_decision_only_wire_is_a_409_answers_refusal() {
    use reasonix_contract::provider::Answers;
    let mapped = open_refusal(HubRefusal::AnswersMismatch {
        model_ref: "vendor/planner".to_owned(),
        has: Answers::Decision,
        want: Answers::Chat,
    });
    let response = write_err(StatusCode::INTERNAL_SERVER_ERROR, &mapped);
    assert_eq!(response.status(), StatusCode::CONFLICT);
    let raw = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .expect("body");
    let json: serde_json::Value = serde_json::from_slice(&raw).unwrap();
    assert_eq!(json["code"], "model.decision_only");
    assert_eq!(json["params"]["model"], "vendor/planner");
    assert_eq!(json["params"]["has"], "decision");
    assert_eq!(json["params"]["want"], "chat");
}
