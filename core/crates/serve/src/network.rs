//! The network pane's two verbs (Go `serve/network.go:14,:19`, registered at
//! `hub_settings.go:31-32`): the read projects the stored proxy settings with
//! every credential masked, and the write composes them back through the user
//! config. `POST /network/diagnose` (`hub_settings.go:33`) is deliberately not
//! mounted here — Go's diagnose is a live-probe machine (`internal/base/netclient`,
//! 4 non-test files / 681 LOC) whose `Diagnose` and `Probe` this kernel ports
//! neither, so an empty probe list would read as a ported feature.
//!
//! The secret rides the user config, exactly where Go writes it
//! (`control/network.go:72-81`) and where `reasonix-config` already reads it back
//! (`[network.proxy].password`): no route through the provider API-key
//! credentials file exists here, because a second place a password lands is a
//! second place it can leak.

use std::path::Path;

use axum::Router;
use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::get;
use serde::Deserialize;

use reasonix_config::{Config, NetworkSettings};

use crate::refuse::{self, Reason, read_lenient, refuse_response, save_refusal};
use crate::router::{RouterState, method_not_allowed_response, write_json};

/// Go's `registerMachineSettingsRoutes` proxy block: the read and the save, on
/// the machine mux, so a window with no runtime open still answers them.
pub(crate) fn network_routes() -> Router<RouterState> {
    Router::new().route(
        "/network",
        get(read_network)
            .post(save_network)
            .fallback(method_not_allowed_response),
    )
}

/// Go's fallback sentence for a config it cannot read (`control/network.go:37-40`).
const UNREADABLE: &str = "读不到配置";

/// Go's `config.Load` skips an absent file and fails only when the path cannot
/// be resolved or read, so the strict loader is its counterpart. Divergence: Go
/// warns and answers defaults for bytes that will not parse; this pane says so.
fn settings_at(path: &Path) -> NetworkSettings {
    match Config::load_strict(&[path]) {
        Ok(config) => config.network_settings(&config.default_model),
        Err(_) => NetworkSettings {
            mode: reasonix_config::ProxyMode::Auto.as_str().to_owned(),
            effective: UNREADABLE.to_owned(),
            ..NetworkSettings::default()
        },
    }
}

async fn read_network(State(state): State<RouterState>) -> Response {
    let (path, _) = state.appearance.config_target();
    write_json(&settings_at(path))
}

/// The body carries the pane's fields plus the two arms the settings themselves
/// cannot state: a password to store, and a request to drop the stored one.
#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct SaveBody {
    #[serde(flatten)]
    settings: NetworkSettings,
    password: String,
    clear_password: bool,
}

async fn save_network(State(state): State<RouterState>, request: Request<Body>) -> Response {
    let body = match read_lenient::<SaveBody>(request).await {
        Ok(body) => body,
        Err(refusal) => return refusal,
    };
    let (path, binding) = state.appearance.config_target();
    let _guard = state.appearance.write_lock();
    let mut config = Config::load_for_edit(path);
    // Go folds both answers into 400 `network.rejected`
    // (`serve/network.go:29-31`); a write the file refused is not the user's
    // mistake, so it keeps the shared save-failure identity instead.
    if let Err(error) =
        config.apply_network_input(&body.settings, &body.password, body.clear_password)
    {
        let detail = reasonix_config::redact_proxy_url(&error.to_string());
        return refuse_response(
            StatusCode::BAD_REQUEST,
            &Reason::with_detail(refuse::NETWORK_REJECTED, detail),
        );
    }
    if let Err(error) = config.save_to_in(binding, path) {
        return save_refusal(refuse::SETTINGS_SAVE_FAILED, &error);
    }
    write_json(&settings_at(path))
}

#[cfg(test)]
#[path = "network_tests.rs"]
mod tests;
