//! The running tool-call stop (Go `tool_calls.go`): one verb on the runtime
//! mux, mounted beside the session whose call is being stopped.

use std::sync::Arc;

use axum::Router;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use serde::Deserialize;

use reasonix_session::turns::TurnController;

use crate::refuse::{self, Reason, TOOL_CALL_NOT_RUNNING, refuse_response};

/// Go `registerToolCallRoutes` (`tool_calls.go:5-7`). The controller is `None`
/// for a host-adopted runtime, as in the command verbs.
pub(crate) fn tool_call_routes(ctrl: Option<Arc<TurnController>>) -> Router {
    Router::new()
        .route(
            "/tool-calls/{call}/cancel",
            post(cancel_tool_call).fallback(wrong_method),
        )
        .with_state(ctrl)
}

async fn wrong_method() -> Response {
    refuse::method_not_allowed()
}

/// One call's id off the route. A named struct rather than `Path<String>`: the
/// hub's `/rt/{id}/{*rest}` dispatch leaves its own params in the map axum
/// appends ours to, and a scalar target counts every one. `{call}` keeps its
/// name clear of the dispatch's `{id}`.
#[derive(Debug, Deserialize)]
struct CancelPath {
    call: String,
}

/// Go `cancelToolCall`: a call that already finished is refused rather than
/// acknowledged, so the stale stop card learns the truth; the turn carries on.
async fn cancel_tool_call(
    State(ctrl): State<Option<Arc<TurnController>>>,
    Path(target): Path<CancelPath>,
) -> Response {
    let Some(ctrl) = ctrl else {
        return refuse::http_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "runtime state is not part of this build",
        );
    };
    if !ctrl.cancel_tool_call(&target.call) {
        return refuse_response(
            StatusCode::CONFLICT,
            &Reason::new(
                TOOL_CALL_NOT_RUNNING,
                "no running tool call with this id in this session",
            ),
        );
    }
    StatusCode::NO_CONTENT.into_response()
}
