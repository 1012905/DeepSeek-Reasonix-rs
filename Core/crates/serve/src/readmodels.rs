//! The kernel read models the desktop's panes poll (Go `serve/todos.go`,
//! `serve/context_window.go`, `serve/executiongraph.go`): the canonical task
//! list, the context gauge with its breakdown, and the execution-graph
//! bootstrap the shell resumes its delta stream from. `/context` answers a
//! weak-ETag-cached body (Go `writeJSONCached`), so a reconnecting client does
//! not refetch an unchanged gauge.
//!
//! `/context/window` is the write slice: the declared window is saved against
//! the model's override in the user config. Go then rebuilds the runtime in
//! place; this build has no in-place rebuild (the rewind/resume machinery
//! reopens through the hub instead), so the route answers the reference's own
//! deferred identity and the declaration applies when the session is next
//! assembled.

use std::path::Path;
use std::sync::Arc;

use axum::Router;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::header::{CONTENT_TYPE, ETAG, IF_NONE_MATCH};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::Response;
use axum::routing::{get, post};
use serde::Deserialize;
use serde_json::json;

use reasonix_config::Config;
use reasonix_config::RootEnv;
use reasonix_session::controller::{BroadcasterHandle, Controller};
use reasonix_session::execution::ExecutionGraphSnapshot;
use reasonix_session::turns::TurnController;
use sha2::Digest as _;

use crate::refuse::{self, Reason};

/// The controller, its fan-out handle, and the config file `/context/window`
/// writes with the profile owning it — the shared save path reads the write's
/// scope from the binding, so a host states both and a test writes its own file.
#[derive(Clone)]
struct ReadModelState {
    ctrl: Option<Arc<TurnController>>,
    bc: Option<Arc<dyn BroadcasterHandle>>,
    config_path: std::path::PathBuf,
    binding: RootEnv,
}

/// The per-runtime read models (Go `routes.go`'s `GET /todos`,
/// `GET /context`, `POST /context/window`, `GET /execution-graph`).
pub(crate) fn readmodel_routes(
    ctrl: Option<Arc<TurnController>>,
    bc: Option<Arc<dyn BroadcasterHandle>>,
    config_path: std::path::PathBuf,
    binding: RootEnv,
) -> Router {
    Router::new()
        .route("/todos", get(runtime_todos).fallback(wrong_method))
        .route("/context", get(runtime_context).fallback(wrong_method))
        .route(
            "/context/window",
            post(runtime_context_window).fallback(wrong_method),
        )
        .route(
            "/execution-graph",
            get(runtime_execution_graph).fallback(wrong_method),
        )
        .route(
            "/adjudications",
            get(runtime_adjudications).fallback(wrong_method),
        )
        .with_state(ReadModelState {
            ctrl,
            bc,
            config_path,
            binding,
        })
}

async fn wrong_method() -> Response {
    crate::refuse::method_not_allowed()
}

fn no_controller() -> Response {
    refuse::http_error(
        StatusCode::INTERNAL_SERVER_ERROR,
        "runtime state is not part of this build",
    )
}

/// `GET /todos`: the canonical list, formatted for the desktop
/// (`content`, `status`, `activeForm`, `level`).
async fn runtime_todos(State(state): State<ReadModelState>) -> Response {
    let Some(ctrl) = state.ctrl else {
        return no_controller();
    };
    let raw = ctrl.todos();
    let out: Vec<serde_json::Value> = raw
        .into_iter()
        .map(|t| {
            let mut row = json!({
                "content": t.content,
                "status": t.status,
            });
            if !t.active_form.is_empty() {
                row["activeForm"] = json!(t.active_form);
            }
            if t.level != 0 {
                row["level"] = json!(t.level);
            }
            row
        })
        .collect();
    crate::router::write_json(&out)
}

/// `GET /context`: the gauge and what fills it, cached by a body ETag.
async fn runtime_context(State(state): State<ReadModelState>, headers: HeaderMap) -> Response {
    let Some(ctrl) = state.ctrl else {
        return no_controller();
    };
    let view = ctrl.context_view();
    write_json_cached(&headers, &view)
}

/// `executionGraphSchemaVersion`: the shape the shell's bootstrap reads.
const EXECUTION_GRAPH_SCHEMA_VERSION: i64 = 1;

/// The envelope naming which conversation a snapshot describes (Go
/// `executionGraphView`). Frame numbers keep climbing across a session switch
/// while the replay tail is cleared, so a client that merged a new snapshot
/// with the previous session's deltas would fold two conversations into one.
#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct ExecutionGraphView {
    schema_version: i64,
    session_id: String,
    watermark: i64,
}

/// Go's embedded snapshot, flattened rather than nested: the shell reads one
/// flat object, so a `"snapshot"` key arrives there as an empty graph.
#[derive(serde::Serialize)]
struct ExecutionGraphRead {
    #[serde(flatten)]
    view: ExecutionGraphView,
    #[serde(flatten)]
    snapshot: ExecutionGraphSnapshot,
}

/// Go `executionGraphSessionID`: the transcript's stem, said as a string rule
/// over the stored path rather than `Path::file_stem`, because a Windows path
/// separates with `\` and the extension is ours to know.
fn execution_graph_session_id(path: &str) -> String {
    let base = path.trim();
    let base = match base.rfind(['/', '\\']) {
        Some(at) => &base[at + 1..],
        None => base,
    };
    base.strip_suffix(".jsonl").unwrap_or(base).to_owned()
}

/// `GET /execution-graph`: the rebuilt graph and the frame to resume after.
async fn runtime_execution_graph(
    State(state): State<ReadModelState>,
    headers: HeaderMap,
) -> Response {
    let Some(ctrl) = state.ctrl else {
        return no_controller();
    };
    // The watermark is read before the rebuild, and that order is the contract:
    // read after, a transition landing between the two is numbered below what
    // the client resumes past, and that frame is lost. Gaps are not survivable.
    let watermark = state
        .bc
        .as_ref()
        .map(|bc| bc.watermark())
        .unwrap_or_default();
    let session_path = ctrl.session_path();
    let snapshot = reasonix_session::execution::execution_graph(
        Path::new(&session_path),
        Path::new(&ctrl.session_dir()),
    );
    write_json_cached(
        &headers,
        &ExecutionGraphRead {
            view: ExecutionGraphView {
                schema_version: EXECUTION_GRAPH_SCHEMA_VERSION,
                session_id: execution_graph_session_id(&session_path),
                watermark,
            },
            snapshot,
        },
    )
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct ContextWindowBody {
    window: i64,
}

/// `POST /context/window`: declare the window for the model this session runs
/// on. A relay forwards somebody else's model under its own name, so only
/// whoever bought it can say what it holds.
async fn runtime_context_window(State(state): State<ReadModelState>, body: Bytes) -> Response {
    let Some(ctrl) = state.ctrl else {
        return no_controller();
    };
    let Ok(body) = serde_json::from_slice::<ContextWindowBody>(&body) else {
        return crate::refuse::bad_body();
    };
    if body.window < 0 {
        return refuse::refuse_response(
            StatusCode::BAD_REQUEST,
            &Reason::new(
                "provider.bad_context_window",
                "context window cannot be negative",
            ),
        );
    }
    let reference = ctrl.model_ref();
    let Some((provider_name, model)) = reference.split_once('/') else {
        return refuse::refuse_response(
            StatusCode::CONFLICT,
            &Reason::new(
                "provider.no_current_model",
                "no current model to declare a window for",
            ),
        );
    };
    let path = state.config_path.clone();
    let mut edit = Config::load_for_edit(&path);
    let Some(entry) = edit
        .providers
        .iter_mut()
        .find(|entry| entry.name == provider_name)
    else {
        return refuse::not_found("provider", provider_name);
    };
    // The read-side lookup matches case-insensitively, so the key keeps
    // whatever spelling already exists rather than creating a second entry
    // the reader never reaches (Go `setModelContextWindow`).
    let key = entry
        .model_overrides
        .keys()
        .find(|k| k.trim().eq_ignore_ascii_case(model))
        .cloned()
        .unwrap_or_else(|| model.to_owned());
    let mut override_ = entry.model_overrides.remove(&key).unwrap_or_default();
    override_.context_window = body.window;
    entry.model_overrides.insert(key, override_);
    if let Some(refusal) = save_window(&edit, &state.binding, &path) {
        return refusal;
    }
    // Go's rebuild is not part of this build: the declaration is on disk, and
    // the reference's own deferred identity says it starts counting later.
    // `context.window_after_this_turn` is the code the desktop already
    // phrases; its message names when this build applies it.
    refuse::refuse_response(
        StatusCode::CONFLICT,
        &Reason::new(
            "context.window_after_this_turn",
            "the window was saved; it applies the next time this session is assembled",
        )
        .with_param("provider", provider_name)
        .with_param("model", model)
        .with_param("window", body.window),
    )
}

/// The write and its refusal, one unit: `save_to_in` is the path that refuses to
/// overwrite a source it could not parse, and `save_refusal` is the code that
/// says so. `None` means the file now holds the declared window.
fn save_window(edit: &Config, binding: &RootEnv, path: &Path) -> Option<Response> {
    match edit.save_to_in(binding, path) {
        Ok(()) => None,
        Err(error) => Some(refuse::save_refusal(refuse::SETTINGS_SAVE_FAILED, &error)),
    }
}

/// Go `adjudicationSchemaVersion`: the shape the shell's adjudication pane
/// replaces its copy with.
const ADJUDICATION_SCHEMA_VERSION: i64 = 1;

/// Go `stateInterrupted`: the one state no journal row carries — an open
/// barrier with nobody left waiting on it.
const STATE_INTERRUPTED: &str = "interrupted";

/// One barrier (Go `adjudicationItem`). `barrier_id` is provenance, not a
/// handle: no owner is left to answer to it, so nothing accepts it back.
#[derive(serde::Serialize)]
struct AdjudicationItem {
    barrier_id: String,
    kind: String,
    state: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    question: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    opened_at: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    settled_at: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    superseded_by: String,
}

/// The whole answer (Go `adjudicationView`): a client replaces its copy, and
/// nothing here is a delta or derived on the far side. Both arrays always
/// serialize, empty rather than absent.
#[derive(serde::Serialize)]
struct AdjudicationView {
    schema_version: i64,
    active: Vec<AdjudicationItem>,
    history: Vec<AdjudicationItem>,
}

/// Go `rfc3339`: a moment, not a day, and a zero time renders empty rather
/// than as year 1. The stamp is the journal writer's own encoding, so the
/// reader that folds two barriers in one turn orders them the same way.
fn rfc3339(at: &reasonix_state::sessionstore::eventlog::record::CreatedAt) -> String {
    if at.is_zero() {
        return String::new();
    }
    match serde_json::to_value(at) {
        Ok(serde_json::Value::String(stamp)) => stamp,
        _ => String::new(),
    }
}

fn adjudication_item_of(
    entry: &reasonix_session::adjudication::AdjudicationEntry,
    state: &str,
) -> AdjudicationItem {
    AdjudicationItem {
        barrier_id: entry.id.clone(),
        kind: entry.kind.clone(),
        state: state.to_owned(),
        question: entry.summary.clone(),
        opened_at: rfc3339(&entry.opened_at),
        settled_at: rfc3339(&entry.ended_at),
        superseded_by: entry.superseded_by.clone(),
    }
}

/// `GET /adjudications`: what the host asked a person, and how it ended.
/// The live ids are read at request time, so a barrier someone is answering
/// now is not reported as an interruption.
async fn runtime_adjudications(
    State(state): State<ReadModelState>,
    headers: HeaderMap,
) -> Response {
    let Some(ctrl) = state.ctrl else {
        return no_controller();
    };
    let (active, history) = tokio::task::spawn_blocking(move || ctrl.adjudications())
        .await
        .unwrap_or_default();
    let view = AdjudicationView {
        schema_version: ADJUDICATION_SCHEMA_VERSION,
        active: active
            .iter()
            .map(|entry| adjudication_item_of(entry, STATE_INTERRUPTED))
            .collect(),
        history: history
            .iter()
            .map(|entry| adjudication_item_of(entry, &entry.disposition))
            .collect(),
    };
    write_json_cached(&headers, &view)
}

/// Go `writeJSONCached`: a strong ETag over the encoded body, `304` when the
/// client's `If-None-Match` matches, and `private, max-age=0, must-revalidate`
/// so the value is revalidated, never served stale.
fn write_json_cached<T: serde::Serialize>(headers: &HeaderMap, value: &T) -> Response {
    let Ok(body) = serde_json::to_vec(value) else {
        return refuse::refuse_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            &Reason::new("internal.failed", "something went wrong on this side"),
        );
    };
    let etag = format!("\"{:x}\"", sha2::Sha256::digest(&body));
    if headers
        .get(IF_NONE_MATCH)
        .and_then(|value| value.to_str().ok())
        == Some(etag.as_str())
    {
        // Go `writeJSONCached` answers the match with a bare 304: no ETag,
        // no Cache-Control, no body.
        let mut response = Response::new(axum::body::Body::empty());
        *response.status_mut() = StatusCode::NOT_MODIFIED;
        return response;
    }
    let mut response = Response::new(axum::body::Body::from(body));
    let head = response.headers_mut();
    head.insert(
        CONTENT_TYPE,
        HeaderValue::from_static("application/json; charset=utf-8"),
    );
    head.insert(ETAG, HeaderValue::from_str(&etag).expect("hex etag"));
    head.insert(
        axum::http::header::CACHE_CONTROL,
        HeaderValue::from_static("private, max-age=0, must-revalidate"),
    );
    response
}

#[cfg(test)]
#[path = "readmodels_tests.rs"]
mod tests;
