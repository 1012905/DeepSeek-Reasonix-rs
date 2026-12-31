//! The `/remotes*` family, mounted so each path answers Go's unconfigured-arm
//! refusal instead of the hub's fallthrough.
//!
//! Go registers sixteen verbs over fifteen paths on `hostMux` — twelve at
//! `hub.go:560-572` plus the four `/remotes/{host}/sessions/*` verbs at
//! `remote_session_flags.go:9-12` — and every handler opens with
//! `h.opts.Remote == nil` → `refuseNoRemote`. This kernel wires no remote
//! manager at all, so that gate is the whole handler: fourteen of the fifteen
//! paths are ported as that answer, and the machine behind them is not
//! (HOST-072).
//!
//! `GET /remotes/wsl` is the one path Go does not gate there: it asks `wsl.exe`
//! and answers `200 {available:false}` when the machine has none. This build
//! resolves no `wsl.exe` at all — `platform::wsl::WslLauncher` takes the path
//! from a caller that does not exist, and no arm constructs it — so the honest
//! answer is the family's own refusal, not a machine fact never asked. The shell
//! reads a refusal and `available:false` alike (`Remotes.vue:76`,
//! `data-remote-hosts.vue:47`), so nothing draws a WSL choice either way.
//!
//! `GET /remotes/{host}/tree` stays unmounted: its only call site is built into a
//! variable before `fetch`, so the ports scanner cannot see it and mounting the
//! path would create an `undriven` row the shrinking baseline cannot absorb.

use axum::Router;
use axum::body::to_bytes;
use axum::extract::Request;
use axum::response::Response;
use axum::routing::{get, post};
use serde_json::Value;

use crate::refuse::{BODY_LIMIT, bad_body, no_remote};
use crate::router::{RouterState, method_not_allowed_response};

/// Go's `hostMux` remote family. `/remotes` carries both verbs because Go
/// registers `GET` (`listRemoteHosts`) and `POST` (`saveRemoteHost`) there. The
/// book is writable now (HOST-081) but no manager reads it here, so every arm
/// still answers Go's unconfigured refusal.
pub(crate) fn remote_routes() -> Router<RouterState> {
    Router::new()
        .route(
            "/remotes",
            get(refuse_remotes)
                .post(refuse_remotes)
                .fallback(method_not_allowed_response),
        )
        .route(
            "/remotes/candidates",
            get(refuse_remotes).fallback(method_not_allowed_response),
        )
        .route(
            "/remotes/wsl",
            get(refuse_remotes).fallback(method_not_allowed_response),
        )
        .route(
            "/remotes/{host}/dirs",
            get(refuse_remotes).fallback(method_not_allowed_response),
        )
        .route(
            "/remotes/{host}/probe",
            get(refuse_remotes).fallback(method_not_allowed_response),
        )
        .route(
            "/remotes/{host}/workspaces",
            post(refuse_remotes).fallback(method_not_allowed_response),
        )
        .route(
            "/remotes/{host}/workspaces/remove",
            post(refuse_remotes).fallback(method_not_allowed_response),
        )
        .route(
            "/remotes/{host}/place",
            post(refuse_remotes).fallback(method_not_allowed_response),
        )
        .route(
            "/remotes/{host}/sessions/archive",
            post(refuse_remotes).fallback(method_not_allowed_response),
        )
        .route(
            "/remotes/{host}/sessions/pin",
            post(refuse_remotes).fallback(method_not_allowed_response),
        )
        .route(
            "/remotes/{host}/sessions/remove",
            post(refuse_remotes).fallback(method_not_allowed_response),
        )
        .route(
            "/remotes/{host}/sessions/viewed",
            post(refuse_remotes).fallback(method_not_allowed_response),
        )
        .route(
            "/remotes/remove",
            post(refuse_remotes).fallback(method_not_allowed_response),
        )
        .route(
            "/remotes/open",
            post(open_remote_runtime).fallback(method_not_allowed_response),
        )
}

/// Go's gate-first handlers: each reads `h.opts.Remote` before it decodes, so
/// the body never decides the answer and is never read at all.
async fn refuse_remotes() -> Response {
    no_remote()
}

/// Go `openRemoteRuntime` (hub_remote.go:299-307) decodes before it gates, so a
/// malformed body is the 400 arm and a readable one the 501. The order is the
/// whole of what this verb ports: no field past the gate is read.
async fn open_remote_runtime(request: Request) -> Response {
    match read_remote_body(request).await {
        Ok(_body) => no_remote(),
        Err(refusal) => refusal,
    }
}

/// Go `decodeRemoteBody` (remote_request.go:13-25): the 64KiB cap, one JSON
/// value, and a second value after it refused. The tree's lenient reader drops
/// trailing bytes, so the family keeps its own bound; the target is Go's struct,
/// which a bare `null` folds into a zero request and an array or scalar refuses.
#[allow(clippy::result_large_err)] // the refusal is a response, not a boxed error
async fn read_remote_body(request: Request) -> Result<Value, Response> {
    let Ok(raw) = to_bytes(request.into_body(), BODY_LIMIT).await else {
        return Err(bad_body());
    };
    let mut de = serde_json::Deserializer::from_slice(&raw);
    let Ok(body) = serde::de::Deserialize::deserialize(&mut de) else {
        return Err(bad_body());
    };
    if !matches!(body, Value::Object(_) | Value::Null) || de.end().is_err() {
        return Err(bad_body());
    }
    Ok(body)
}

#[cfg(test)]
#[path = "remote_tests.rs"]
mod tests;
