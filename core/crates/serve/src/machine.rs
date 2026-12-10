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

use reasonix_session::model::RuntimeSummary;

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

/// A remote pane never owns this machine's settings (hub_settings.go).
fn is_local(runtime: &RuntimeSummary) -> bool {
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
        .merge(crate::machine_settings::machine_settings_routes());
    match runtime {
        Some(runtime) => mux
            .with_state(state.clone())
            .merge(crate::router::runtime_routes(
                state.hub.clone(),
                runtime,
                state.wire_logs.for_runtime(&runtime.id),
            )),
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
}
