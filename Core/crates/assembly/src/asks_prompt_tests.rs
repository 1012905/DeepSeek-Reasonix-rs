//! The ask-backed host-key prompt at its final boundary (Go ask_test.go's
//! "AnsweringAQuestionLetsTheDialFinishAndThePaneOpen" minus the SSH): an
//! unknown key raised through the assembly adapter appears in the mounted
//! `GET /asks` body, and `POST /asks/{id}/answer` is what unblocks the verify
//! the dial stopped for and lands the accepted key in the managed file.

use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::extract::Request;
use axum::http::header::{CONTENT_TYPE, COOKIE};
use axum::http::{Method, StatusCode};
use reasonix_remote::knownhosts::{HostKeyPolicy, SshKeyData};
use reasonix_serve::asks::RemoteAskBroker;
use reasonix_serve::boot::reasonix_config::RootEnv;
use reasonix_serve::router::{RouterConfig, build_router_with_token_mode};
use reasonix_session::hub::{Hub, HubPaths};
use serde_json::{Value, json};
use tempfile::TempDir;
use tower::ServiceExt as _;

use crate::remote_dial::AskKeyPrompt;

#[tokio::test]
async fn answering_a_host_key_question_unblocks_the_verify_and_records_the_key() {
    let home = TempDir::new().expect("test home");
    let managed = home.path().join("managed_known_hosts");
    let empty_system = home.path().join("known_hosts");
    std::fs::write(&empty_system, b"").expect("empty system file");

    let broker = Arc::new(RemoteAskBroker::new().expect("epoch mints"));
    let prompt = Arc::new(AskKeyPrompt::new(broker.clone()));
    prompt.note_operation("op-the-client-named");
    let policy = HostKeyPolicy::new()
        .with_system_known_hosts(vec![empty_system])
        .with_managed_path(Some(managed.clone()))
        .with_prompt(prompt);
    let callback = policy.callback("box.example").expect("policy loads");

    let state_root = home.path().join("hub");
    std::fs::create_dir_all(&state_root).expect("hub state root");
    let app = build_router_with_token_mode(
        Arc::new(Hub::new(HubPaths { state_root })),
        RouterConfig {
            token: "tkn".to_owned(),
            config_binding: Some(RootEnv::for_home(&home.path().to_string_lossy())),
            asks: Some(broker.clone()),
            ..RouterConfig::default()
        },
        true,
    );

    // The dial's host-key gate parks in the ask until a person answers it, so
    // it runs on its own thread the way the handshake does.
    let verify = {
        let callback = callback;
        let key = synthetic_key();
        std::thread::spawn(move || callback.verify("box.example", "192.0.2.10:22", &key))
    };

    let ask = wait_for_ask(&app, broker.epoch()).await;
    assert_eq!(ask["kind"], json!("hostkey"));
    assert_eq!(ask["host"], json!("box.example"));
    assert_eq!(ask["operationId"], json!("op-the-client-named"));
    assert_eq!(ask["keyType"], json!("ssh-ed25519"));
    assert_eq!(ask["epoch"], json!(broker.epoch()));
    let ask_id = ask["askId"]
        .as_str()
        .expect("the ask carries its id")
        .to_owned();

    // The answer the shell sends (hub.ts answerRemote's exact body shape).
    let reply = json!({
        "epoch": broker.epoch(),
        "operationId": "op-the-client-named",
        "answer": {"ok": true},
    });
    let request = axum::extract::Request::builder()
        .method(Method::POST)
        .uri(format!("/asks/{ask_id}/answer"))
        .header(CONTENT_TYPE, "application/json")
        .header(COOKIE, "reasonix_token=tkn")
        .body(Body::from(reply.to_string()))
        .expect("static request");
    let response = app.clone().oneshot(request).await.expect("router call");
    assert_eq!(response.status(), StatusCode::NO_CONTENT);

    // The answer is what unblocked the dial's verify, and acceptance recorded
    // the key the known_hosts read side now trusts.
    let verdict = verify.join().expect("the verify thread ran");
    assert!(verdict.is_ok(), "the dial never unblocked: {verdict:?}");
    let recorded = std::fs::read_to_string(&managed).expect("managed file reads");
    assert!(
        recorded.contains("box.example") && recorded.contains("ssh-ed25519"),
        "the accepted key never reached the managed file: {recorded:?}"
    );
}

/// Polls the mounted snapshot until the question is really open (ask_test.go's
/// `raise`), and returns it.
async fn wait_for_ask(app: &axum::Router, epoch: &str) -> Value {
    for _ in 0..150 {
        let request = Request::builder()
            .method(Method::GET)
            .uri("/asks")
            .header(COOKIE, "reasonix_token=tkn")
            .body(Body::empty())
            .expect("static request");
        let response = app.clone().oneshot(request).await.expect("router call");
        assert_eq!(response.status(), StatusCode::OK);
        let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
            .await
            .expect("body reads");
        let body: Value = serde_json::from_slice(&bytes).expect("the snapshot decodes");
        assert_eq!(body["epoch"], json!(epoch));
        if let Some(first) = body["asks"].as_array().and_then(|asks| asks.first()) {
            return first.clone();
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("the question never became visible on the mounted snapshot");
}

/// A synthetic wire-format public key (knownhosts.rs tests' shape): the
/// algorithm name and a fixed 32 bytes wrapped in SSH string fields.
fn synthetic_key() -> SshKeyData {
    let name = b"ssh-ed25519";
    let raw = [0x42u8; 32];
    let mut blob = Vec::with_capacity(4 + name.len() + 4 + raw.len());
    blob.extend_from_slice(&(name.len() as u32).to_be_bytes());
    blob.extend_from_slice(name);
    blob.extend_from_slice(&(raw.len() as u32).to_be_bytes());
    blob.extend_from_slice(&raw);
    SshKeyData {
        algorithm: "ssh-ed25519".to_owned(),
        blob,
    }
}
