//! The plugin-package routes (`docs/PLUGIN_PACKAGES.md` § Studio HTTP routes):
//! list, plan, install, enable/disable, remove, export, and the extension
//! reload a mutation's `reloadError` note names.
//!
//! Every mutation goes through [`crate::plugin_store`], which proves each
//! package root inside `<home>/plugins` after canonicalization and never
//! follows a symlink. Export has no zip writer in this tree and no dependency
//! was added for one, so it answers a typed `plugin.export_unavailable` after
//! resolving the package and its required environment keys — never a partial
//! archive.

use axum::Router;
use axum::extract::{Path as UrlPath, Request, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::plugin_store::{
    ExtensionsReloadError, PluginError, PluginInstallRequest, PluginRuntime,
};
use crate::refuse::{
    self, BUSY_RELOAD_EXTENSIONS, PLUGIN_EXPORT_UNAVAILABLE, PLUGIN_STATE_UNREADABLE, Reason,
};
use crate::router::{RouterState, write_json};

/// The routes mount on the hub mux beside the appearance family, so they keep
/// the hub's auth and reach status.
pub(crate) fn plugin_routes() -> Router<RouterState> {
    Router::new()
        .route("/plugins", get(list_plugins).fallback(wrong_method))
        .route("/plugins/plan", post(plan_plugin).fallback(wrong_method))
        .route(
            "/plugins/install",
            post(install_plugin).fallback(wrong_method),
        )
        .route(
            "/plugins/enabled",
            post(set_plugin_enabled).fallback(wrong_method),
        )
        .route(
            "/plugins/{name}",
            delete(remove_plugin).fallback(wrong_method),
        )
        .route(
            "/plugins/{name}/export",
            get(export_plugin).fallback(wrong_method),
        )
        .route(
            "/extensions/reload",
            post(reload_extensions).fallback(wrong_method),
        )
}

async fn wrong_method() -> Response {
    refuse::method_not_allowed()
}

async fn list_plugins(State(state): State<RouterState>) -> Response {
    let runtime = state.plugins.clone();
    let outcome = tokio::task::spawn_blocking(move || runtime.list())
        .await
        .unwrap_or_else(|err| std::panic::resume_unwind(err.into_panic()));
    match outcome {
        Ok(packages) => write_json(&packages),
        Err(err) => refusal(err),
    }
}

async fn plan_plugin(State(state): State<RouterState>, request: Request) -> Response {
    let body: PluginInstallRequest = match refuse::decode_body(request.into_body()).await {
        Ok(body) => body,
        Err(_) => return refuse::bad_body(),
    };
    let runtime = state.plugins.clone();
    let outcome = tokio::task::spawn_blocking(move || runtime.plan(&body))
        .await
        .unwrap_or_else(|err| std::panic::resume_unwind(err.into_panic()));
    match outcome {
        Ok(plan) => write_json(&plan),
        Err(err) => refusal(err),
    }
}

async fn install_plugin(State(state): State<RouterState>, request: Request) -> Response {
    let body: PluginInstallRequest = match refuse::decode_body(request.into_body()).await {
        Ok(body) => body,
        Err(_) => return refuse::bad_body(),
    };
    let runtime = state.plugins.clone();
    let outcome = tokio::task::spawn_blocking(move || runtime.install(&body))
        .await
        .unwrap_or_else(|err| std::panic::resume_unwind(err.into_panic()));
    match outcome {
        Ok(plan) => write_json(&plan),
        Err(err) => refusal(err),
    }
}

/// `POST /plugins/enabled`'s body (port/plugin.ts `setPluginEnabled`).
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct EnabledRequest {
    name: String,
    enabled: Option<bool>,
}

/// The fields an enable/disable answers: a reload that failed, when it did.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct EnabledView {
    #[serde(skip_serializing_if = "Option::is_none")]
    reload_error: Option<String>,
}

async fn set_plugin_enabled(State(state): State<RouterState>, request: Request) -> Response {
    let body: EnabledRequest = match refuse::decode_body(request.into_body()).await {
        Ok(body) => body,
        Err(_) => return refuse::bad_body(),
    };
    if body.name.trim().is_empty() {
        return refuse::missing_field("name");
    }
    let Some(enabled) = body.enabled else {
        return refuse::missing_field("enabled");
    };
    let runtime = state.plugins.clone();
    let name = body.name;
    let outcome = tokio::task::spawn_blocking(move || runtime.set_enabled(&name, enabled))
        .await
        .unwrap_or_else(|err| std::panic::resume_unwind(err.into_panic()));
    match outcome {
        Ok(reload_error) => write_json(&EnabledView { reload_error }),
        Err(err) => refusal(err),
    }
}

async fn remove_plugin(
    State(state): State<RouterState>,
    UrlPath(name): UrlPath<String>,
) -> Response {
    let runtime = state.plugins.clone();
    let outcome = tokio::task::spawn_blocking(move || runtime.remove(&name))
        .await
        .unwrap_or_else(|err| std::panic::resume_unwind(err.into_panic()));
    match outcome {
        Ok(plan) => write_json(&plan),
        Err(err) => refusal(err),
    }
}

async fn export_plugin(
    State(state): State<RouterState>,
    UrlPath(name): UrlPath<String>,
) -> Response {
    let runtime: std::sync::Arc<PluginRuntime> = state.plugins.clone();
    let requested = name.clone();
    let outcome = tokio::task::spawn_blocking(move || runtime.export_required_env(&requested))
        .await
        .unwrap_or_else(|err| std::panic::resume_unwind(err.into_panic()));
    match outcome {
        Ok(required) => {
            let reason = Reason::new(
                PLUGIN_EXPORT_UNAVAILABLE,
                "this build has no zip writer, so no package archive was written",
            )
            .with_param("plugin", json!(name))
            .with_param("requiredEnv", json!(required));
            refuse::refuse_response(StatusCode::NOT_IMPLEMENTED, &reason)
        }
        Err(err) => refusal(err),
    }
}

/// Go `reloadExtensionsHTTP` (serve.go:354-360): 204 when the runtime took the
/// reload, 409 naming why it did not. No body — the next turn runs the re-read
/// state, so there is nothing for the caller to render.
async fn reload_extensions(State(state): State<RouterState>) -> Response {
    let runtime = state.plugins.clone();
    let outcome = tokio::task::spawn_blocking(move || runtime.reload_extensions())
        .await
        .unwrap_or_else(|err| std::panic::resume_unwind(err.into_panic()));
    match outcome {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(err) => reload_refusal(err),
    }
}

/// The reload's three answers. `Unwired` is the one host wiring this build has no
/// reloader for, which is a fault in the launch rather than in the request.
pub(crate) fn reload_refusal(err: ExtensionsReloadError) -> Response {
    match err {
        ExtensionsReloadError::Busy => refuse::refuse_response(
            StatusCode::CONFLICT,
            &Reason::new(
                BUSY_RELOAD_EXTENSIONS,
                "cannot reload extensions while active work or background jobs are running",
            ),
        ),
        ExtensionsReloadError::Unreadable => refuse::refuse_response(
            StatusCode::CONFLICT,
            &Reason::new(
                PLUGIN_STATE_UNREADABLE,
                "the installed package state would not read back, so nothing was reloaded",
            ),
        ),
        ExtensionsReloadError::Unwired => refuse::http_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "the extension reload seam is not part of this build",
        ),
    }
}

/// One store refusal as the hub envelope.
fn refusal(err: PluginError) -> Response {
    let mut reason = Reason::new(err.code(), err.message());
    for (key, value) in err.params() {
        reason = reason.with_param(key, value);
    }
    refuse::refuse_response(err.status(), &reason)
}

#[cfg(test)]
#[path = "plugin_routes_tests.rs"]
mod tests;
