//! Runtime memory suggestions and proactive settings (Go memory_suggest.go).

use std::path::PathBuf;
use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use serde::Deserialize;
use serde::Serialize;

use reasonix_session::memory::{FilesystemMemoryStore, MemorySuggestionError};

use crate::refuse::{Reason, RefuseError, refuse_response};
use crate::router::write_json;

#[derive(Clone)]
pub(crate) struct MemoryRouteState {
    memory: Option<Arc<FilesystemMemoryStore>>,
    config_path: PathBuf,
}

pub(crate) fn memory_routes(
    memory: Option<Arc<FilesystemMemoryStore>>,
    config_path: PathBuf,
) -> Router {
    Router::new()
        .route(
            "/memory/suggestions",
            get(list_suggestions).fallback(wrong_method),
        )
        .route(
            "/memory/suggestions/accept",
            post(accept_suggestion).fallback(wrong_method),
        )
        .route(
            "/memory/suggestions/dismiss",
            post(dismiss_suggestion).fallback(wrong_method),
        )
        .route(
            "/memory/proactive",
            get(proactive_settings)
                .post(save_proactive)
                .fallback(wrong_method),
        )
        .with_state(MemoryRouteState {
            memory,
            config_path,
        })
}

async fn wrong_method() -> impl IntoResponse {
    crate::refuse::method_not_allowed()
}

#[derive(Serialize)]
struct SuggestionEntry {
    id: String,
    name: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    title: String,
    description: String,
    body: String,
    #[serde(rename = "type", skip_serializing_if = "String::is_empty")]
    fact_type: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    scope: String,
    at: String,
}

impl SuggestionEntry {
    fn from(suggestion: &reasonix_session::memory::MemorySuggestion) -> Self {
        Self {
            id: suggestion.id.clone(),
            name: suggestion.memory.name.clone(),
            title: suggestion.memory.title.clone(),
            description: suggestion.memory.description.clone(),
            body: String::from_utf8_lossy(suggestion.memory.body.as_bytes()).into_owned(),
            fact_type: suggestion.memory.fact_type.as_str().to_owned(),
            scope: suggestion
                .memory
                .scope
                .map(|scope| scope.as_str().to_owned())
                .unwrap_or_default(),
            at: suggestion.at.format("%Y-%m-%dT%H:%M:%SZ").to_string(),
        }
    }
}

#[derive(Serialize)]
struct Suggestions<'a> {
    suggestions: &'a [SuggestionEntry],
}

async fn list_suggestions(State(state): State<MemoryRouteState>) -> Response {
    let Some(memory) = state.memory else {
        return store_unavailable();
    };
    let entries = memory
        .memory_suggestions()
        .iter()
        .map(SuggestionEntry::from)
        .collect::<Vec<_>>();
    write_json(&Suggestions {
        suggestions: &entries,
    })
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct AcceptBody {
    id: String,
    title: Option<String>,
    description: Option<String>,
    body: Option<String>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct IdBody {
    id: String,
}

fn parse_body<T: serde::de::DeserializeOwned>(raw: &[u8]) -> Option<T> {
    let mut de = serde_json::Deserializer::from_slice(raw);
    serde_ignored::deserialize(&mut de, |_| {}).ok()
}

async fn body_bytes(request: Request<Body>, limit: usize) -> Option<Vec<u8>> {
    axum::body::to_bytes(request.into_body(), limit)
        .await
        .ok()
        .map(|bytes| bytes.to_vec())
}

async fn accept_suggestion(
    State(state): State<MemoryRouteState>,
    request: Request<Body>,
) -> Response {
    let Some(raw) = body_bytes(request, usize::MAX).await else {
        return crate::refuse::missing_field("id");
    };
    let Some(body) = parse_body::<AcceptBody>(&raw) else {
        return crate::refuse::missing_field("id");
    };
    let id = body.id.trim();
    if id.is_empty() {
        return crate::refuse::missing_field("id");
    }
    let Some(memory) = state.memory else {
        return store_unavailable();
    };
    let mut edited = None;
    if body.title.is_some() || body.description.is_some() || body.body.is_some() {
        let Some(suggestion) = memory
            .memory_suggestions()
            .into_iter()
            .find(|item| item.id == id)
        else {
            return crate::refuse::not_found("memory suggestion", id);
        };
        let mut fact = suggestion.memory;
        if let Some(title) = body.title {
            fact.title = title.trim().to_owned();
        }
        if let Some(description) = body.description {
            fact.description = description.trim().to_owned();
        }
        if let Some(body) = body.body {
            fact.body = body.as_bytes().to_vec().into();
        }
        if fact.description.is_empty()
            || String::from_utf8_lossy(fact.body.as_bytes())
                .trim()
                .is_empty()
        {
            return crate::refuse::bad_value("description and body", &["non-empty"]);
        }
        edited = Some(fact);
    }
    match memory.accept_memory_suggestion(id, edited) {
        Ok(path) => write_json(&serde_json::json!({"path": path})),
        Err(MemorySuggestionError::NotFound(_)) => {
            crate::refuse::not_found("memory suggestion", id)
        }
        Err(error) => memory_save_failed("memory.save_failed", &error),
    }
}

async fn dismiss_suggestion(
    State(state): State<MemoryRouteState>,
    request: Request<Body>,
) -> Response {
    let Some(raw) = body_bytes(request, usize::MAX).await else {
        return crate::refuse::missing_field("id");
    };
    let Some(body) = parse_body::<IdBody>(&raw) else {
        return crate::refuse::missing_field("id");
    };
    let id = body.id.trim();
    if id.is_empty() {
        return crate::refuse::missing_field("id");
    }
    let Some(memory) = state.memory else {
        return store_unavailable();
    };
    match memory.dismiss_memory_suggestion(id) {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(MemorySuggestionError::NotFound(_)) => {
            crate::refuse::not_found("memory suggestion", id)
        }
        Err(error) => memory_save_failed("memory.store_unavailable", &error),
    }
}

#[derive(Serialize)]
struct ProactiveSettings {
    mode: String,
    path: String,
}

async fn proactive_settings(State(state): State<MemoryRouteState>) -> Response {
    match settings(&state.config_path) {
        Ok(settings) => write_json(&settings),
        Err(error) => config_save_failed("memory.proactive_load_failed", &error),
    }
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct ProactiveBody {
    mode: String,
}

async fn save_proactive(State(state): State<MemoryRouteState>, request: Request<Body>) -> Response {
    let Some(raw) = body_bytes(request, 1 << 10).await else {
        return crate::refuse::bad_body();
    };
    let Some(body) = parse_body::<ProactiveBody>(&raw) else {
        return crate::refuse::bad_body();
    };
    if !matches!(body.mode.as_str(), "ask" | "auto" | "off") {
        return crate::refuse::bad_value("mode", &["ask", "auto", "off"]);
    }
    let Some(memory) = state.memory else {
        return store_unavailable();
    };
    if let Err(error) = reasonix_config::save_memory_proactive(&state.config_path, &body.mode) {
        return config_save_failed("memory.proactive_save_failed", &error);
    }
    memory.set_ask_before_remember(body.mode == "ask");
    match settings(&state.config_path) {
        Ok(settings) => write_json(&settings),
        Err(error) => config_save_failed("memory.proactive_load_failed", &error),
    }
}

fn settings(
    path: &std::path::Path,
) -> Result<ProactiveSettings, reasonix_config::MemoryConfigError> {
    let mode = reasonix_config::load_memory_proactive(path)?.unwrap_or_else(|| "ask".to_owned());
    Ok(ProactiveSettings {
        mode,
        path: path.to_string_lossy().into_owned(),
    })
}

fn store_unavailable() -> Response {
    refuse_response(
        StatusCode::SERVICE_UNAVAILABLE,
        &Reason::new(
            "memory.store_unavailable",
            "the memory store is unavailable",
        ),
    )
}

fn save_failed(code: &'static str, error: &dyn std::error::Error) -> Response {
    refuse_response(
        StatusCode::INTERNAL_SERVER_ERROR,
        &Reason::new(code, error.to_string()).with_param("detail", error.to_string()),
    )
}

/// Go `saveFailed` for a memory-store write: a directory that could not be
/// listed and one unreadable fact file keep their own codes (fail.go
/// `memoryReadReason`); anything else is this panel's rejection with the
/// kernel's words as the detail a reader acts on.
fn memory_save_failed(code: &'static str, error: &MemorySuggestionError) -> Response {
    if let MemorySuggestionError::Store(store_error) = error {
        let read = match store_error {
            reasonix_state::memory::Error::DirectoryRead(_) => Some("memory.directory_unreadable"),
            reasonix_state::memory::Error::FactRead(_) => Some("memory.fact_unreadable"),
            _ => None,
        };
        if let Some(read_code) = read {
            return crate::refuse::write_err(
                StatusCode::INTERNAL_SERVER_ERROR,
                &RefuseError::MemoryRead {
                    code: read_code,
                    message: error.to_string(),
                },
            );
        }
    }
    save_failed(code, error)
}

/// Go `saveFailed` for a settings write: a config file the kernel could not
/// read is `config.unparsed` wherever it surfaces, with the position and
/// repair a reader has to look at; anything else is the panel's own rejection.
fn config_save_failed(code: &'static str, error: &reasonix_config::MemoryConfigError) -> Response {
    if let reasonix_config::MemoryConfigError::Parse { path, source } = error {
        let problem =
            reasonix_config::as_unparsed_file(path, source, reasonix_config::RECOVERED_DEFAULTS);
        return crate::refuse::write_err(
            StatusCode::INTERNAL_SERVER_ERROR,
            &RefuseError::UnparsedConfig {
                path: problem.path,
                line: problem.line as i64,
                excerpt: problem.excerpt,
                repair: problem.repair,
                recovered: problem.recovered,
                message: error.to_string(),
            },
        );
    }
    save_failed(code, error)
}

#[cfg(test)]
#[path = "memory_tests.rs"]
mod tests;
