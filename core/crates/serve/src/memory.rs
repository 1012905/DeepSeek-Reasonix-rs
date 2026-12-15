//! Runtime memory suggestions and proactive settings (Go memory_suggest.go).

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::extract::{Query, Request, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use chrono::{DateTime, Utc};
use serde::Deserialize;
use serde::Serialize;

use reasonix_session::memory::{FilesystemMemoryStore, MemorySuggestionError};
use reasonix_session::turns::TurnController;
use reasonix_state::memory::{
    Activation, Error as StoreError, FactType, Memory, normalize_activation, normalize_fact_scope,
    normalize_galaxy, normalize_importance, normalize_type, resolve_activation,
};

use crate::refuse::{Reason, RefuseError, refuse_response};
use crate::router::write_json;

#[derive(Clone)]
pub(crate) struct MemoryRouteState {
    memory: Option<Arc<FilesystemMemoryStore>>,
    config_path: PathBuf,
    // The recall the last turn recorded is the controller's, not the store's.
    controller: Option<Arc<TurnController>>,
}

pub(crate) fn memory_routes(
    memory: Option<Arc<FilesystemMemoryStore>>,
    config_path: PathBuf,
    ctrl: Option<Arc<TurnController>>,
) -> Router {
    Router::new()
        .route("/memory", get(list_memories).fallback(wrong_method))
        .route("/memory/save", post(save_memory).fallback(wrong_method))
        .route("/memory/forget", post(forget_memory).fallback(wrong_method))
        .route(
            "/memory/confirm",
            post(confirm_memory).fallback(wrong_method),
        )
        .route(
            "/memory/revisions",
            get(list_revisions).fallback(wrong_method),
        )
        .route(
            "/memory/restore",
            post(restore_memory).fallback(wrong_method),
        )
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
            controller: ctrl,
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

/// Go `omitempty` on the numeric and boolean halves of a memory entry.
fn is_zero(value: &i64) -> bool {
    *value == 0
}

fn is_false(value: &bool) -> bool {
    !*value
}

fn is_blank_str(value: &&str) -> bool {
    value.is_empty()
}

/// Go `memoryEntry`: one saved fact as the panel reads it. Identity and
/// wording are what both the live listing and a revision carry; the retention
/// fields describe the fact as it stands now, so only the listing sets them.
#[derive(Default, Serialize)]
struct MemoryEntry {
    name: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    title: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    description: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    body: String,
    #[serde(rename = "type", skip_serializing_if = "String::is_empty")]
    fact_type: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    scope: String,
    activation: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    path: String,
    #[serde(skip_serializing_if = "is_zero")]
    revision: i64,
    #[serde(rename = "createdAt", skip_serializing_if = "String::is_empty")]
    created_at: String,
    #[serde(rename = "updatedAt", skip_serializing_if = "String::is_empty")]
    updated_at: String,
    #[serde(skip_serializing_if = "is_false")]
    expired: bool,
    #[serde(rename = "usedLastTurn", skip_serializing_if = "is_false")]
    used_last_turn: bool,
    #[serde(skip_serializing_if = "String::is_empty")]
    why: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    galaxy: String,
    #[serde(skip_serializing_if = "is_zero")]
    importance: i64,
    #[serde(skip_serializing_if = "String::is_empty")]
    state: String,
    #[serde(skip_serializing_if = "is_zero")]
    uses: i64,
    #[serde(rename = "lastUsedAt", skip_serializing_if = "String::is_empty")]
    last_used_at: String,
    #[serde(rename = "clearForDays", skip_serializing_if = "is_zero")]
    clear_for_days: i64,
    #[serde(rename = "noDecay", skip_serializing_if = "is_false")]
    no_decay: bool,
    #[serde(rename = "new", skip_serializing_if = "is_false")]
    new: bool,
}

/// Go `stamp`: a fact's day, never a time the panel would have to parse.
fn day(at: Option<DateTime<Utc>>) -> String {
    at.map_or_else(String::new, |at| at.format("%Y-%m-%d").to_string())
}

impl MemoryEntry {
    fn identity(memory: &Memory) -> Self {
        Self {
            name: memory.name.clone(),
            title: memory.title.clone(),
            description: memory.description.clone(),
            body: String::from_utf8_lossy(memory.body.as_bytes()).into_owned(),
            fact_type: memory.fact_type.as_str().to_owned(),
            scope: memory
                .scope
                .map(|scope| scope.as_str().to_owned())
                .unwrap_or_default(),
            activation: resolve_activation(memory).as_str().to_owned(),
            revision: memory.revision,
            created_at: day(memory.created_at),
            updated_at: day(memory.updated_at),
            ..Self::default()
        }
    }

    fn live(self, memory: &Memory, now: DateTime<Utc>) -> Self {
        Self {
            expired: memory.expires_at.is_some_and(|at| at < now),
            galaxy: memory.galaxy.clone(),
            importance: memory.resolved_importance(),
            state: memory.retention_state(now).as_str().to_owned(),
            uses: memory.uses,
            last_used_at: day(memory.last_used_at),
            clear_for_days: memory.clear_for_days(now),
            no_decay: memory.no_decay(),
            new: memory.awaiting_review(now),
            ..self
        }
    }
}

/// Go `unreadableMemory`: a fact that is present but could not be read is
/// reported beside the catalog, so a store never reads as one that held nothing.
#[derive(Serialize)]
struct UnreadableMemory {
    name: String,
    path: String,
    error: String,
}

impl From<&reasonix_state::memory::FactReadError> for UnreadableMemory {
    fn from(error: &reasonix_state::memory::FactReadError) -> Self {
        Self {
            name: error.name(),
            path: error.path.to_string_lossy().into_owned(),
            error: error.to_string(),
        }
    }
}

#[derive(Serialize)]
struct MemoryCatalog<'a> {
    memories: &'a [MemoryEntry],
    unreadable: &'a [UnreadableMemory],
    #[serde(rename = "recallQuery")]
    recall_query: &'a str,
    #[serde(rename = "indexPath", skip_serializing_if = "is_blank_str")]
    index_path: &'a str,
}

fn store_of(state: &MemoryRouteState) -> Option<&reasonix_state::memory::Store> {
    state.memory.as_ref().map(|store| store.state_store())
}

/// The name every memory verb is keyed by: a body that cannot be read or has
/// none is the same refusal, as in Go's decode-and-trim branch.
#[derive(Default, Deserialize)]
#[serde(default)]
struct NameBody {
    name: String,
}

async fn named_body(request: Request<Body>) -> Option<String> {
    let raw = body_bytes(request, usize::MAX).await?;
    let body = parse_body::<NameBody>(&raw)?;
    let name = body.name.trim();
    (!name.is_empty()).then_some(name.to_owned())
}

async fn list_memories(State(state): State<MemoryRouteState>) -> Response {
    let Some(store) = store_of(&state) else {
        return write_json(&MemoryCatalog {
            memories: &[],
            unreadable: &[],
            recall_query: "",
            index_path: "",
        });
    };
    let recall = state
        .controller
        .as_ref()
        .and_then(|controller| controller.last_memory_recall());
    let mut used: HashMap<String, String> = HashMap::new();
    if let Some(recall) = recall.as_ref() {
        for hit in &recall.hits {
            used.insert(hit.memory.name.clone(), hit.reason.trim().to_owned());
        }
    }
    let now = Utc::now();
    let report = match store.list_active() {
        Ok(report) => report,
        Err(error) => return store_refusal(StatusCode::INTERNAL_SERVER_ERROR, &error),
    };
    let mut memories: Vec<MemoryEntry> = Vec::with_capacity(report.facts.len());
    for fact in &report.facts {
        let scope = normalize_fact_scope(fact.resolved_scope().as_str());
        let reference = format!("{}/{}.md", scope.as_str(), fact.name);
        let path = match store.path(&reference) {
            Ok(path) => path,
            Err(error) => return store_refusal(StatusCode::INTERNAL_SERVER_ERROR, &error),
        };
        let reason = used.get(&fact.name);
        let mut entry = MemoryEntry::identity(fact).live(fact, now);
        entry.path = path.to_string_lossy().into_owned();
        if let Some(reason) = reason {
            entry.used_last_turn = true;
            entry.why = reason.clone();
        }
        memories.push(entry);
    }
    let unreadable: Vec<UnreadableMemory> = report
        .unreadable
        .iter()
        .map(UnreadableMemory::from)
        .collect();
    let index = match store.path("MEMORY") {
        Ok(index) => index,
        Err(error) => return store_refusal(StatusCode::INTERNAL_SERVER_ERROR, &error),
    };
    let query = recall
        .map(|recall| recall.query.clone())
        .unwrap_or_default();
    write_json(&MemoryCatalog {
        memories: &memories,
        unreadable: &unreadable,
        recall_query: &query,
        index_path: &index.to_string_lossy(),
    })
}

/// Go `editable`: what a person may change about a fact. Identity, revision and
/// the timestamps stay the store's, so a stale panel cannot rewrite an audit
/// trail it never read.
#[derive(Default, Deserialize)]
#[serde(default)]
struct MemoryEdit {
    name: String,
    title: String,
    description: String,
    body: String,
    activation: String,
    keywords: String,
    galaxy: String,
    importance: i64,
    #[serde(rename = "type")]
    fact_type: String,
}

fn known_fact_type(value: &str) -> bool {
    serde_json::from_value::<FactType>(serde_json::Value::String(value.to_lowercase())).is_ok()
}

async fn save_memory(State(state): State<MemoryRouteState>, request: Request<Body>) -> Response {
    let Some(raw) = body_bytes(request, usize::MAX).await else {
        return crate::refuse::missing_field("name");
    };
    let Some(edit) = parse_body::<MemoryEdit>(&raw) else {
        return crate::refuse::missing_field("name");
    };
    let name = edit.name.trim();
    if name.is_empty() {
        return crate::refuse::missing_field("name");
    }
    let activation = edit.activation.trim();
    let known = [Activation::Relevant.as_str(), Activation::Pinned.as_str()];
    if !activation.is_empty() && normalize_activation(activation).is_none() {
        return crate::refuse::bad_value("activation", &known);
    }
    if edit.importance != 0 && normalize_importance(edit.importance) == 0 {
        return crate::refuse::bad_value("importance", &["1", "2", "3"]);
    }
    let fact_type = edit.fact_type.trim();
    let types = [
        FactType::User.as_str(),
        FactType::Feedback.as_str(),
        FactType::Project.as_str(),
        FactType::Reference.as_str(),
        FactType::Constraint.as_str(),
    ];
    if !fact_type.is_empty() && !known_fact_type(fact_type) {
        return crate::refuse::bad_value("type", &types);
    }
    let Some(store) = store_of(&state) else {
        return memory_unavailable();
    };
    let report = match store.list_active() {
        Ok(report) => report,
        Err(error) => return store_refusal(StatusCode::INTERNAL_SERVER_ERROR, &error),
    };
    let Some(found) = report.facts.iter().find(|fact| fact.name == name) else {
        // The name may be a fact that is present but unreadable: saving would
        // write over bytes nobody read, so that one answers as its own failure.
        let stem = name.trim_end_matches(".md");
        let unreadable = report
            .unreadable
            .iter()
            .find(|entry| entry.name().eq_ignore_ascii_case(stem));
        return match unreadable {
            Some(entry) => store_refusal(
                StatusCode::INTERNAL_SERVER_ERROR,
                &StoreError::FactRead(entry.clone()),
            ),
            None => crate::refuse::not_found("memory", name),
        };
    };
    let mut current = found.clone();
    current.title = edit.title.trim().to_owned();
    current.description = edit.description.trim().to_owned();
    current.body = edit.body.clone().into();
    current.keywords = edit.keywords.trim().to_owned();
    if let Some(activation) = normalize_activation(activation) {
        current.activation = Some(activation);
    }
    let galaxy = normalize_galaxy(&edit.galaxy);
    if !galaxy.is_empty() {
        current.galaxy = galaxy;
    }
    if edit.importance != 0 {
        current.importance = edit.importance;
    }
    if !fact_type.is_empty() {
        current.fact_type = normalize_type(fact_type);
    }
    let now = Utc::now();
    let result = match store.save(current) {
        Ok(result) => result,
        Err(error) => return store_refusal(StatusCode::INTERNAL_SERVER_ERROR, &error),
    };
    // Go `saveMemory` reviews the fact the person just read and edited, so the
    // edit does not come back to them as one awaiting review.
    if let Err(error) = store.mark_reviewed(&result.memory, now) {
        return store_refusal(StatusCode::INTERNAL_SERVER_ERROR, &error);
    }
    write_json(&serde_json::json!({"path": result.path.to_string_lossy()}))
}

async fn forget_memory(State(state): State<MemoryRouteState>, request: Request<Body>) -> Response {
    let Some(name) = named_body(request).await else {
        return crate::refuse::missing_field("name");
    };
    let Some(store) = store_of(&state) else {
        return memory_unavailable();
    };
    // Go `forget` archives rather than deletes: a fact dropped by mistake stays
    // recoverable, which is why a failure here is the panel's rejection.
    match store.delete(&name) {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(error) => match memory_read_response(&error) {
            Some(read) => read,
            None => save_failed(StatusCode::BAD_REQUEST, "memory.forget_failed", &error),
        },
    }
}

async fn confirm_memory(State(state): State<MemoryRouteState>, request: Request<Body>) -> Response {
    let Some(name) = named_body(request).await else {
        return crate::refuse::missing_field("name");
    };
    let Some(store) = store_of(&state) else {
        return memory_unavailable();
    };
    let now = Utc::now();
    let report = match store.list_active() {
        Ok(report) => report,
        Err(error) => return store_refusal(StatusCode::INTERNAL_SERVER_ERROR, &error),
    };
    let Some(fact) = report
        .facts
        .iter()
        .find(|fact| fact.name == name || fact.id == name)
    else {
        return crate::refuse::not_found("memory", &name);
    };
    let fact = fact.clone();
    if let Err(error) = store.record_use(std::slice::from_ref(&fact), false, now) {
        return store_refusal(StatusCode::INTERNAL_SERVER_ERROR, &error);
    }
    match store.mark_reviewed(&fact, now) {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(error) => store_refusal(StatusCode::INTERNAL_SERVER_ERROR, &error),
    }
}

async fn list_revisions(
    State(state): State<MemoryRouteState>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    let name = query
        .get("name")
        .map(|name| name.trim().to_owned())
        .unwrap_or_default();
    if name.is_empty() {
        return crate::refuse::missing_field("name");
    }
    let Some(store) = store_of(&state) else {
        return memory_unavailable();
    };
    let revisions = match store.revisions(&name) {
        Ok(revisions) => revisions,
        Err(error) => return store_refusal(StatusCode::INTERNAL_SERVER_ERROR, &error),
    };
    let out: Vec<MemoryEntry> = revisions.iter().map(MemoryEntry::identity).collect();
    write_json(&serde_json::json!({"revisions": out}))
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct RestoreBody {
    name: String,
    revision: i64,
}

async fn restore_memory(State(state): State<MemoryRouteState>, request: Request<Body>) -> Response {
    let Some(raw) = body_bytes(request, 1 << 20).await else {
        return crate::refuse::missing_field("name");
    };
    let Some(body) = parse_body::<RestoreBody>(&raw) else {
        return crate::refuse::missing_field("name");
    };
    let name = body.name.trim();
    if name.is_empty() {
        return crate::refuse::missing_field("name");
    }
    let Some(store) = store_of(&state) else {
        return memory_unavailable();
    };
    // Go `restoreMemory` writes the older wording back as a new revision, so the
    // history a reader just looked at stays intact.
    match store.restore(name, body.revision) {
        Ok(result) => write_json(&serde_json::json!({
            "name": result.memory.name,
            "revision": result.memory.revision,
        })),
        Err(error) => store_refusal(StatusCode::BAD_REQUEST, &error),
    }
}

/// Go `refuseMemoryRead`: an unreadable directory is not one unreadable fact,
/// and neither reaches a reader as the generic failure of the panel's verb.
fn memory_read_response(error: &StoreError) -> Option<Response> {
    let code = match error {
        StoreError::DirectoryRead(_) => "memory.directory_unreadable",
        StoreError::FactRead(_) => "memory.fact_unreadable",
        _ => return None,
    };
    Some(crate::refuse::write_err(
        StatusCode::INTERNAL_SERVER_ERROR,
        &RefuseError::MemoryRead {
            code,
            message: error.to_string(),
        },
    ))
}

/// Go `writeErr` over a store failure: the unreadable states first, then the
/// store's own typed code at the status the verb answers with.
fn store_refusal(status: StatusCode, error: &StoreError) -> Response {
    if let Some(read) = memory_read_response(error) {
        return read;
    }
    refuse_response(
        status,
        &Reason::new(error.code(), error.to_string()).with_param("detail", error.to_string()),
    )
}

fn memory_unavailable() -> Response {
    refuse_response(
        StatusCode::CONFLICT,
        &Reason::new(
            "memory.unavailable",
            "memory is not enabled for this session",
        ),
    )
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

fn save_failed(status: StatusCode, code: &'static str, error: &dyn std::error::Error) -> Response {
    refuse_response(
        status,
        &Reason::new(code, error.to_string()).with_param("detail", error.to_string()),
    )
}

/// Go `saveFailed` for a memory-store write: a directory that could not be
/// listed and one unreadable fact file keep their own codes (fail.go
/// `memoryReadReason`); anything else is this panel's rejection with the
/// kernel's words as the detail a reader acts on.
fn memory_save_failed(code: &'static str, error: &MemorySuggestionError) -> Response {
    if let MemorySuggestionError::Store(store_error) = error
        && let Some(read) = memory_read_response(store_error)
    {
        return read;
    }
    save_failed(StatusCode::INTERNAL_SERVER_ERROR, code, error)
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
    save_failed(StatusCode::INTERNAL_SERVER_ERROR, code, error)
}

#[cfg(test)]
#[path = "memory_tests.rs"]
mod tests;
