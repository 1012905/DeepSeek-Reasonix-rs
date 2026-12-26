//! The background-job panel's two verbs (`POST /jobs/{id}/cancel`,
//! `GET /jobs/{id}/output`; Go `serve/jobs.go` over `control/jobs_bridge.go`).
//!
//! Mounted per runtime because the table is that runtime's: a pane may stop or
//! read only the jobs its own session started, and the session the table
//! answers is the one it was bound with (`reasonix_session::turns::TurnController::job_table`).
//! A table the host never bound is the same answer every other runtime-owned
//! family gives, so no row is acknowledged that nothing produced.

use std::sync::Arc;

use axum::Router;
use axum::extract::{Path as PathArg, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use reasonix_session::turns::TurnController;
use reasonix_tools::builtin::jobs::{CancelOutcome, Peek};
use serde::{Deserialize, Serialize};

use crate::refuse::{self, Reason, refuse_response};

/// Go `jobOutputDefault` / `jobOutputMax` (jobs.go:45-46).
const OUTPUT_DEFAULT: i64 = 16 << 10;
const OUTPUT_MAX: i64 = 64 << 10;

/// The panel's row, in the field names `port/session.ts`'s `JobOutput` reads.
#[derive(Serialize)]
struct JobOutputView {
    text: String,
    status: &'static str,
    bytes: i64,
    truncated: bool,
}

/// The job id off the route, named clear of the `/rt/{id}` dispatch's own
/// `{id}` (the same reason `schedule_routes` names its segment).
#[derive(Deserialize)]
struct JobPath {
    job: String,
}

/// Go reads `?max` with `strconv.Atoi` and ignores anything it cannot read,
/// so an unparseable limit answers the default rather than a refusal.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct OutputQuery {
    max: Option<String>,
}

/// Go `registerJobRoutes` (jobs.go:8-11): both verbs on the runtime mux, each
/// answering a wrong method with the typed 405 envelope.
pub(crate) fn jobs_routes(ctrl: Option<Arc<TurnController>>) -> Router {
    Router::new()
        .route(
            "/jobs/{job}/cancel",
            post(cancel_job).fallback(wrong_method),
        )
        .route(
            "/jobs/{job}/output",
            get(read_output).fallback(wrong_method),
        )
        .with_state(ctrl)
}

async fn wrong_method() -> Response {
    refuse::method_not_allowed()
}

async fn cancel_job(
    State(ctrl): State<Option<Arc<TurnController>>>,
    PathArg(target): PathArg<JobPath>,
) -> Response {
    let Some(table) = ctrl.as_deref().and_then(TurnController::job_table) else {
        return no_runtime();
    };
    let id = target.job;
    let outcome = tokio::task::spawn_blocking(move || {
        let session = table.active_session();
        table.request_cancel_for_session(&session, &id)
    })
    .await;
    match outcome {
        Ok(CancelOutcome::Stopped) => StatusCode::NO_CONTENT.into_response(),
        Ok(CancelOutcome::StopInProgress) => refuse_response(
            StatusCode::CONFLICT,
            &Reason::new(
                refuse::JOB_STOP_IN_PROGRESS,
                "the stop was already requested; the job is still shutting down",
            ),
        ),
        Ok(CancelOutcome::NotRunning) => not_running(),
        Err(err) => {
            tracing::warn!("serve: job cancel task ended: {err}");
            no_runtime()
        }
    }
}

async fn read_output(
    State(ctrl): State<Option<Arc<TurnController>>>,
    PathArg(target): PathArg<JobPath>,
    query: Query<OutputQuery>,
) -> Response {
    let Some(table) = ctrl.as_deref().and_then(TurnController::job_table) else {
        return no_runtime();
    };
    let limit = output_limit(query.max.as_deref());
    let id = target.job;
    let peek = tokio::task::spawn_blocking(move || {
        let session = table.active_session();
        table.peek_for_session(&session, &id, limit)
    })
    .await;
    match peek {
        Ok(Some(peek)) => write_json_output(&peek),
        Ok(None) => not_running(),
        Err(err) => {
            tracing::warn!("serve: job output task ended: {err}");
            no_runtime()
        }
    }
}

/// Go `jobOutput`'s clamp (jobs.go:51-56): a stated limit is honoured only
/// when it is a positive number, and never above the cap.
fn output_limit(raw: Option<&str>) -> i64 {
    raw.and_then(|value| value.trim().parse::<i64>().ok())
        .filter(|value| *value > 0)
        .map(|value| value.min(OUTPUT_MAX))
        .unwrap_or(OUTPUT_DEFAULT)
}

fn write_json_output(peek: &Peek) -> Response {
    crate::router::write_json(&JobOutputView {
        text: peek.text.clone(),
        status: peek.status.as_str(),
        bytes: peek.bytes,
        truncated: peek.truncated,
    })
}

/// Go's one refusal for a row the table holds no running or ended job for
/// (jobs.go:28 and :63): the panel is showing something that no longer answers.
fn not_running() -> Response {
    refuse_response(
        StatusCode::CONFLICT,
        &Reason::new(
            refuse::JOB_NOT_RUNNING,
            "no running background job with this id in this session",
        ),
    )
}

fn no_runtime() -> Response {
    refuse::http_error(
        StatusCode::INTERNAL_SERVER_ERROR,
        "runtime state is not part of this build",
    )
}
