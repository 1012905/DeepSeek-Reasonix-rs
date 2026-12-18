//! Probe route tests. The outbound seam is injected as a fake transport, so no
//! test opens a live network connection.

use std::sync::Arc;

use axum::body::Body;
use axum::http::header::{CONTENT_TYPE, COOKIE};
use axum::http::{Method, StatusCode};
use reasonix_session::hub::{Hub, HubPaths};
use tower::ServiceExt as _;

use super::*;
use crate::router::{RouterConfig, build_router};

type Responder =
    Arc<dyn Fn(&str, &AuthMode) -> Result<TransportResponse, TransportFail> + Send + Sync>;

#[derive(Clone)]
struct FakeTx {
    responder: Responder,
}

impl ProbeTransport for FakeTx {
    async fn get(
        &self,
        url: &str,
        auth: &AuthMode,
        _key: &str,
    ) -> Result<TransportResponse, TransportFail> {
        (self.responder)(url, auth)
    }
}

fn listing_body(models: &[&str]) -> String {
    let rows: Vec<String> = models
        .iter()
        .map(|m| format!(r#"{{"id":"{m}"}}"#))
        .collect();
    format!(r#"{{"data":[{}]}}"#, rows.join(","))
}

fn fake_tx(
    responder: impl Fn(&str, &AuthMode) -> Result<TransportResponse, TransportFail>
    + Send
    + Sync
    + 'static,
) -> FakeTx {
    FakeTx {
        responder: Arc::new(responder),
    }
}

fn ok_listing(models: &[&str]) -> FakeTx {
    let body = listing_body(models);
    fake_tx(move |_url, _auth| {
        Ok(TransportResponse {
            status: 200,
            body: body.clone(),
            location: None,
        })
    })
}

#[tokio::test]
async fn openai_listing_filters_non_chat_models_and_reports_openai_family() {
    let body = listing_body(&["gpt-4o", "deepseek-chat", "text-embedding-3"]);
    let tx = fake_tx(move |_url, auth| match auth {
        AuthMode::Auto => Ok(TransportResponse {
            status: 200,
            body: body.clone(),
            location: None,
        }),
        _ => Ok(TransportResponse {
            status: 404,
            body: String::new(),
            location: None,
        }),
    });
    let probe = probe_endpoint(&tx, "https://api.example.com", "sk-test-12345")
        .await
        .expect("openai listing answers");

    assert_eq!(probe.kind, "openai");
    assert_eq!(probe.models, vec!["deepseek-chat", "gpt-4o"]);
    assert_eq!(probe.default, "deepseek-chat");
    assert_eq!(probe.kinds, vec!["openai", "responses"]);
    assert!(!probe.auth_header);
    assert!(!probe.ambiguous);
    assert!(!probe.no_proxy);
    assert_eq!(probe.vision, vec!["gpt-4o"]);
    assert_eq!(probe.base_url, "https://api.example.com");
}

#[tokio::test]
async fn an_all_claude_listing_is_read_as_anthropic_and_ambiguous() {
    let tx = ok_listing(&["claude-3-haiku", "claude-3-sonnet"]);
    let probe = probe_endpoint(&tx, "https://relay.example.com", "")
        .await
        .expect("anthropic listing answers");

    assert_eq!(probe.kind, "anthropic");
    assert_eq!(probe.models, vec!["claude-3-haiku", "claude-3-sonnet"]);
    // Every shape answered, so the guess is presented as a guess.
    assert!(probe.ambiguous);
    // The first anthropic shape authenticates with x-api-key.
    assert!(!probe.auth_header);
}

#[tokio::test]
async fn an_embedding_only_gateway_is_no_chat_models() {
    let tx = ok_listing(&["text-embedding-3", "bge-reranker-v2"]);
    let err = probe_endpoint(&tx, "https://embed.example.com", "")
        .await
        .expect_err("no chat models");

    assert_eq!(err.reason, ProbeReason::NoChatModels);
    assert_eq!(err.params["count"], 2);
}

#[tokio::test]
async fn statuses_map_to_typed_findings_without_message_matching() {
    let cases: &[(u16, ProbeReason)] = &[
        (401, ProbeReason::Unauthorized),
        (403, ProbeReason::Unauthorized),
        (402, ProbeReason::PaymentRequired),
        (429, ProbeReason::RateLimited),
        (404, ProbeReason::PathNotFound),
        (405, ProbeReason::PathNotFound),
        (500, ProbeReason::UpstreamError),
        (502, ProbeReason::UpstreamError),
    ];
    for &(status, reason) in cases {
        let tx = fake_tx(move |_url, _auth| {
            Ok(TransportResponse {
                status,
                body: "refused".to_owned(),
                location: None,
            })
        });
        let err = probe_endpoint(&tx, "https://api.example.com", "")
            .await
            .expect_err("endpoint refuses");
        assert_eq!(err.reason, reason, "status {status}");
    }
}

#[tokio::test]
async fn a_transport_io_failure_is_unreachable() {
    let tx = fake_tx(|_url, _auth| Err(TransportFail::Io("connection refused".to_owned())));
    let err = probe_endpoint(&tx, "https://api.example.com", "")
        .await
        .expect_err("dial fails");
    assert_eq!(err.reason, ProbeReason::Unreachable);
}

#[tokio::test]
async fn a_redirect_is_refused() {
    let tx = fake_tx(|_url, _auth| {
        Ok(TransportResponse {
            status: 302,
            body: String::new(),
            location: Some("https://other.example.com".to_owned()),
        })
    });
    let err = probe_endpoint(&tx, "https://api.example.com", "")
        .await
        .expect_err("redirect refused");
    assert_eq!(err.reason, ProbeReason::RedirectRefused);
    assert_eq!(err.params["target"], "https://other.example.com");
}

#[tokio::test]
async fn the_draft_key_never_reaches_a_failure_body() {
    let key = "sk-secret-987654321";
    let failure = classify_status(401, format!("endpoint said: invalid key {key}"));
    let response = fail_response(failure, key);
    let body = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .expect("response body");
    let text = String::from_utf8_lossy(&body);
    assert!(!text.contains(key), "key leaked into refusal: {text}");
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["code"], "provider.probe.unauthorized");
}

#[tokio::test]
async fn empty_address_is_a_typed_400() {
    let router = test_router();
    let request = probe_request(r#"{"baseUrl":"   ","apiKey":""}"#);
    let response = router.oneshot(request).await.expect("router call");
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let body = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["code"], "provider.probe.address_missing");
}

#[tokio::test]
async fn an_unknown_body_field_is_a_bad_body_400() {
    let router = test_router();
    let request = probe_request(r#"{"baseUrl":"https://x.example","extra":1}"#);
    let response = router.oneshot(request).await.expect("router call");
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let body = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["code"], crate::refuse::BAD_BODY);
}

#[tokio::test]
async fn a_get_on_probe_is_the_typed_405() {
    let router = test_router();
    let request = axum::extract::Request::builder()
        .method(Method::GET)
        .uri("/providers/probe")
        .body(Body::empty())
        .unwrap();
    let response = router.oneshot(request).await.expect("router call");
    assert_eq!(response.status(), StatusCode::METHOD_NOT_ALLOWED);
}

#[test]
fn url_candidates_follow_the_openai_then_version_shape() {
    assert_eq!(
        fetch_url_candidates("https://api.example.com"),
        vec![
            "https://api.example.com/models",
            "https://api.example.com/v1/models",
        ]
    );
    assert_eq!(
        fetch_url_candidates("https://api.example.com/v1"),
        vec!["https://api.example.com/v1/models"]
    );
    assert_eq!(
        fetch_url_candidates("https://api.example.com/api/anthropic"),
        vec![
            "https://api.example.com/api/anthropic/models",
            "https://api.example.com/api/anthropic/v1/models",
            "https://api.example.com/models",
            "https://api.example.com/v1/models",
        ]
    );
}

#[test]
fn chat_filter_drops_specialised_model_ids() {
    assert!(is_likely_chat_model("deepseek-chat"));
    assert!(is_likely_chat_model("gpt-4o"));
    assert!(!is_likely_chat_model("text-embedding-3-large"));
    assert!(!is_likely_chat_model("bge-reranker-v2"));
    assert!(!is_likely_chat_model("whisper-1"));
    assert!(!is_likely_chat_model("tts-1"));
}

#[test]
fn vision_heuristic_reads_image_taking_names_only() {
    assert!(is_likely_vision_model("gpt-4o-mini"));
    assert!(is_likely_vision_model("qwen-vl-max"));
    assert!(is_likely_vision_model("model-omni"));
    assert!(!is_likely_vision_model("deepseek-chat"));
    assert!(!is_likely_vision_model("audio-whisper"));
}

#[test]
fn v1_only_listing_resolves_the_chat_base() {
    assert_eq!(
        resolve_chat_base(
            "https://api.example.com",
            "https://api.example.com/v1/models"
        ),
        "https://api.example.com/v1"
    );
    assert_eq!(
        resolve_chat_base("https://api.example.com", "https://api.example.com/models"),
        "https://api.example.com"
    );
}

fn test_router() -> axum::Router {
    let tmp = crate::test_support::tempdir();
    build_router(
        Arc::new(Hub::new(HubPaths {
            state_root: tmp.path().to_path_buf(),
        })),
        RouterConfig {
            token: "tkn".to_owned(),
            // Go's probe tests call `AllowProviderEdit` for the same reason:
            // the surface under test sits behind the host grant.
            grants: crate::host_grants::HostGrants::NONE.allow_provider_edit(),
            ..RouterConfig::default()
        },
    )
}

fn probe_request(body: &str) -> axum::extract::Request<Body> {
    axum::extract::Request::builder()
        .method(Method::POST)
        .uri("/providers/probe")
        .header(CONTENT_TYPE, "application/json")
        .header(COOKIE, format!("{}=tkn", crate::gate::TOKEN_COOKIE))
        .body(Body::from(body.to_owned()))
        .unwrap()
}
