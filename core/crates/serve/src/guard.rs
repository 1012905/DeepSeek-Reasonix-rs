//! Kernel-side data-guard status for the desktop shell: the schema verdict the
//! page renders as a read-only notice. The verdict is read from the router's
//! data root at request time, so a newer-build configuration shows the notice
//! without the hub state carrying a snapshot of it.

use axum::extract::State;
use axum::response::Response;
use reasonix_config::RootEnv;
use serde::Serialize;

/// What the `/guard` endpoint reports for the active data root.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct GuardStatus {
    /// Whether every write to this data root must be refused.
    pub read_only: bool,
    /// Schema version the on-disk data declares, when read-only.
    pub found: Option<i64>,
    /// Highest schema version this build supports.
    pub supported: Option<i64>,
    /// File the version was read from, for diagnostics.
    pub source: Option<String>,
    /// User-readable explanation, shown verbatim in the notice.
    pub message: Option<String>,
}

impl GuardStatus {
    /// Assesses one data root against the supported schema version. The
    /// binding is the router's, so a stated home is the one the notice names.
    pub fn assess(binding: &RootEnv) -> Self {
        match reasonix_config::assess_schema(binding) {
            reasonix_config::SchemaVerdict::Compatible => Self {
                read_only: false,
                found: None,
                supported: None,
                source: None,
                message: None,
            },
            reasonix_config::SchemaVerdict::ReadOnly(reason) => Self {
                read_only: true,
                found: Some(reason.found),
                supported: Some(reason.supported),
                source: Some(reason.source.clone()),
                message: Some(reason.message()),
            },
        }
    }
}

/// `GET /guard`: the guard verdict for the router's data root.
pub(crate) async fn get_guard(State(state): State<crate::router::RouterState>) -> Response {
    crate::router::write_json(&GuardStatus::assess(&state.config_binding))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::tempdir;
    use axum::body::Body;
    use axum::extract::Request;
    use axum::http::{HeaderMap, HeaderValue, Method, StatusCode};
    use reasonix_config::FRESH_CONFIG_VERSION;
    use reasonix_session::hub::{Hub, HubPaths};
    use serde_json::Value;
    use tower::ServiceExt as _;

    /// A home whose `config.toml` declares `version`, plus the binding that
    /// reads it. `None` version leaves the file absent.
    fn root(version: Option<i64>) -> (RootEnv, tempfile::TempDir) {
        let home = tempdir();
        let binding = RootEnv::for_home(&home.path().to_string_lossy());
        if let Some(version) = version {
            std::fs::write(
                binding.user_config_path(),
                format!("config_version = {version}\n"),
            )
            .expect("write the config");
        }
        (binding, home)
    }

    /// The production router over a hub state root in a temp dir; the temp dir
    /// is returned so the caller keeps it alive. `token` is the launch token the
    /// gates in front of the route table demand of a mutation.
    fn app(binding: RootEnv, token: &str) -> (axum::Router, tempfile::TempDir) {
        let state_root = tempdir();
        let app = crate::router::build_router(
            std::sync::Arc::new(Hub::new(HubPaths {
                state_root: state_root.path().to_path_buf(),
            })),
            crate::router::RouterConfig {
                config_binding: Some(binding),
                token: token.to_owned(),
                ..crate::router::RouterConfig::default()
            },
        );
        (app, state_root)
    }

    fn request(method: Method, path: &str) -> Request {
        Request::builder()
            .method(method)
            .uri(path)
            .body(Body::empty())
            .expect("static request")
    }

    /// A mutation as the shell sends one: the JSON body type the csrf gate
    /// wants, and the launch-token cookie the mutation gate wants.
    fn post(path: &str, json_body: bool, token: Option<&str>) -> Request {
        let mut builder = Request::builder().method(Method::POST).uri(path);
        if json_body {
            builder = builder.header(axum::http::header::CONTENT_TYPE, "application/json");
        }
        if let Some(token) = token {
            builder = builder.header(
                axum::http::header::COOKIE,
                format!("{}={token}", crate::gate::TOKEN_COOKIE),
            );
        }
        builder.body(Body::empty()).expect("static request")
    }

    async fn drive(app: &axum::Router, request: Request) -> (StatusCode, HeaderMap, Vec<u8>) {
        let response = app.clone().oneshot(request).await.expect("router call");
        let status = response.status();
        let headers = response.headers().clone();
        let body = axum::body::to_bytes(response.into_body(), 1 << 20)
            .await
            .expect("body reads");
        (status, headers, body.to_vec())
    }

    fn json_of(raw: &[u8]) -> Value {
        serde_json::from_slice(raw).unwrap_or_else(|err| panic!("guard body {raw:?}: {err}"))
    }

    #[test]
    fn a_root_with_no_written_schema_assesses_writable() {
        let (binding, _keep) = root(None);
        let status = GuardStatus::assess(&binding);
        assert_eq!(
            status,
            GuardStatus {
                read_only: false,
                found: None,
                supported: None,
                source: None,
                message: None,
            },
            "the compatible arm carries no reason"
        );
    }

    #[test]
    fn the_schema_this_build_writes_stays_writable() {
        let (binding, _keep) = root(Some(FRESH_CONFIG_VERSION));
        assert!(!GuardStatus::assess(&binding).read_only);
    }

    #[test]
    fn a_newer_schema_assesses_read_only_with_the_file_that_said_so() {
        let found = FRESH_CONFIG_VERSION + 7;
        let (binding, _keep) = root(Some(found));
        let status = GuardStatus::assess(&binding);

        assert!(status.read_only, "a newer schema is read-only: {status:?}");
        assert_eq!(status.found, Some(found));
        assert_eq!(status.supported, Some(FRESH_CONFIG_VERSION));
        assert_eq!(
            status.source.as_deref(),
            Some(binding.user_config_path().to_string_lossy().as_ref()),
            "the notice names the file the version was read from"
        );
        let message = status
            .message
            .expect("a read-only verdict sentences itself");
        assert!(
            message.contains(&found.to_string())
                && message.contains(&FRESH_CONFIG_VERSION.to_string()),
            "the message states both versions: {message}"
        );
    }

    #[tokio::test]
    async fn the_route_reports_the_root_the_router_carries() {
        let found = FRESH_CONFIG_VERSION + 3;
        let (binding, _keep) = root(Some(found));
        let (app, _state) = app(binding.clone(), "");

        let (status, headers, raw) = drive(&app, request(Method::GET, "/guard")).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            headers.get(axum::http::header::CONTENT_TYPE),
            Some(&HeaderValue::from_static("application/json"))
        );
        assert!(raw.ends_with(b"\n"), "the encoder's trailing newline");

        let json = json_of(&raw);
        assert_eq!(json["read_only"], true, "{json}");
        assert_eq!(json["found"], found, "the route read the stated home");
        assert_eq!(json["supported"], FRESH_CONFIG_VERSION);
        assert_eq!(
            json["source"],
            binding.user_config_path().to_string_lossy().as_ref(),
            "the answer is the router's binding, not the process one"
        );
        let message = json["message"]
            .as_str()
            .expect("a read-only notice sentences");
        assert!(
            message.contains(&found.to_string())
                && message.contains(&FRESH_CONFIG_VERSION.to_string()),
            "the route's message states both versions: {message}"
        );
    }

    #[tokio::test]
    async fn a_writable_root_routes_without_a_reason() {
        let (binding, _keep) = root(None);
        let (app, _state) = app(binding, "");

        let (status, _, raw) = drive(&app, request(Method::GET, "/guard")).await;
        assert_eq!(status, StatusCode::OK);
        let json = json_of(&raw);
        assert_eq!(json["read_only"], false, "{json}");
        for field in ["found", "supported", "source", "message"] {
            assert!(
                json[field].is_null(),
                "no reason on a writable root: {json}"
            );
        }
    }

    #[tokio::test]
    async fn the_route_refuses_a_wrong_method_with_the_envelope() {
        let (binding, _keep) = root(None);
        let (app, _state) = app(binding, "tkn");

        // A mutation meets the gates before it meets the mount, and each answers
        // with its own identity: the body type, then the credential. Only past
        // both is it /guard that replies, saying it is a GET route.
        for (request, want, code) in [
            (
                post("/guard", false, None),
                StatusCode::UNSUPPORTED_MEDIA_TYPE,
                crate::refuse::BAD_CONTENT_TYPE,
            ),
            (
                post("/guard", true, None),
                StatusCode::FORBIDDEN,
                crate::refuse::AUTH_LAUNCH_TOKEN_REQUIRED,
            ),
            (
                post("/guard", true, Some("tkn")),
                StatusCode::METHOD_NOT_ALLOWED,
                crate::refuse::METHOD_NOT_ALLOWED,
            ),
        ] {
            let (status, _, raw) = drive(&app, request).await;
            let json = json_of(&raw);
            assert_eq!(status, want, "{json}");
            assert_eq!(json["code"], code, "{json}");
            assert!(
                json["error"]
                    .as_str()
                    .is_some_and(|error| !error.is_empty()),
                "a refusal sentences itself: {json}"
            );
        }
    }
}
