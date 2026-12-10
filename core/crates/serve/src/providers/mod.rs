//! The `/providers` family: the model sources this profile can reach.
//!
//! Host-level (hub mux), like `provider_setup`: the catalog and the source list
//! are read before any runtime exists. Writes land on the user config and the
//! credential store; a key never enters the config file and never reaches a
//! response.

use axum::Router;
use axum::response::Response;
use axum::routing::get;

use crate::router::RouterState;

pub(crate) mod check;
pub(crate) mod edit;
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
