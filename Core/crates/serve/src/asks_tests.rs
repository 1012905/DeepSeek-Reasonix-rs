//! The `/asks` family through the production router (Go ask_test.go): the
//! snapshot read, the four answer refusals, the operation narrowing, and the
//! method and body limits. Everything runs over `build_router_with_token_mode
//! (.., true)` — a token-guarded answer is the only one that proves the route
//! spoke rather than an auth-none router handing 200s to every caller.

use axum::Router;
use axum::body::Body;
use axum::extract::Request;
use axum::http::header::{CONTENT_TYPE, COOKIE};
use axum::http::{HeaderMap, Method, StatusCode};
use reasonix_config::RootEnv;
use reasonix_session::hub::{Hub, HubPaths};
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tempfile::TempDir;
use tower::ServiceExt as _;

use crate::asks::{AskAnswer, AskFailure, AskQuestion, AskStop, RemoteAskBroker};
use crate::gate::TOKEN_COOKIE;
use crate::refuse::{
    ASK_ALREADY_RESOLVED, ASK_CANCELLED, ASK_NOT_FOUND, ASK_STALE_EPOCH, BAD_BODY,
    METHOD_NOT_ALLOWED,
};
use crate::router::{RouterConfig, build_router_with_token_mode};
use crate::test_support::tempdir;

/// A token-mode hub with the ask channel mounted: the family's answers are
/// broker-level, so the router must have been built with the broker present.
fn surface(broker: Arc<RemoteAskBroker>) -> (Router, TempDir) {
    let home = tempdir();
    let state_root = home.path().join("hub");
    std::fs::create_dir_all(&state_root).expect("create the hub state root");
    let app = build_router_with_token_mode(
        Arc::new(Hub::new(HubPaths { state_root })),
        RouterConfig {
            token: "tkn".to_owned(),
            config_binding: Some(RootEnv::for_home(&home.path().to_string_lossy())),
            asks: Some(broker),
            ..RouterConfig::default()
        },
        true,
    );
    (app, home)
}

async fn send(
    app: &Router,
    method: Method,
    path: &str,
    raw: &str,
    token: bool,
) -> (StatusCode, HeaderMap, Vec<u8>) {
    let mut builder = Request::builder()
        .method(method)
        .uri(path)
        .header(CONTENT_TYPE, "application/json");
    if token {
        builder = builder.header(COOKIE, format!("{TOKEN_COOKIE}=tkn"));
    }
    let request = builder
        .body(Body::from(raw.to_owned()))
        .expect("static request");
    let response = app.clone().oneshot(request).await.expect("router call");
    let status = response.status();
    let headers = response.headers().clone();
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .expect("body reads");
    (status, headers, bytes.to_vec())
}

/// The window's own request: authenticated.
async fn window(app: &Router, method: Method, path: &str, raw: &str) -> (StatusCode, Value) {
    let (status, _headers, bytes) = send(app, method, path, raw, true).await;
    (status, envelope(&bytes))
}

fn envelope(bytes: &[u8]) -> Value {
    serde_json::from_slice(bytes).unwrap_or(Value::Null)
}

fn hostkey_question(host: &str) -> AskQuestion {
    AskQuestion {
        kind: "hostkey".to_owned(),
        host: host.to_owned(),
        address: Some("192.0.2.10:22".to_owned()),
        key_type: Some("ssh-ed25519".to_owned()),
        fingerprint: Some("SHA256:test-fingerprint".to_owned()),
        identity_file: None,
    }
}

/// Starts a question on its own thread and hands the id back once the broker
/// holds it, so a test acts on a question that is really open (ask_test.go's
/// `raise`). The stop arm comes back so a test can end the operation.
fn raise(
    broker: &Arc<RemoteAskBroker>,
    operation: &str,
) -> (
    String,
    AskStop,
    std::thread::JoinHandle<Result<AskAnswer, AskFailure>>,
) {
    let stop = AskStop::arm();
    let handle = {
        let broker = broker.clone();
        let stop = stop.clone();
        let operation = operation.to_owned();
        std::thread::spawn(move || broker.ask(&operation, hostkey_question("gpu-box"), &stop))
    };
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        let open = broker.pending(operation);
        if let Some(first) = open.first() {
            return (first.id.clone(), stop, handle);
        }
        assert!(
            Instant::now() < deadline,
            "the question never became visible"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

async fn answer(app: &Router, ask_id: &str, body: Value) -> (StatusCode, Value) {
    window(
        app,
        Method::POST,
        &format!("/asks/{ask_id}/answer"),
        &body.to_string(),
    )
    .await
}

/// The snapshot the route reads is the record: `{epoch, asks}`, the epoch the
/// broker minted at construction, and the asks this launch holds right now.
/// The GET is served without a credential, the way the window's poll reaches
/// it (auth.rs `safe_method`).
#[tokio::test]
async fn the_snapshot_read_carries_the_epoch_and_the_open_questions() {
    let broker = Arc::new(RemoteAskBroker::new().expect("epoch mints"));
    let (app, _home) = surface(broker.clone());

    let (status, body) = window(&app, Method::GET, "/asks", "").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["epoch"], json!(broker.epoch()));
    assert_eq!(body["asks"], json!([]));

    let (id, stop, handle) = raise(&broker, "op-read");
    let (status, body) = window(&app, Method::GET, "/asks?operationId=op-read", "").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["asks"].as_array().map(Vec::len), Some(1));
    assert_eq!(body["asks"][0]["askId"], json!(id));
    assert_eq!(body["asks"][0]["operationId"], json!("op-read"));
    assert_eq!(body["asks"][0]["kind"], json!("hostkey"));
    assert_eq!(body["asks"][0]["host"], json!("gpu-box"));
    assert_eq!(body["asks"][0]["address"], json!("192.0.2.10:22"));
    assert_eq!(body["asks"][0]["keyType"], json!("ssh-ed25519"));
    assert_eq!(
        body["asks"][0]["fingerprint"],
        json!("SHA256:test-fingerprint")
    );
    assert_eq!(body["asks"][0]["epoch"], json!(broker.epoch()));
    assert!(body["asks"][0]["createdAt"].as_str().is_some());

    broker
        .answer(broker.epoch(), "op-read", &id, AskAnswer::default())
        .expect("cleanup answer lands");
    let _ = handle.join();
    let _ = stop;
}

/// The boundary the family rides: the token auth owns both routes (Go `deny`),
/// answering the deliberately generic 401 plain text — no envelope, no mode
/// leak — while the credentialed snapshot and answer carry the family's own
/// refusals.
#[tokio::test]
async fn an_uncredentialed_caller_is_refused_the_auth_401() {
    let broker = Arc::new(RemoteAskBroker::new().expect("epoch mints"));
    let (app, _home) = surface(broker);

    let (status, _headers, bytes) = send(&app, Method::GET, "/asks", "", false).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(bytes, b"Unauthorized\n");

    let (status, _headers, bytes) =
        send(&app, Method::POST, "/asks/ask-x/answer", "{}", false).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(bytes, b"Unauthorized\n");
}

/// An answer aimed at no question names that, rather than inventing a
/// resolution (Go answerAsk's default arm).
#[tokio::test]
async fn an_answer_to_an_unknown_question_says_not_found() {
    let broker = Arc::new(RemoteAskBroker::new().expect("epoch mints"));
    let (app, _home) = surface(broker);

    let (status, body) = answer(
        &app,
        "ask-nothing-like-this",
        json!({"operationId": "op", "answer": {"ok": true}}),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body["code"], json!(ASK_NOT_FOUND));
}

/// An answer written for the run before must not land on whatever this one is
/// asking (Go ask_test.go's TestAnAnswerFromAnEarlierRunIsRefused).
#[tokio::test]
async fn an_answer_from_an_earlier_run_is_refused() {
    let broker = Arc::new(RemoteAskBroker::new().expect("epoch mints"));
    let (app, _home) = surface(broker.clone());
    let (id, _stop, handle) = raise(&broker, "op");

    let (status, body) = answer(
        &app,
        &id,
        json!({"epoch": "someone-elses", "operationId": "op", "answer": {"ok": true}}),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(body["code"], json!(ASK_STALE_EPOCH));

    // The refused answer settled nothing: the question is still open.
    let (status, body) = window(&app, Method::GET, "/asks?operationId=op", "").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["asks"].as_array().map(Vec::len), Some(1));

    broker
        .answer(broker.epoch(), "op", &id, AskAnswer::default())
        .expect("cleanup answer lands");
    let _ = handle.join();
}

/// A POST whose response was lost has to be safe to send again; a different
/// answer is a second opinion and does not land (ask_test.go's
/// TestAnswersAreIdempotentButNotRevisable).
#[tokio::test]
async fn answers_are_idempotent_but_not_revisable() {
    let broker = Arc::new(RemoteAskBroker::new().expect("epoch mints"));
    let (app, _home) = surface(broker.clone());
    let (id, _stop, handle) = raise(&broker, "op");
    let first = json!({"epoch": broker.epoch(), "operationId": "op", "answer": {"ok": true, "text": "the passphrase"}});

    let (status, _) = answer(&app, &id, first.clone()).await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    let (status, _) = answer(&app, &id, first).await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    let (status, body) = answer(
        &app,
        &id,
        json!({"epoch": broker.epoch(), "operationId": "op", "answer": {"ok": false}}),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(body["code"], json!(ASK_ALREADY_RESOLVED));

    let _ = handle.join();
}

/// The operation is what the question belongs to, so when it ends the question
/// goes with it and a late reply is told that (ask_test.go's
/// TestAQuestionEndsWithItsOperation).
#[tokio::test]
async fn a_question_ends_with_its_operation() {
    let broker = Arc::new(RemoteAskBroker::new().expect("epoch mints"));
    let (app, _home) = surface(broker.clone());
    let (id, stop, handle) = raise(&broker, "op");

    stop.trip();
    let deadline = Instant::now() + Duration::from_secs(3);
    while !broker.pending("op").is_empty() {
        assert!(
            Instant::now() < deadline,
            "the question outlived its operation"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    let outcome = handle.join().expect("the ask thread ran");
    assert!(
        matches!(outcome, Err(AskFailure::Cancelled)),
        "got {outcome:?}"
    );

    let (status, body) = answer(
        &app,
        &id,
        json!({"epoch": broker.epoch(), "operationId": "op", "answer": {"ok": true}}),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(body["code"], json!(ASK_CANCELLED));
}

/// Two dials at once are two questions, and a client polling its own must not
/// be shown the other's — answering the wrong host key is the whole hazard
/// (ask_test.go's TestConcurrentOperationsDoNotSeeEachOthersQuestions).
#[tokio::test]
async fn concurrent_operations_do_not_see_each_others_questions() {
    let broker = Arc::new(RemoteAskBroker::new().expect("epoch mints"));
    let (app, _home) = surface(broker.clone());
    let (first, _stop_a, handle_a) = raise(&broker, "op-A");
    let (second, _stop_b, handle_b) = raise(&broker, "op-B");

    let (status, body) = window(&app, Method::GET, "/asks?operationId=op-A", "").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["asks"].as_array().map(Vec::len), Some(1));
    assert_eq!(body["asks"][0]["askId"], json!(first));

    let (status, body) = window(&app, Method::GET, "/asks?operationId=op-B", "").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["asks"][0]["askId"], json!(second));

    let (status, body) = window(&app, Method::GET, "/asks", "").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["asks"].as_array().map(Vec::len), Some(2));

    // An answer aimed at the wrong operation does not land.
    let (status, body) = answer(
        &app,
        &first,
        json!({"epoch": broker.epoch(), "operationId": "op-B", "answer": {"ok": true}}),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body["code"], json!(ASK_NOT_FOUND));

    broker
        .answer(broker.epoch(), "op-A", &first, AskAnswer::default())
        .expect("cleanup answer lands");
    broker
        .answer(broker.epoch(), "op-B", &second, AskAnswer::default())
        .expect("cleanup answer lands");
    let _ = handle_a.join();
    let _ = handle_b.join();
}

/// A wrong method answers the typed 405 the loopback contract freezes, the way
/// every mounted family does.
#[tokio::test]
async fn a_wrong_method_answers_the_typed_405() {
    let broker = Arc::new(RemoteAskBroker::new().expect("epoch mints"));
    let (app, _home) = surface(broker);

    let (status, body) = window(&app, Method::POST, "/asks", "{}").await;
    assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED);
    assert_eq!(body["code"], json!(METHOD_NOT_ALLOWED));

    let (status, body) = window(&app, Method::GET, "/asks/ask-nothing/answer", "").await;
    assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED);
    assert_eq!(body["code"], json!(METHOD_NOT_ALLOWED));
}

/// The decode answers Go `badBody`: a body past the 64 KiB the route bounds is
/// refused, whatever Content-Length claimed.
#[tokio::test]
async fn a_body_past_the_limit_is_refused_bad_body() {
    let broker = Arc::new(RemoteAskBroker::new().expect("epoch mints"));
    let (app, _home) = surface(broker.clone());
    let (id, _stop, handle) = raise(&broker, "op");

    let oversized = format!(
        "{{\"epoch\":\"{}\",\"operationId\":\"op\",\"answer\":{{\"ok\":true,\"text\":\"{}\"}}}}",
        broker.epoch(),
        "x".repeat(64 * 1024 + 16),
    );
    let (status, body) = answer(
        &app,
        &id,
        serde_json::from_str(&oversized).unwrap_or(Value::Null),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["code"], json!(BAD_BODY));

    broker
        .answer(broker.epoch(), "op", &id, AskAnswer::default())
        .expect("cleanup answer lands");
    let _ = handle.join();
}
