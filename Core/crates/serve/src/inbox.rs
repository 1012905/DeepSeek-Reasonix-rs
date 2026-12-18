//! The pending-queue routes of one runtime (Go `serve/inbox.go`'s ten
//! registrations): the manifest the panel reads, the two intents that admit a
//! line, and the verbs that move, edit, re-read or take back a waiting one.
//!
//! The queue's state machine stays behind `TurnController`; this file only
//! projects it onto the shell's names and refuses with a dotted code, so a
//! paired device and the window read one answer. An empty manifest carries
//! `items: []`, the way the reference route folds a nil slice before encoding.

use std::collections::BTreeMap;
use std::sync::Arc;

use serde::Deserialize;
use serde::Serialize;

use axum::body::Body;
use axum::extract::Path as UrlPath;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};

use reasonix_contract::provider::Via;
use reasonix_session::turns::{InboxRefusal, TurnController};
use reasonix_state::sessioninbox::{
    EnqueueRequest, INTENT_FOLLOWUP, INTENT_STEER, InboxItemMeta, ORIGIN_USER, PromptEnvelope,
    StructuredInvocation,
};

use crate::reach::device_of;
use crate::refuse::{self, Reason, refuse_response};

/// The queue family (Go `registerInboxRoutes`, inbox.go:13-24), mounted under a
/// runtime's prefix by the hub router's dispatch. The controller is `None` for
/// a host-adopted runtime whose write side is the host's own.
pub(crate) fn inbox_routes(ctrl: Option<Arc<TurnController>>) -> axum::Router {
    axum::Router::new()
        .route("/inbox", get(inbox_list).fallback(wrong_method))
        .route("/inbox/items", post(inbox_enqueue).fallback(wrong_method))
        .route(
            "/inbox/items/{item}",
            get(inbox_read)
                .patch(inbox_update)
                .delete(inbox_cancel)
                .fallback(wrong_method),
        )
        .route("/inbox/move", post(inbox_move).fallback(wrong_method))
        .route(
            "/inbox/items/{item}/retry",
            post(inbox_retry).fallback(wrong_method),
        )
        .route(
            "/inbox/items/{item}/refresh",
            post(inbox_refresh).fallback(wrong_method),
        )
        .route("/inbox/pause", post(inbox_pause).fallback(wrong_method))
        .route("/inbox/resume", post(inbox_resume).fallback(wrong_method))
        .with_state(ctrl)
}

async fn wrong_method() -> Response {
    refuse::method_not_allowed()
}

/// Go `writeErr(w, 500, …)` on a controller the host never bound: the route
/// exists, the machine behind it does not, and a 204 would claim a write.
fn no_controller() -> Response {
    refuse::http_error(
        StatusCode::INTERNAL_SERVER_ERROR,
        "runtime state is not part of this build",
    )
}

/// Go `writeJSON` with the status a verb carries beyond 200.
fn write_json_at<T: Serialize + ?Sized>(status: StatusCode, value: &T) -> Response {
    let mut response = crate::router::write_json(value);
    *response.status_mut() = status;
    response
}

/// Reads the body the way Go's single `json.Decoder` does: the first JSON
/// value, unknown fields ignored, any failure folded into the caller's
/// missing-field refusal.
async fn parse_body<T: serde::de::DeserializeOwned>(request: Body) -> Option<T> {
    let raw = match axum::body::to_bytes(request, refuse::BODY_LIMIT).await {
        Ok(raw) => raw,
        Err(_) => return None,
    };
    let mut de = serde_json::Deserializer::from_slice(&raw);
    serde_ignored::deserialize(&mut de, |_| {}).ok()
}

/// POST /inbox/items' body (`chipLine` plus the intent, inbox.go:109-113): the
/// composer line, the chips taken out of it, and the submission key.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct EnqueueBody {
    input: String,
    submit: String,
    invocations: Vec<ChipBody>,
    intent: String,
    #[serde(rename = "idempotencyKey")]
    idempotency_key: String,
}

/// One chip as the composer spells it (`InvocationRequest`), mirrored onto the
/// envelope's own stored shape.
#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct ChipBody {
    name: String,
    kind: String,
    offset: i64,
    args: BTreeMap<String, String>,
    display: String,
}

impl From<ChipBody> for StructuredInvocation {
    fn from(chip: ChipBody) -> Self {
        StructuredInvocation {
            name: chip.name,
            kind: chip.kind,
            offset: chip.offset,
            args: chip.args,
            display: chip.display,
        }
    }
}

/// PATCH /inbox/items/{item}'s body (inbox.go:190-192): the new line alone.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct UpdateBody {
    input: String,
}

/// POST /inbox/move's body (inbox.go:216-219).
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct MoveBody {
    id: String,
    #[serde(rename = "toIndex")]
    to_index: i64,
}

/// One waiting line with its body (Go `inboxGet`'s `{"meta", "envelope"}`,
/// inbox.go:181): the panel reads `envelope.displayText` to open the editor.
#[derive(Debug, Serialize)]
struct ItemView {
    meta: InboxItemMeta,
    envelope: PromptEnvelope,
}

/// One line's id off the route. A named struct rather than `Path<String>`: the
/// hub's `/rt/{id}/{*rest}` dispatch leaves its own params in the map axum
/// appends ours to, and a scalar target counts every one of them. `{item}` also
/// keeps its name clear of the dispatch's `{id}`.
#[derive(Debug, Deserialize)]
struct LinePath {
    item: String,
}

async fn inbox_list(State(ctrl): State<Option<Arc<TurnController>>>) -> Response {
    let Some(ctrl) = ctrl else {
        return no_controller();
    };
    let mut snap = ctrl.inbox_snapshot();
    if snap.items.is_none() {
        snap.items = Some(Vec::new());
    }
    write_json_at(StatusCode::OK, &snap)
}

async fn inbox_enqueue(
    State(ctrl): State<Option<Arc<TurnController>>>,
    request: axum::extract::Request<Body>,
) -> Response {
    let Some(ctrl) = ctrl else {
        return no_controller();
    };
    // Go `chipLine.request` records the pairing a line arrived through, so the
    // queue says whose device sent it; an unpaired device or the host has none.
    let via = device_of(&request).and_then(|reach| {
        (!reach.id.is_empty()).then(|| Via {
            device: reach.id.clone(),
            ordinal: reach.ordinal,
        })
    });
    let body: EnqueueBody = match parse_body(request.into_body()).await {
        Some(body) => body,
        None => return refuse::missing_field("input"),
    };
    if body.input.trim().is_empty() && body.invocations.is_empty() {
        return refuse::missing_field("input");
    }
    // Go `chipLine.request`: a chip line's model-visible text is the composer's
    // `submit` with the chips taken out, so the stored envelope carries both.
    let has_chips = !body.invocations.is_empty();
    let raw = if has_chips {
        body.submit.clone()
    } else {
        body.input.clone()
    };
    let intent = if body.intent.eq_ignore_ascii_case("steer") {
        INTENT_STEER
    } else {
        INTENT_FOLLOWUP
    };
    let request = EnqueueRequest {
        intent,
        origin: ORIGIN_USER,
        envelope: PromptEnvelope {
            display_text: body.input,
            raw_text: raw.clone(),
            submit_text: raw,
            invocations: body.invocations.into_iter().map(ChipBody::into).collect(),
            source: "http".to_owned(),
            via,
            ..PromptEnvelope::default()
        },
        source: "http".to_owned(),
        idempotency: body.idempotency_key,
        ..EnqueueRequest::default()
    };
    // Go `enqueueLocked` mints the transcript before admitting: a session path
    // is created at the first turn, and the queue is filed under it.
    ctrl.ensure_session_path();
    match ctrl.enqueue_inbox(request) {
        Ok(receipt) => write_json_at(StatusCode::ACCEPTED, &receipt),
        Err(refusal) => refuse_inbox(refusal),
    }
}

async fn inbox_read(
    State(ctrl): State<Option<Arc<TurnController>>>,
    UrlPath(line): UrlPath<LinePath>,
) -> Response {
    let Some(ctrl) = ctrl else {
        return no_controller();
    };
    match ctrl.read_inbox_item(&line.item) {
        Ok((meta, envelope)) => write_json_at(StatusCode::OK, &ItemView { meta, envelope }),
        Err(refusal) => refuse_inbox(refusal),
    }
}

async fn inbox_update(
    State(ctrl): State<Option<Arc<TurnController>>>,
    UrlPath(line): UrlPath<LinePath>,
    request: axum::extract::Request<Body>,
) -> Response {
    let Some(ctrl) = ctrl else {
        return no_controller();
    };
    let body: UpdateBody = match parse_body(request.into_body()).await {
        Some(body) => body,
        None => return refuse::missing_field("input"),
    };
    if body.input.trim().is_empty() {
        return refuse::missing_field("input");
    }
    match ctrl.update_inbox_item(&line.item, &body.input) {
        Ok(meta) => write_json_at(StatusCode::OK, &meta),
        Err(refusal) => refuse_inbox(refusal),
    }
}

async fn inbox_cancel(
    State(ctrl): State<Option<Arc<TurnController>>>,
    UrlPath(line): UrlPath<LinePath>,
) -> Response {
    let Some(ctrl) = ctrl else {
        return no_controller();
    };
    match ctrl.cancel_inbox_item(&line.item) {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(refusal) => refuse_inbox(refusal),
    }
}

async fn inbox_move(
    State(ctrl): State<Option<Arc<TurnController>>>,
    request: axum::extract::Request<Body>,
) -> Response {
    let Some(ctrl) = ctrl else {
        return no_controller();
    };
    let body: MoveBody = match parse_body(request.into_body()).await {
        Some(body) => body,
        None => return refuse::missing_field("id"),
    };
    if body.id.is_empty() {
        return refuse::missing_field("id");
    }
    match ctrl.move_inbox_item(&body.id, body.to_index) {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(refusal) => refuse_inbox(refusal),
    }
}

async fn inbox_retry(
    State(ctrl): State<Option<Arc<TurnController>>>,
    UrlPath(line): UrlPath<LinePath>,
) -> Response {
    let Some(ctrl) = ctrl else {
        return no_controller();
    };
    match ctrl.retry_inbox_item(&line.item) {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(refusal) => refuse_inbox(refusal),
    }
}

async fn inbox_refresh(
    State(ctrl): State<Option<Arc<TurnController>>>,
    UrlPath(line): UrlPath<LinePath>,
) -> Response {
    let Some(ctrl) = ctrl else {
        return no_controller();
    };
    match ctrl.refresh_inbox_references(&line.item) {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(refusal) => refuse_inbox(refusal),
    }
}

async fn inbox_pause(State(ctrl): State<Option<Arc<TurnController>>>) -> Response {
    let Some(ctrl) = ctrl else {
        return no_controller();
    };
    set_paused(&ctrl, true)
}

async fn inbox_resume(State(ctrl): State<Option<Arc<TurnController>>>) -> Response {
    let Some(ctrl) = ctrl else {
        return no_controller();
    };
    set_paused(&ctrl, false)
}

fn set_paused(ctrl: &TurnController, paused: bool) -> Response {
    match ctrl.pause_inbox(paused) {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(refusal) => refuse_inbox(refusal),
    }
}

/// Go `writeInboxError` (inbox.go:35-75): one dotted code per condition the
/// queue names, at the status Go answered with. A refusal the store only
/// reports as a fault keeps the envelope `write_json` uses for one, never a
/// sentence a caller has to match.
fn refuse_inbox(refusal: InboxRefusal) -> Response {
    let (status, code, account) = match refusal {
        InboxRefusal::Empty => (
            StatusCode::BAD_REQUEST,
            refuse::INBOX_EMPTY,
            "inbox item body is empty",
        ),
        InboxRefusal::ItemTooLarge => (
            // 413: Go answers the size refusal apart from the queue's count and
            // byte-total conflicts, which are a full queue rather than a long line.
            StatusCode::PAYLOAD_TOO_LARGE,
            refuse::INBOX_ITEM_TOO_LARGE,
            "inbox item exceeds single-item size limit",
        ),
        InboxRefusal::CapacityItems => (
            StatusCode::CONFLICT,
            refuse::INBOX_CAPACITY_ITEMS,
            "session inbox item limit reached",
        ),
        InboxRefusal::CapacityBytes => (
            StatusCode::CONFLICT,
            refuse::INBOX_CAPACITY_BYTES,
            "session inbox byte limit reached",
        ),
        InboxRefusal::NotFound => (
            StatusCode::CONFLICT,
            refuse::INBOX_NOT_FOUND,
            "inbox item not found",
        ),
        InboxRefusal::InvalidState => (
            StatusCode::CONFLICT,
            refuse::INBOX_INVALID_STATE,
            "inbox item state does not allow this operation",
        ),
        InboxRefusal::Paused => (
            StatusCode::CONFLICT,
            refuse::INBOX_PAUSED,
            "inbox is paused",
        ),
        InboxRefusal::Closed => (
            StatusCode::CONFLICT,
            refuse::INBOX_CLOSED,
            "inbox is closed",
        ),
        InboxRefusal::SteerApplied => (
            StatusCode::CONFLICT,
            refuse::STEER_ALREADY_APPLIED,
            "that guidance has already reached the model",
        ),
        InboxRefusal::RetryMayRepeat => (
            StatusCode::CONFLICT,
            refuse::INBOX_RETRY_MAY_REPEAT,
            "inbox item may already have run, so retrying it could repeat it",
        ),
        InboxRefusal::ForeignRun => (
            StatusCode::CONFLICT,
            refuse::INBOX_FOREIGN_RUN,
            "this pending queue belongs to another run",
        ),
        InboxRefusal::Unrecovered => (
            StatusCode::CONFLICT,
            refuse::INBOX_UNRECOVERED,
            "the pending queue's contents could not be read",
        ),
        InboxRefusal::IdempotencyConflict => (
            StatusCode::CONFLICT,
            refuse::INBOX_IDEMPOTENCY_CONFLICT,
            "idempotency key was already used for different input",
        ),
        InboxRefusal::SchemaReadonly => (
            StatusCode::CONFLICT,
            refuse::INBOX_SCHEMA_READONLY,
            "inbox schema is newer and is read-only",
        ),
        InboxRefusal::InvalidIdempotencyKey => (
            StatusCode::BAD_REQUEST,
            refuse::INBOX_BAD_IDEMPOTENCY_KEY,
            "invalid idempotency key",
        ),
        InboxRefusal::RefreezeUnavailable => (
            StatusCode::CONFLICT,
            refuse::INBOX_REFREEZE_UNAVAILABLE,
            "this entry's references cannot be re-read by this build",
        ),
        InboxRefusal::Unavailable | InboxRefusal::Other => (
            StatusCode::INTERNAL_SERVER_ERROR,
            refuse::INTERNAL_FAILED,
            "something went wrong on this side",
        ),
    };
    refuse_response(status, &Reason::new(code, account))
}

#[cfg(test)]
#[path = "inbox_tests.rs"]
mod tests;
