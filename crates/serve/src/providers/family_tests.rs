use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::http::{Method, StatusCode};
use axum::response::Response;
use reasonix_session::hub::{Hub, HubPaths};

use crate::router::{RouterConfig, build_router};
use crate::test_support::tempdir;

fn router() -> Router {
    let tmp = tempdir();
    build_router(
        Arc::new(Hub::new(HubPaths {
            state_root: tmp.path().to_path_buf(),
        })),
        RouterConfig {
            token: "tkn".to_owned(),
            ..RouterConfig::default()
        },
    )
}

fn request(method: Method, path: &str) -> axum::extract::Request<Body> {
    let is_post = method == Method::POST;
    let mut builder = axum::extract::Request::builder()
        .method(method)
        .uri(path)
        .header(
            axum::http::header::COOKIE,
            format!("{}=tkn", crate::gate::TOKEN_COOKIE),
        );
    if is_post {
        // The CSRF guard refuses a POST that is not application/json before
        // the router ever sees it.
        builder = builder.header(axum::http::header::CONTENT_TYPE, "application/json");
    }
    let body = if is_post {
        Body::from("{}")
    } else {
        Body::empty()
    };
    builder.body(body).unwrap()
}

async fn oneshot(router: Router, request: axum::extract::Request<Body>) -> Response {
    use tower::ServiceExt as _;
    router.oneshot(request).await.expect("router call")
}

async fn json_of(response: Response) -> (StatusCode, serde_json::Value) {
    let status = response.status();
    let body = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .unwrap();
    let json = serde_json::from_slice(&body)
        .unwrap_or_else(|e| panic!("non-JSON body for status {status}: {e}; body {body:?}"));
    (status, json)
}

#[tokio::test]
async fn protocols_answers_the_wire_catalog() {
    let (status, json) =
        json_of(oneshot(router(), request(Method::GET, "/providers/protocols")).await).await;
    assert_eq!(status, StatusCode::OK);
    let kinds: Vec<String> = json
        .as_array()
        .expect("the protocol catalog is an array")
        .iter()
        .map(|entry| entry["kind"].as_str().unwrap_or_default().to_owned())
        .collect();
    assert!(kinds.contains(&"openai".to_owned()), "kinds = {kinds:?}");
    assert!(kinds.contains(&"anthropic".to_owned()), "kinds = {kinds:?}");
}

#[tokio::test]
async fn the_source_list_answers_an_array() {
    let (status, json) = json_of(oneshot(router(), request(Method::GET, "/providers")).await).await;
    assert_eq!(status, StatusCode::OK);
    assert!(json.is_array(), "the source list is an array: {json}");
}

#[tokio::test]
async fn a_wrong_method_on_the_catalog_answers_the_typed_405() {
    let (status, json) =
        json_of(oneshot(router(), request(Method::POST, "/providers/protocols")).await).await;
    assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED);
    assert_eq!(json["code"], crate::refuse::METHOD_NOT_ALLOWED);
}
