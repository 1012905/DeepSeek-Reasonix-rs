//! The three preset reads and the default write (Go `agent_presets.go:19-50`,
//! `:139-153`, `:170-179`).
//!
//! The catalog and one identity's version come off the hub, which resolves the
//! two declaration roots; nothing here opens a path of its own. Go gates the
//! mutations host-side and grant-gated, so this family mounts the reads plus
//! `POST /agent-presets/default` behind the provider-edit grant row, and every
//! other verb on a mounted path answers the typed 405.

use axum::Router;
use axum::extract::{Path, Request, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse as _, Response};
use axum::routing::{get, post};

use reasonix_contract::agentcomposition::CompositionError;
use reasonix_session::model::AgentPresetRefusal;
use reasonix_state::agentpreset::PresetError;
use serde::Deserialize;

use crate::refuse::{
    INTERNAL_FAILED, PRESET_INVALID, PRESET_LOCKED, PRESET_NOT_FOUND, PRESET_READ_ONLY,
    PRESET_UNAVAILABLE, PRESET_WORKSPACE_BOUND, Reason, bad_body, decode_body, refuse_response,
};
use crate::router::{RouterState, method_not_allowed_response, write_json};

/// Go `registerAgentPresetRoutes`' reads, plus `POST /agent-presets/default`.
pub(crate) fn agent_preset_routes() -> Router<RouterState> {
    Router::new()
        .route(
            "/agent-presets",
            get(list_agent_presets).fallback(method_not_allowed_response),
        )
        .route(
            "/agent-presets/{id}",
            get(read_agent_preset).fallback(method_not_allowed_response),
        )
        .route(
            "/agent-presets/{id}/export",
            get(export_agent_preset).fallback(method_not_allowed_response),
        )
        .route(
            "/agent-presets/default",
            post(set_default_agent_preset).fallback(method_not_allowed_response),
        )
}

/// Go `defaultAgentPreset`'s body (`agent_presets.go:139-143`): the absent arm of
/// either field is the zero value Go's unmarshal leaves it at, never a refusal.
#[derive(Deserialize)]
struct DefaultPresetBody {
    #[serde(default)]
    id: String,
    #[serde(default)]
    workspace: bool,
}

/// Go `defaultAgentPreset` (`agent_presets.go:139-153`): the store records the
/// choice and answers 204, because the caller re-reads the catalog for the value
/// rather than trusting one copy of it. The grant gate lives in
/// [`crate::host_grants`], where every gated route is judged from one table.
async fn set_default_agent_preset(State(state): State<RouterState>, request: Request) -> Response {
    let body: DefaultPresetBody = match decode_body(request.into_body()).await {
        Ok(body) => body,
        // Go's error arm is `badBody(w)`: the decode text names types and
        // offsets, which the caller has nothing to act on.
        Err(_) => return bad_body(),
    };
    let hub = state.hub;
    let outcome =
        tokio::task::spawn_blocking(move || hub.set_default_agent_preset(&body.id, body.workspace))
            .await
            .unwrap_or_else(|err| std::panic::resume_unwind(err.into_panic()));
    match outcome {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(refusal) => preset_refusal(refusal),
    }
}

/// Go `GET /agent-presets`: the whole catalog body, built-ins merged with the
/// two scopes and a broken declaration reported as a `Diagnostic`.
async fn list_agent_presets(State(state): State<RouterState>) -> Response {
    let hub = state.hub;
    let outcome = tokio::task::spawn_blocking(move || hub.agent_presets())
        .await
        .unwrap_or_else(|err| std::panic::resume_unwind(err.into_panic()));
    match outcome {
        Ok(catalog) => write_json(&catalog),
        Err(refusal) => preset_refusal(refusal),
    }
}

/// Go `getAgentPreset`: `{definition, revision}` for one listed identity.
async fn read_agent_preset(State(state): State<RouterState>, Path(id): Path<String>) -> Response {
    let hub = state.hub;
    let outcome = tokio::task::spawn_blocking(move || hub.agent_preset(&id))
        .await
        .unwrap_or_else(|err| std::panic::resume_unwind(err.into_panic()));
    match outcome {
        Ok(version) => write_json(&version),
        Err(refusal) => preset_refusal(refusal),
    }
}

/// Go `exportAgentPreset`: the bare `Definition`, the same document `decode`
/// accepts back.
async fn export_agent_preset(State(state): State<RouterState>, Path(id): Path<String>) -> Response {
    let hub = state.hub;
    let outcome = tokio::task::spawn_blocking(move || hub.agent_preset(&id))
        .await
        .unwrap_or_else(|err| std::panic::resume_unwind(err.into_panic()));
    match outcome {
        Ok(version) => write_json(&version.definition),
        Err(refusal) => preset_refusal(refusal),
    }
}

/// Go `compositionError` (agent_presets.go:236-266): the identity decides the
/// status and the code, and only an error this seam cannot classify falls to
/// the internal arm. One mapper, because the family has one answer set.
fn preset_refusal(refusal: AgentPresetRefusal) -> Response {
    match refusal {
        AgentPresetRefusal::NotListed => refused(
            StatusCode::NOT_FOUND,
            PRESET_NOT_FOUND,
            "agent preset not found",
        ),
        AgentPresetRefusal::Store(PresetError::NotFound) => refused(
            StatusCode::NOT_FOUND,
            PRESET_NOT_FOUND,
            "agent preset not found",
        ),
        AgentPresetRefusal::Store(PresetError::ReadOnly) => refused(
            StatusCode::FORBIDDEN,
            PRESET_READ_ONLY,
            "built-in agent preset is read-only",
        ),
        AgentPresetRefusal::Store(PresetError::Composition(error)) => match error {
            CompositionError::Invalid { .. } => refused(
                StatusCode::BAD_REQUEST,
                PRESET_INVALID,
                "invalid agent composition",
            ),
            CompositionError::Unavailable => refused(
                StatusCode::CONFLICT,
                PRESET_UNAVAILABLE,
                "agent composition is unavailable",
            ),
            CompositionError::Locked => refused(
                StatusCode::CONFLICT,
                PRESET_LOCKED,
                "agent composition is locked",
            ),
            CompositionError::WorkspaceBound => refused(
                StatusCode::CONFLICT,
                PRESET_WORKSPACE_BOUND,
                "agent composition is bound to this workspace",
            ),
        },
        // Go's `compositionError` has no arm for a held lock or an identity that
        // changed mid-read, and `POST /agent-presets/default` can produce both:
        // it takes the settings lock. They fall to Go's internal default.
        AgentPresetRefusal::Store(error) => refused(
            StatusCode::INTERNAL_SERVER_ERROR,
            INTERNAL_FAILED,
            &error.to_string(),
        ),
    }
}

fn refused(status: StatusCode, code: &'static str, detail: &str) -> Response {
    refuse_response(status, &Reason::new(code, detail))
}

#[cfg(test)]
#[path = "agent_presets_tests.rs"]
mod tests;
