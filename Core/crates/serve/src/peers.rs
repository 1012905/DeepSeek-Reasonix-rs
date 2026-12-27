//! The peer panel's two spool verbs (Go `serve/peers.go:29-30`, `peers` :69-81,
//! `sendPeerMessage` :88-113, `refusePeer` :137-167).
//!
//! Both ride the runtime's own mux because the directory they answer from is the
//! one that runtime opened: the launch binds it and starts its read
//! (`reasonix_session::peers::PeerHub::start_read`), so a held row is the kernel's
//! state rather than a caller's request. `/peers/settings` stays on the boundary
//! pane because it writes the machine's one user file, and `/peers/held/{id}`
//! stays unmounted: an approved message has no queue to enter until something
//! implements `session::peers::mail::DeliveryPort`.

use std::sync::Arc;

use axum::Router;
use axum::extract::{Request, State};
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::{get, post};
use reasonix_session::peers::views::{PeerReceiptView, PeersState};
use reasonix_session::turns::TurnController;
use reasonix_tools::builtin::peer::{
    CODE_PEER_DISABLED, CODE_PEER_SEND_FAILED, PeerDirectory, PeerSendFailure, classify_send_error,
};
use serde::Deserialize;

use crate::refuse::{self, Reason, read_lenient_bounded, refuse_response};
use crate::router::write_json;

/// Go's cap on this body (`peers.go:96`): a message is a turn's worth of text, so
/// the send reads wider than the settings pane's flag list.
const SEND_BODY_LIMIT: usize = 256 << 10;

/// The pair, each answering a wrong method with the typed 405 envelope.
pub(crate) fn peers_routes(ctrl: Option<Arc<TurnController>>) -> Router {
    Router::new()
        .route("/peers", get(read_peers).fallback(wrong_method))
        .route("/peers/send", post(send_peer).fallback(wrong_method))
        .with_state(ctrl)
}

async fn wrong_method() -> Response {
    refuse::method_not_allowed()
}

/// Go `peers` (peers.go:69-81): the four keys, with every nil folded to `[]`. A
/// runtime with no directory is Go's nil controller, so the same empty state is the
/// honest answer there rather than a refusal the pane would have to unwrap.
async fn read_peers(State(ctrl): State<Option<Arc<TurnController>>>) -> Response {
    let state = ctrl
        .as_deref()
        .and_then(TurnController::peers)
        .map(|hub| hub.state())
        .unwrap_or_else(PeersState::empty);
    write_json(&state)
}

/// Go's `to`/`text` pair; a field the body omits is the empty string it decodes to.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct SendBody {
    to: String,
    text: String,
}

/// Go `sendPeerMessage` (peers.go:88-113): the grant gate is the router's
/// (`host_grants::GRANT_ROUTES`), and the rest is the directory's own judgement —
/// the name resolves at the sender, and more than one answer is refused, not guessed.
async fn send_peer(State(ctrl): State<Option<Arc<TurnController>>>, request: Request) -> Response {
    let body: SendBody = match read_lenient_bounded(request, SEND_BODY_LIMIT).await {
        Ok(body) => body,
        Err(response) => return response,
    };
    let Some(hub) = ctrl.as_deref().and_then(TurnController::peers) else {
        return refuse_response(
            StatusCode::CONFLICT,
            &Reason::new(CODE_PEER_DISABLED, send_sentence(PeerSendFailure::Disabled)),
        );
    };
    let directory: &dyn PeerDirectory = hub.mail().as_ref();
    match directory.send_peer_message(&body.to, &body.text) {
        Ok(receipt) => write_json(&PeerReceiptView::from(&receipt)),
        Err(err) => send_refusal(&*err),
    }
}

/// Go `refusePeer`: each known reason answers its own status and sentence, and only
/// the arm nothing classified carries the cause, because that is the one the caller
/// cannot already name from the code.
fn send_refusal(err: &(dyn std::error::Error + Send + Sync + 'static)) -> Response {
    let failure = classify_send_error(err);
    if failure == PeerSendFailure::SendFailed {
        return refuse_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            &Reason::with_detail(CODE_PEER_SEND_FAILED, err.to_string()),
        );
    }
    refuse_response(
        send_status(failure),
        &Reason::new(failure.code(), send_sentence(failure)),
    )
}

/// The status half of each `refusePeer` arm (peers.go:139-165).
fn send_status(failure: PeerSendFailure) -> StatusCode {
    match failure {
        PeerSendFailure::Disabled | PeerSendFailure::Ambiguous | PeerSendFailure::Refused => {
            StatusCode::CONFLICT
        }
        PeerSendFailure::Empty | PeerSendFailure::SelfSession => StatusCode::BAD_REQUEST,
        PeerSendFailure::NotFound => StatusCode::NOT_FOUND,
        PeerSendFailure::RateLimited => StatusCode::TOO_MANY_REQUESTS,
        PeerSendFailure::TooLarge => StatusCode::PAYLOAD_TOO_LARGE,
        PeerSendFailure::SendFailed => StatusCode::INTERNAL_SERVER_ERROR,
    }
}

/// The sentence half of the same arms, kept beside the statuses so the pair cannot
/// drift from the code each one is sent with.
fn send_sentence(failure: PeerSendFailure) -> &'static str {
    match failure {
        PeerSendFailure::Disabled => "messages between sessions are not enabled",
        PeerSendFailure::Empty => "a message needs some text",
        PeerSendFailure::NotFound => "no session on this machine answers to that name",
        PeerSendFailure::Ambiguous => "more than one session answers to that name",
        PeerSendFailure::SelfSession => "a session cannot message itself",
        PeerSendFailure::Refused => "that session does not accept messages",
        PeerSendFailure::RateLimited => "too many messages sent in a short time",
        PeerSendFailure::TooLarge => "that message is too long",
        PeerSendFailure::SendFailed => "could not spool the message",
    }
}
