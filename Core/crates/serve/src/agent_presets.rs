//! The three preset reads (Go `agent_presets.go:19-49`, `:170-179`).
//!
//! The catalog and one identity's version come off the hub, which resolves the
//! two declaration roots; nothing here opens a path of its own. Go gates the
//! mutations host-side and grant-gated, so this family mounts the reads alone
//! and every other verb on a mounted path answers the typed 405.

use axum::Router;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::get;

use reasonix_contract::agentcomposition::CompositionError;
use reasonix_session::model::AgentPresetRefusal;
use reasonix_state::agentpreset::PresetError;

use crate::refuse::{
    INTERNAL_FAILED, PRESET_INVALID, PRESET_LOCKED, PRESET_NOT_FOUND, PRESET_READ_ONLY,
    PRESET_UNAVAILABLE, PRESET_WORKSPACE_BOUND, Reason, refuse_response,
};
use crate::router::{RouterState, method_not_allowed_response, write_json};

/// Go `registerAgentPresetRoutes`' read half.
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
        // No read in this family takes a declaration lock, so the store's lock
        // and identity-change arms only answer when a caller drives the store
        // directly; the read seam reports them the way Go reports an error it
        // has no arm for.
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
