//! The machine-settings face the desktop's settings port talks to
//! (Go `hub.go:551-552` → `hub_settings.go`).
//!
//! It lives inside the hub's own middleware stack, so the loopback gate, the
//! auth modes, the CSRF and mutation gates and the device reach judgement all
//! still apply. The prefix is stripped and one machine mux answers.
//!
//! The Go face refuses everything while no local runtime is open. This build
//! answers the families that need no session — the model sources, the setup
//! gate, the appearance, and the machine routes in [`crate::machine_settings`]
//! — because the window's settings port falls back to this prefix on a cold
//! start, and a 503 there is a shell that cannot add a model. Everything that
//! genuinely belongs to a running session keeps the typed refusal.

use axum::Router;
use axum::extract::{Request, State};
use axum::http::{StatusCode, Uri};
use axum::response::Response;
use axum::routing::any;

use reasonix_session::model::{RuntimeId, RuntimeSummary};

use crate::refuse::{self, LOCAL_RUNTIME_REQUIRED, Reason, refuse_response};
use crate::router::RouterState;

const PREFIX: &str = "/host/settings";
const PINNED_PREFIX: &str = "runtime/";

pub(crate) fn machine_routes() -> Router<RouterState> {
    Router::new().route("/host/settings/{*rest}", any(dispatch))
}

/// The pinned runtime id and the route the machine mux is asked for. One
/// registration answers both shapes: a catch-all beside a static sibling at
/// the same depth is a router conflict, so the id is read off the tail.
fn split(path: &str) -> (Option<String>, String) {
    let tail = path.strip_prefix(PREFIX).unwrap_or(path);
    let tail = tail.strip_prefix('/').unwrap_or(tail);
    let Some(after) = tail.strip_prefix(PINNED_PREFIX) else {
        return (None, format!("/{tail}"));
    };
    match after.split_once('/') {
        Some((id, rest)) => (Some(id.to_owned()), format!("/{rest}")),
        None => (Some(after.to_owned()), "/".to_owned()),
    }
}

/// The route the machine mux is asked for, so a guard mounted over the whole
/// router judges the pane's own path, not the prefix spelling it rode in on.
pub(crate) fn without_settings_prefix(path: &str) -> String {
    split(path).1
}

/// A remote pane never owns this machine's settings (hub_settings.go).
pub(crate) fn is_local(runtime: &RuntimeSummary) -> bool {
    runtime.host.trim().is_empty()
}

async fn dispatch(State(state): State<RouterState>, request: Request) -> Response {
    let (pinned, rest) = split(request.uri().path());
    // The stack judged `/host/settings/...`, which is in neither reach table;
    // the route this names is judged here or a paired device would reach the
    // window's own through the prefix.
    if !crate::reach::host_reach(&request)
        && (crate::reach::host_only_route(request.method(), &rest)
            || crate::reach::window_route(request.method(), &rest))
    {
        return crate::reach::device_host_only();
    }

    let runtimes = state.hub.runtimes();
    let runtime = match pinned.as_deref() {
        Some(id) => {
            let Some(found) = runtimes.iter().find(|runtime| runtime.id == id) else {
                return refuse::not_found("runtime", id);
            };
            is_local(found).then(|| found.clone())
        }
        None => runtimes.iter().find(|runtime| is_local(runtime)).cloned(),
    };

    let (mut parts, body) = request.into_parts();
    let path_and_query = match parts.uri.query() {
        Some(query) => format!("{rest}?{query}"),
        None => rest,
    };
    let mut uri = parts.uri.into_parts();
    uri.path_and_query = Some(path_and_query.parse().expect("a stripped path re-parses"));
    parts.uri = Uri::from_parts(uri).expect("a stripped path re-parses");
    // The session-state panes write the runtime's turn group, and the machine
    // mux carries the local runtime's own — the pinned one a remote pane can
    // never own (hub_settings.go machineSettings).
    let write_side = match runtime
        .as_ref()
        .map(|rt| state.hub.turn_controller(RuntimeId(rt.id.clone())))
    {
        Some(Some(ctrl)) => crate::settings_panes::SessionWriteSide::Kernel(ctrl),
        Some(None) => crate::settings_panes::SessionWriteSide::Adopted,
        None => crate::settings_panes::SessionWriteSide::NoRuntime,
    };
    parts.extensions.insert(write_side);
    crate::router::serve_mounted(
        machine_mux(&state, runtime.as_ref()),
        Request::from_parts(parts, body),
    )
    .await
}

fn machine_mux(state: &RouterState, runtime: Option<&RuntimeSummary>) -> Router {
    let mux = crate::providers::providers_routes()
        .merge(crate::provider_setup::provider_setup_routes())
        .merge(crate::appearance::appearance_routes())
        .merge(crate::themes::themes_routes())
        .merge(crate::machine_settings::machine_settings_routes())
        .merge(crate::network::network_routes())
        .merge(crate::storage_routes::storage_routes())
        .merge(crate::config_import::config_import_routes())
        .merge(crate::settings_panes::settings_pane_routes());
    match runtime {
        Some(runtime) => mux
            .with_state(state.clone())
            .merge(crate::router::runtime_routes(
                state.hub.clone(),
                runtime,
                state.wire_logs.for_runtime(&runtime.id),
                state.home_dir.clone(),
                state.mcp.clone(),
                state.config_binding.clone(),
                state.config_path.clone(),
                state.credentials_path.clone(),
                state.appearance.clone(),
                state.plugins.clone(),
                state.terminals.clone(),
                state.worktrees.clone(),
                state.title.clone(),
                state.grants,
                state.workspaces.clone(),
            ))
            // The trace-export and mods panes ride the runtime mux
            // (routes.go:61, :96), so the machine face answers them through
            // the runtime-routes merge while a local session is open.
            .merge(crate::window_panes::runtime_window_routes().with_state(state.clone())),
        None => mux
            .fallback(local_runtime_required)
            .with_state(state.clone()),
    }
}

async fn local_runtime_required() -> Response {
    refuse_response(
        StatusCode::SERVICE_UNAVAILABLE,
        &Reason::new(
            LOCAL_RUNTIME_REQUIRED,
            "open a local session to read this machine's settings",
        ),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_bare_prefix_carries_no_pinned_runtime() {
        assert_eq!(
            split("/host/settings/providers"),
            (None, "/providers".to_owned())
        );
        assert_eq!(
            split("/host/settings/welcome"),
            (None, "/welcome".to_owned())
        );
    }

    #[test]
    fn a_pinned_runtime_is_cut_off_the_tail() {
        assert_eq!(
            split("/host/settings/runtime/r1/memory"),
            (Some("r1".to_owned()), "/memory".to_owned())
        );
        assert_eq!(
            split("/host/settings/runtime/r1"),
            (Some("r1".to_owned()), "/".to_owned())
        );
    }

    #[test]
    fn a_segment_named_like_the_pin_but_not_it_stays_a_route() {
        assert_eq!(
            split("/host/settings/runtimes"),
            (None, "/runtimes".to_owned())
        );
        assert_eq!(
            split("/host/settings/runtime"),
            (None, "/runtime".to_owned())
        );
    }

    #[test]
    fn the_router_mounts_the_face_without_conflicting() {
        let _ = machine_routes();
    }

    use crate::auth::AuthGate;
    use crate::router::{RouterConfig, build_router_with_auth};
    use axum::body::Body;
    use axum::http::Method;
    use reasonix_session::hub::{Hub, HubPaths};
    use std::sync::Arc;
    use tower::ServiceExt as _;

    /// The real hub router over a temp home, so no test reads or writes the
    /// live user config.
    fn router(config: &str) -> (tempfile::TempDir, axum::Router) {
        let tmp = crate::test_support::tempdir();
        let home = tmp.path().join("home");
        let binding = reasonix_config::RootEnv::for_home(&home.to_string_lossy());
        let path = binding.user_config_path();
        std::fs::create_dir_all(path.parent().expect("a home has a parent")).expect("temp home");
        std::fs::write(&path, config).expect("fixture config");
        let hub = Hub::new(HubPaths {
            state_root: tmp.path().join("state"),
        });
        let router = build_router_with_auth(
            Arc::new(hub),
            RouterConfig {
                config_path: Some(path),
                config_binding: Some(binding),
                ..RouterConfig::default()
            },
            Arc::new(AuthGate::none("").expect("an open gate is constructible")),
        );
        (tmp, router)
    }

    async fn get(router: &axum::Router, path: &str) -> (StatusCode, serde_json::Value) {
        let request = Request::builder()
            .method(Method::GET)
            .uri(path)
            .header(axum::http::header::COOKIE, "reasonix_token=tkn")
            .body(Body::empty())
            .expect("static request");
        let response = router.clone().oneshot(request).await.expect("router call");
        let status = response.status();
        let body = axum::body::to_bytes(response.into_body(), 1 << 20)
            .await
            .expect("body");
        (status, serde_json::from_slice(&body).unwrap_or_default())
    }

    const COLD_CONFIG: &str = r#"
[[providers]]
name = "relay"
kind = "openai"
base_url = "https://relay.example"
models = ["m1"]
"#;

    #[tokio::test]
    async fn the_families_that_need_no_session_answer_on_a_cold_start() {
        let (_tmp, router) = router(COLD_CONFIG);
        let (status, body) = get(&router, "/host/settings/welcome").await;
        assert_eq!(status, StatusCode::OK, "welcome: {body}");
        assert_eq!(body["seen"], false);

        let (status, body) = get(&router, "/host/settings/models").await;
        assert_eq!(status, StatusCode::OK, "models: {body}");
        assert_eq!(body["models"][0]["ref"], "relay/m1");

        let (status, body) = get(&router, "/host/settings/providers").await;
        assert_eq!(status, StatusCode::OK, "providers: {body}");
    }

    #[tokio::test]
    async fn the_theme_library_answers_on_the_settings_face() {
        let (_tmp, router) = router(COLD_CONFIG);
        let (status, body) = get(&router, "/host/settings/themes").await;
        assert_eq!(status, StatusCode::OK, "themes: {body}");
    }

    #[tokio::test]
    async fn a_session_family_refuses_with_the_typed_code_rather_than_a_404() {
        let (_tmp, router) = router(COLD_CONFIG);
        let (status, body) = get(&router, "/host/settings/sessions").await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(body["code"], LOCAL_RUNTIME_REQUIRED);
    }

    #[tokio::test]
    async fn a_pinned_runtime_that_names_nothing_is_unknown() {
        let (_tmp, router) = router(COLD_CONFIG);
        let (status, body) = get(&router, "/host/settings/runtime/nope/sessions").await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert_eq!(body["code"], crate::refuse::NOT_FOUND);
    }

    #[tokio::test]
    async fn a_paired_device_cannot_reach_the_window_routes_through_the_prefix() {
        let (_tmp, router) = router(COLD_CONFIG);
        let mut request = Request::builder()
            .method(Method::GET)
            .uri("/host/settings/git/push")
            .body(Body::empty())
            .expect("static request");
        crate::reach::mark_device_reach(&mut request, "d1", 1);
        let response = router.oneshot(request).await.expect("router call");
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        let body = axum::body::to_bytes(response.into_body(), 1 << 20)
            .await
            .expect("body");
        let json: serde_json::Value = serde_json::from_slice(&body).unwrap_or_default();
        assert_eq!(json["code"], crate::refuse::DEVICE_HOST_ONLY);
    }

    #[tokio::test]
    async fn marking_the_welcome_writes_the_config_the_prefix_reads() {
        let tmp = crate::test_support::tempdir();
        let home = tmp.path().join("home");
        let binding = reasonix_config::RootEnv::for_home(&home.to_string_lossy());
        let path = binding.user_config_path();
        std::fs::create_dir_all(path.parent().expect("a home has a parent")).expect("temp home");
        std::fs::write(&path, COLD_CONFIG).expect("fixture config");
        let router = build_router_with_auth(
            Arc::new(Hub::new(HubPaths {
                state_root: tmp.path().join("state"),
            })),
            RouterConfig {
                config_path: Some(path.clone()),
                config_binding: Some(binding),
                ..RouterConfig::default()
            },
            Arc::new(AuthGate::token_mode("tkn").expect("a configured token is usable")),
        );

        let request = Request::builder()
            .method(Method::POST)
            .uri("/host/settings/welcome")
            .header(axum::http::header::CONTENT_TYPE, "application/json")
            .header(axum::http::header::COOKIE, "reasonix_token=tkn")
            .body(Body::from("{}"))
            .expect("static request");
        let response = router.clone().oneshot(request).await.expect("router call");
        assert_eq!(response.status(), StatusCode::NO_CONTENT);

        let written = std::fs::read_to_string(&path).expect("written config");
        assert!(written.contains("welcomed = true"), "{written}");
        let (status, body) = get(&router, "/host/settings/welcome").await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["seen"], true);
    }
}
