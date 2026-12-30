//! The running-work family (Go `serve/processes.go:11-14` and
//! `serve/subagents.go:18-21`, registered together as one mux group): what this
//! session has handed off and what it has running.
//!
//! All three ride the runtime's own mux because both owners they read are the
//! runtime's: the job table and the live-run registry are bound at the open
//! (`reasonix_session::turns::TurnController::processes`), so a row is kernel
//! state rather than a caller's request. The reads are unguarded on both sides —
//! Go names neither path in `host_routes.go` and gates no grant in either handler
//! — because they publish nothing and write nothing.
//!
//! A runtime whose controller never resolved answers the empty listing, the way
//! `peers.rs` does: an absent owner has nothing running, and a refusal the pane
//! would have to unwrap says the same thing less truthfully. The one arm that
//! cannot be empty is a transcript read of a reference nothing owns, which stays
//! a not-found because an empty page would claim the run exists.

use std::sync::Arc;

use axum::Router;
use axum::extract::{Path as PathArg, Query, State};
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::get;
use reasonix_contract::process::Process;
use reasonix_contract::provider::{Message, Role};
use reasonix_session::controller::Controller as _;
use reasonix_session::hub::Hub;
use reasonix_session::turns::TurnController;
use reasonix_tools::builtin::delegate::{DelegationError, SubagentRun, SubagentRunTranscript};
use serde::{Deserialize, Serialize};

use crate::history::{HistoryMessage, full_work_ms, project_messages};
use crate::refuse::{
    PROCESS_READ_FAILED, Reason, SUBAGENT_NOT_FOUND, SUBAGENT_NOT_OWNED, SUBAGENT_READ_FAILED,
    refuse_response,
};
use crate::router::write_json;

/// The pair, each answering a wrong method with the typed 405 envelope.
pub(crate) fn running_work_routes(ctrl: Option<Arc<TurnController>>) -> Router {
    Router::new()
        .route("/processes", get(read_processes).fallback(wrong_method))
        .route("/subagents", get(list_subagents).fallback(wrong_method))
        .route(
            "/subagents/{run}/transcript",
            get(read_transcript).fallback(wrong_method),
        )
        .with_state(ctrl)
}

async fn wrong_method() -> Response {
    crate::refuse::method_not_allowed()
}

/// What a process-wide restart would end (Go `Hub.runningWork`,
/// `update.go:156-165`): one for each local runtime with a turn in flight, plus
/// each one's running background jobs. A remote pane's work lives on its own
/// kernel and survives, so it is not counted.
pub(crate) fn hub_running_work(hub: &Hub) -> usize {
    hub.runtimes()
        .into_iter()
        .filter(|rt| rt.host.trim().is_empty())
        .map(|rt| {
            let Some(ctrl) = hub.turn_controller(reasonix_session::model::RuntimeId(rt.id)) else {
                return 0;
            };
            let turn = usize::from(ctrl.running());
            turn + running_jobs(&ctrl)
        })
        .sum()
}

/// The runtime's still-running background jobs (Go `Controller.Jobs()`, the
/// table scoped to the transcript's branch). A table the host never bound has
/// none, which is the same answer as one with nothing in it.
fn running_jobs(ctrl: &Arc<TurnController>) -> usize {
    let Some(table) = ctrl.job_table() else {
        return 0;
    };
    let branch = reasonix_state::sessionstore::branch::branch_id(&ctrl.session_path());
    table.running_for_session(&branch).len()
}

/// Go `processView` (`processes.go:16-23`), key for key: `parent` and `cause` are
/// Go's `omitempty`, so a root row and an owner that records no reason send neither.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ProcessView {
    id: String,
    kind: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    parent: String,
    name: String,
    state: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    cause: String,
    started_at: i64,
}

impl From<&Process> for ProcessView {
    fn from(p: &Process) -> Self {
        ProcessView {
            id: p.id.clone(),
            kind: p.kind.as_str().to_owned(),
            parent: p.parent.clone(),
            name: p.name.clone(),
            state: p.state.as_str().to_owned(),
            cause: p.cause.as_str().to_owned(),
            started_at: p.started_at_ms,
        }
    }
}

/// Go `subagentRunView` (`subagents.go:23-34`).
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SubagentRunView {
    #[serde(rename = "ref")]
    reference: String,
    name: String,
    kind: String,
    model: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    effort: String,
    state: String,
    #[serde(rename = "parentCall", skip_serializing_if = "String::is_empty")]
    parent_call: String,
    started_at: i64,
    updated_at: i64,
}

impl From<&SubagentRun> for SubagentRunView {
    fn from(r: &SubagentRun) -> Self {
        SubagentRunView {
            reference: r.reference.clone(),
            name: r.name.clone(),
            kind: r.kind.clone(),
            model: r.model.clone(),
            effort: r.effort.clone(),
            state: r.state.as_str().to_owned(),
            parent_call: r.parent_call.clone(),
            started_at: r.started_at_ms,
            updated_at: r.updated_at_ms,
        }
    }
}

/// Go `subagentTranscriptView` (`subagents.go:36-43`).
#[derive(Serialize)]
struct SubagentTranscriptView {
    run: SubagentRunView,
    messages: Vec<HistoryMessage>,
    after: usize,
    next: usize,
    total: usize,
    live: bool,
}

impl From<SubagentRunTranscript> for SubagentTranscriptView {
    /// The run's own indices carry on past the page (`subagents.go:82`), and a
    /// system row is the kernel's instruction rather than the child's conversation.
    fn from(page: SubagentRunTranscript) -> Self {
        let redacted = reasonix_contract::provider::redact_messages(&page.messages);
        let rows = project_messages(
            &redacted,
            page.after,
            &full_work_ms(&redacted),
            &mut Default::default(),
        );
        SubagentTranscriptView {
            run: SubagentRunView::from(&page.run),
            messages: shown_messages(&redacted, rows),
            after: page.after,
            next: page.next,
            total: page.total,
            live: page.live,
        }
    }
}

/// Zips the projection back onto its sources so the role test reads the enum and
/// not the rendered word, keeping each row's index the run gave it.
fn shown_messages(msgs: &[Message], rows: Vec<HistoryMessage>) -> Vec<HistoryMessage> {
    msgs.iter()
        .zip(rows)
        .filter(|(m, _)| m.role != Role::SYSTEM)
        .map(|(_, row)| row)
        .collect()
}

/// Go `processes` (`processes.go:31-44`): the rows in the owners' own order, and
/// one identity when the read itself failed.
async fn read_processes(State(ctrl): State<Option<Arc<TurnController>>>) -> Response {
    let rows = match ctrl.as_deref() {
        Some(ctrl) => ctrl.processes(),
        None => Ok(Vec::new()),
    };
    match rows {
        Ok(rows) => write_json(
            &rows
                .iter()
                .map(ProcessView::from)
                .collect::<Vec<ProcessView>>(),
        ),
        Err(err) => refuse_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            &Reason::with_detail(PROCESS_READ_FAILED, err.to_string()),
        ),
    }
}

/// Go `subagentRuns` (`subagents.go:56-67`).
async fn list_subagents(State(ctrl): State<Option<Arc<TurnController>>>) -> Response {
    let runs = match ctrl.as_deref() {
        Some(ctrl) => ctrl.subagent_listing(),
        None => Ok(Vec::new()),
    };
    match runs {
        Ok(runs) => write_json(
            &runs
                .iter()
                .map(SubagentRunView::from)
                .collect::<Vec<SubagentRunView>>(),
        ),
        Err(err) => refuse_subagent(&err),
    }
}

/// The run reference off the route, named clear of the `/rt/{id}` dispatch's own
/// `{id}` (the reason `jobs.rs` names its segment).
#[derive(Deserialize)]
struct RunPath {
    run: String,
}

/// Go reads `?after` and `?limit` with `strconv.Atoi` and ignores what it cannot
/// read, so an unparseable page bound answers the store's default rather than a
/// refusal; the store clamps both (`delegate::transcript_window`).
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct TranscriptQuery {
    after: Option<String>,
    limit: Option<String>,
}

/// Go `subagentTranscript` (`subagents.go:71-84`).
async fn read_transcript(
    State(ctrl): State<Option<Arc<TurnController>>>,
    PathArg(target): PathArg<RunPath>,
    query: Query<TranscriptQuery>,
) -> Response {
    let page = match ctrl.as_deref() {
        Some(ctrl) => ctrl.subagent_transcript(
            &target.run,
            lenient_i64(query.after.as_deref()),
            lenient_i64(query.limit.as_deref()),
        ),
        None => Err(DelegationError::NotFound {
            reference: target.run.clone(),
        }),
    };
    match page {
        Ok(page) => write_json(&SubagentTranscriptView::from(page)),
        Err(err) => refuse_subagent(&err),
    }
}

fn lenient_i64(raw: Option<&str>) -> i64 {
    raw.and_then(|value| value.trim().parse::<i64>().ok())
        .unwrap_or(0)
}

/// Go `refuseSubagent` (`subagents.go:86-96`): the two answers an ownership check
/// gives, and one for everything the reader could not do.
fn refuse_subagent(err: &DelegationError) -> Response {
    match err {
        DelegationError::NotFound { .. } => refuse_response(
            StatusCode::NOT_FOUND,
            &Reason::new(SUBAGENT_NOT_FOUND, err.to_string()),
        ),
        DelegationError::NotOwned { .. } => refuse_response(
            StatusCode::FORBIDDEN,
            &Reason::new(SUBAGENT_NOT_OWNED, err.to_string()),
        ),
        _ => refuse_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            &Reason::with_detail(SUBAGENT_READ_FAILED, err.to_string()),
        ),
    }
}
