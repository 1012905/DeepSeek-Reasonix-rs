//! The `/providers` family: the model sources this profile can reach.
//!
//! Host-level (hub mux), like `provider_setup`: the catalog and the source list
//! are read before any runtime exists. Writes land on the user config and the
//! credential store; a key never enters the config file and never reaches a
//! response.

use axum::Router;
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::get;

use reasonix_session::hub::LeaveUnconfigured;

use crate::refuse::{PROVIDER_ACTIVATION_FAILED, Reason, RefuseError};
use crate::router::RouterState;

pub(crate) mod check;
pub(crate) mod edit;
pub(crate) mod health;
pub(crate) mod listing;
pub(crate) mod presets;
pub(crate) mod probe;
pub(crate) mod protocols;
pub(crate) mod save;

pub(crate) use listing::slot_has_key;
pub(crate) use save::write_entry;

pub(crate) fn providers_routes() -> Router<RouterState> {
    Router::new()
        .route(
            "/providers",
            get(listing::list).post(save::save).fallback(wrong_method),
        )
        .merge(protocols::routes())
        .merge(probe::routes())
        .merge(presets::routes())
        .merge(edit::routes())
        .merge(check::routes())
        .merge(health::routes())
}

/// The ref a freshly saved source is selected by: its default model, or its
/// first when none is marked (Go `firstModelRef`).
pub(crate) fn first_model_ref(entry: &reasonix_config::ProviderEntry) -> String {
    let models = entry.model_list();
    let Some(first) = models.first() else {
        return String::new();
    };
    let declared = entry.default.trim();
    let model = if !declared.is_empty() && models.iter().any(|listed| listed == declared) {
        declared
    } else {
        first.as_str()
    };
    format!("{}/{}", entry.name, model)
}

/// Go `leaveNoProvider`: a runtime that opened on the placeholder moves to the
/// source just saved. Anywhere else a saved provider is picked up from disk at
/// the next switch, so nothing is done. The save is already on disk, so a
/// source the host could not activate is a typed refusal naming what stayed
/// behind — never a silent success.
#[allow(clippy::result_large_err)] // the typed boundary error is shared, not boxed per call
pub(crate) fn leave_no_provider(state: &RouterState, model_ref: &str) -> Result<(), RefuseError> {
    let runtime = match state.hub.leave_unconfigured(model_ref) {
        LeaveUnconfigured::NothingToMove => return Ok(()),
        LeaveUnconfigured::Unresolved { .. } => {
            tracing::warn!("serve: no source resolved for {model_ref}; the placeholder stays");
            String::new()
        }
        LeaveUnconfigured::Moved(outcomes) => {
            let Some((id, Err(refusal))) =
                outcomes.into_iter().find(|(_, outcome)| outcome.is_err())
            else {
                return Ok(());
            };
            tracing::warn!(
                "serve: runtime {} could not move onto {model_ref}: {refusal}",
                id.0
            );
            id.0
        }
    };
    Err(RefuseError::Coded {
        status: StatusCode::INTERNAL_SERVER_ERROR,
        reason: Reason::new(
            PROVIDER_ACTIVATION_FAILED,
            "the source was saved, but an open conversation could not be moved onto it",
        )
        .with_param("modelRef", model_ref)
        .with_param("runtime", runtime),
    })
}

pub(crate) async fn wrong_method() -> Response {
    crate::refuse::method_not_allowed()
}

/// The user config this family reads, or the built-in defaults when the profile
/// resolves no writable path.
pub(crate) fn load_config(path: &std::path::Path) -> reasonix_config::Config {
    if path.as_os_str().is_empty() {
        return reasonix_config::Config::builtin_defaults();
    }
    reasonix_config::Config::load(&[path.to_path_buf()])
        .unwrap_or_else(|_| reasonix_config::Config::builtin_defaults())
}

#[cfg(test)]
#[path = "family_tests.rs"]
mod tests;
