//! The `/share` family's mount: the seven paths Go's `registerShareRoutes`
//! registers on the bare mux, merged only behind a share — Go's nil `Share`
//! returned before any of them existed, and a serve boot with no window door
//! keeps that shape. The machine itself is `device_share.rs`.
//!
//! `/share/remember` is one path carrying Go's two handlers, and the census
//! counts the path once. Two arms stay refused by design: `/share/offer` names
//! the unadmitted QR encoder, and the two config writes answer
//! `share.not_persisted` because `[serve]` has no rendering half.
//! `/share/cloud-offer` stays unmounted — no relay is wired here and the shell
//! never calls it, so mounting it would manufacture an `undriven` ports row.

use axum::Router;
use axum::extract::{Request, State};
use axum::http::HeaderValue;
use axum::http::header::CACHE_CONTROL;
use axum::response::Response;
use axum::routing::{get, post};

use crate::device_share::{
    DeviceShare, OpenBody, PortBody, RememberBody, RevokeBody, ShareError, gate_id, gate_ip,
    gate_port, gate_remember, share_state_path,
};
use crate::refuse::{bad_body, decode_body};
use crate::router::{RouterState, method_not_allowed_response, write_json};

/// Go `registerShareRoutes`: seven paths, host-side, absent with no share. The
/// composition root merges this family conditionally, like the updater.
pub(crate) fn share_routes() -> Router<RouterState> {
    Router::new()
        .route(
            "/share",
            get(share_status).fallback(method_not_allowed_response),
        )
        .route(
            "/share/open",
            post(share_open).fallback(method_not_allowed_response),
        )
        .route(
            "/share/close",
            post(share_close).fallback(method_not_allowed_response),
        )
        .route(
            "/share/remember",
            get(share_remember_get)
                .post(share_remember_save)
                .fallback(method_not_allowed_response),
        )
        .route(
            "/share/port",
            post(share_port_set).fallback(method_not_allowed_response),
        )
        .route(
            "/share/offer",
            post(share_offer).fallback(method_not_allowed_response),
        )
        .route(
            "/share/revoke",
            post(share_revoke).fallback(method_not_allowed_response),
        )
}

/// Go sets `no-store` on the status, offer, and cloud-offer reads before the
/// handler body runs, so even a refusal is written uncacheable.
fn no_store(mut response: Response) -> Response {
    response
        .headers_mut()
        .insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

/// The family merges only when a share exists, so this arm answers a router
/// assembled out of contract, never a panic: a closed door, not a symptom.
fn unmounted() -> Response {
    ShareError::Closed.to_response()
}

async fn share_status(State(state): State<RouterState>) -> Response {
    let Some(share) = state.share.as_ref() else {
        return unmounted();
    };
    no_store(write_json(&share.status()))
}

/// Go `shareOpen` decodes before it gates; a body that will not parse is the
/// tree's `bad_body` arm, as the landed machine's handoff records.
async fn share_open(State(state): State<RouterState>, request: Request) -> Response {
    let Some(share) = state.share.as_ref() else {
        return unmounted();
    };
    let body = match decode_body::<OpenBody>(request.into_body()).await {
        Ok(body) => body,
        Err(_) => return bad_body(),
    };
    let ip = match gate_ip(body) {
        Ok(ip) => ip,
        Err(refusal) => return refusal,
    };
    match share.open(&ip).await {
        Ok(status) => write_json(&status),
        Err(error) => error.to_response(),
    }
}

async fn share_close(State(state): State<RouterState>) -> Response {
    let Some(share) = state.share.as_ref() else {
        return unmounted();
    };
    write_json(&share.close().await)
}

async fn share_remember_get(State(state): State<RouterState>) -> Response {
    let Some(share) = state.share.as_ref() else {
        return unmounted();
    };
    write_json(&serde_json::json!({ "remember": share.remembers() }))
}

/// Go `shareRememberSave` answers the switch it stored, not a re-read, and
/// this build's switch refuses before anything could flip (Go's write through
/// `SetRemember` revokes on the way; the refusal means it never gets there).
async fn share_remember_save(State(state): State<RouterState>, request: Request) -> Response {
    let Some(share) = state.share.as_ref() else {
        return unmounted();
    };
    let body = match decode_body::<RememberBody>(request.into_body()).await {
        Ok(body) => body,
        Err(_) => return bad_body(),
    };
    let on = match gate_remember(body) {
        Ok(on) => on,
        Err(refusal) => return refusal,
    };
    let state_path = share_state_path();
    match share.set_remember(
        on,
        &state.config_path,
        &state.config_binding,
        Some(&state_path),
    ) {
        Ok(()) => write_json(&serde_json::json!({ "remember": on })),
        Err(error) => error.to_response(),
    }
}

/// Go `shareSetPort` answers the full `Status()` after the write, so the shell
/// repaints the panel from one response.
async fn share_port_set(State(state): State<RouterState>, request: Request) -> Response {
    let Some(share) = state.share.as_ref() else {
        return unmounted();
    };
    let body = match decode_body::<PortBody>(request.into_body()).await {
        Ok(body) => body,
        Err(_) => return bad_body(),
    };
    let port = match gate_port(body) {
        Ok(port) => port,
        Err(refusal) => return refusal,
    };
    match share.set_port(port, &state.config_path, &state.config_binding) {
        Ok(()) => write_json(&share.status()),
        Err(error) => error.to_response(),
    }
}

/// The QR arm: the code exists (`pairing_link`), its drawing half does not.
async fn share_offer(State(_state): State<RouterState>) -> Response {
    no_store(DeviceShare::offer_refusal())
}

async fn share_revoke(State(state): State<RouterState>, request: Request) -> Response {
    let Some(share) = state.share.as_ref() else {
        return unmounted();
    };
    let body = match decode_body::<RevokeBody>(request.into_body()).await {
        Ok(body) => body,
        Err(_) => return bad_body(),
    };
    let id = match gate_id(body) {
        Ok(id) => id,
        Err(refusal) => return refusal,
    };
    if !share.revoke(&id) {
        return DeviceShare::unknown_device(&id);
    }
    write_json(&share.status())
}
