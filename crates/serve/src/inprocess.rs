//! The in-process transport (Go `inprocess.go`): a same-process frontend
//! reaches the hub with no listener, so there is nothing on the machine or the
//! network to authenticate against. The mark it leaves is a request extension,
//! which no header can forge, and it is what admits the unconfined `!` shell.

use axum::Router;
use axum::body::Body;
use axum::extract::Request;
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode};
use axum::response::Response;
use tower::ServiceExt as _;

/// Marks a request that arrived through [`InProcessClient`] (Go
/// `inProcessKey`). Only this transport sets it.
#[derive(Debug, Clone, Copy)]
pub struct InProcess;

/// Go `fromInProcess`.
pub fn from_in_process(request: &Request) -> bool {
    request.extensions().get::<InProcess>().is_some()
}

/// Go `Hub.InProcessClient`: the hub's own handler reached without a socket.
/// Responses stream as the handler writes them, so `/events` works through it.
#[derive(Clone)]
pub struct InProcessClient {
    router: Router,
}

impl InProcessClient {
    pub fn new(router: Router) -> Self {
        Self { router }
    }

    /// One request through the hub, marked before it is dispatched.
    pub async fn call(&self, mut request: Request<Body>) -> Response {
        request.extensions_mut().insert(InProcess);
        if !request.headers().contains_key(axum::http::header::HOST) {
            // A transport always carries one; the hub reads Host for its
            // guards, so the in-process shape states the kernel's own.
            if let Ok(value) = HeaderValue::from_str("localhost") {
                request
                    .headers_mut()
                    .insert(axum::http::header::HOST, value);
            }
        }
        self.router
            .clone()
            .oneshot(request)
            .await
            .ok()
            .unwrap_or_else(|| {
                Response::builder()
                    .status(StatusCode::INTERNAL_SERVER_ERROR)
                    .body(Body::from("Internal Server Error\n"))
                    .expect("static response cannot fail to build")
            })
    }

    /// The shape a host actually calls: method, path, headers, body.
    pub async fn request(
        &self,
        method: Method,
        path: &str,
        headers: HeaderMap,
        body: Body,
    ) -> Response {
        let mut builder = Request::builder().method(method).uri(path);
        for (name, value) in headers {
            if let Some(name) = name {
                builder = builder.header(name, value);
            }
        }
        let request = builder
            .body(body)
            .expect("a caller-built method and path parse");
        self.call(request).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::AuthGate;
    use crate::router::{RouterConfig, build_router_with_auth};
    use crate::test_support::tempdir;
    use axum::http::HeaderValue;
    use reasonix_session::hub::HubPaths;
    use std::sync::Arc;

    fn hub_router() -> Router {
        let tmp = tempdir();
        build_router_with_auth(
            Arc::new(reasonix_session::hub::Hub::new(HubPaths {
                state_root: tmp.path().to_path_buf(),
            })),
            RouterConfig::default(),
            Arc::new(AuthGate::token_mode("tkn").expect("a configured token is usable")),
        )
    }

    async fn read_body(response: Response) -> (StatusCode, String) {
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
            .await
            .unwrap();
        (status, String::from_utf8_lossy(&bytes).into_owned())
    }

    #[tokio::test]
    async fn the_client_reaches_the_hub_without_a_listener() {
        let client = InProcessClient::new(hub_router());
        let response = client
            .request(Method::GET, "/runtimes", HeaderMap::new(), Body::empty())
            .await;
        let (status, body) = read_body(response).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        assert_eq!(body, "Unauthorized\n", "the mark is not a credential");
    }

    #[tokio::test]
    async fn an_in_process_request_carries_the_mark_the_gate_reads() {
        let client = InProcessClient::new(hub_router());
        // Token mode still decides: the mark is not a credential, it is the
        // transport's identity (Go's gate checks the mode first).
        let mut headers = HeaderMap::new();
        headers.insert(
            axum::http::header::COOKIE,
            HeaderValue::from_static("reasonix_token=tkn"),
        );
        let response = client
            .request(Method::GET, "/runtimes", headers, Body::empty())
            .await;
        let (status, body) = read_body(response).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body, "[]\n");
    }

    #[tokio::test]
    async fn the_mark_is_not_a_header_a_socket_client_can_send() {
        // Nothing a request line carries produces the mark: a header claiming
        // it changes what the handler sees, and a header is not the extension.
        let router = hub_router();
        let request = Request::builder()
            .method(Method::GET)
            .uri("/runtimes")
            .header("x-reasonix-transport", "inprocess")
            .header(axum::http::header::COOKIE, "reasonix_token=tkn")
            .body(Body::empty())
            .unwrap();
        assert!(!from_in_process(&request));
        let response = router.oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
    }

    #[test]
    fn the_mark_reads_back_off_the_request() {
        let mut request = Request::builder()
            .method(Method::GET)
            .uri("/")
            .body(Body::empty())
            .unwrap();
        assert!(!from_in_process(&request));
        request.extensions_mut().insert(InProcess);
        assert!(from_in_process(&request));
    }
}
