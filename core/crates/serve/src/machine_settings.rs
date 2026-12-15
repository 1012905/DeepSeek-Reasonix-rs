//! The machine-level routes the cold-start batch issues before any session
//! exists: the welcome flag, the model list, and this machine's model choice
//! (Go `welcome.go`, `serve.go` `models`, `settings.go` `setDefaultModel`).
//!
//! All of them read and write the user config through the appearance route's
//! own path and root binding, so a stated binding never writes the live home.

use std::path::Path;

use axum::Router;
use axum::body::Body;
use axum::extract::{RawQuery, Request, State};
use axum::http::header::CACHE_CONTROL;
use axum::http::{HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use serde::{Deserialize, Serialize};

use reasonix_config::{Config, ProviderEntry, SaveError};
use reasonix_contract::provider::{Answers, answers_for_kind, url_host};

use crate::providers::listing::{ModelPriceView, slot_has_key};
use crate::refuse::{self, MODEL_DECISION_ONLY, Reason, SETTINGS_UNKNOWN_MODEL, refuse_response};
use crate::router::{RouterState, write_json};

pub(crate) fn machine_settings_routes() -> Router<RouterState> {
    Router::new()
        .route(
            "/welcome",
            get(welcome_state)
                .post(mark_welcomed)
                .fallback(wrong_method),
        )
        .route("/models", get(models).fallback(wrong_method))
        .route("/model", post(set_model).fallback(wrong_method))
        .route("/default-model", post(set_model).fallback(wrong_method))
}

async fn wrong_method() -> Response {
    refuse::method_not_allowed()
}

fn is_false(value: &bool) -> bool {
    !*value
}

fn is_zero(value: &i64) -> bool {
    *value == 0
}

// ---------------------------------------------------------------------------
// /welcome
// ---------------------------------------------------------------------------

#[derive(Serialize)]
struct WelcomeState {
    seen: bool,
}

/// A config the host cannot read answers "seen": replaying an introduction is
/// never what stands between someone and their session (welcome.go).
fn welcomed(config: &Config) -> bool {
    config.unparsed().is_some() || config.desktop.welcomed
}

async fn welcome_state(State(state): State<RouterState>) -> Response {
    let (path, _) = state.appearance.config_target();
    let seen = welcomed(&Config::load_for_edit(path));
    let mut response = write_json(&WelcomeState { seen });
    response
        .headers_mut()
        .insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

async fn mark_welcomed(State(state): State<RouterState>, _request: Request<Body>) -> Response {
    let (path, binding) = state.appearance.config_target();
    let _guard = state.appearance.write_lock();
    let mut config = Config::load_for_edit(path);
    config.desktop.welcomed = true;
    match config.save_to_in(binding, path) {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(error) => save_refusal(&error),
    }
}

// ---------------------------------------------------------------------------
// /models
// ---------------------------------------------------------------------------

#[derive(Serialize)]
struct ModelsBody {
    models: Vec<ModelEntryView>,
}

/// One row of the picker (Go `modelEntry`). An absent field means nothing
/// declares it, never "no": an inferred badge sends the user to a rejected
/// request they cannot explain.
#[derive(Serialize)]
struct ModelEntryView {
    #[serde(rename = "ref")]
    reference: String,
    provider: String,
    #[serde(rename = "displayName", skip_serializing_if = "String::is_empty")]
    display_name: String,
    model: String,
    #[serde(rename = "modelAlias", skip_serializing_if = "String::is_empty")]
    model_alias: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    kind: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    answers: String,
    #[serde(skip_serializing_if = "is_false")]
    active: bool,
    #[serde(skip_serializing_if = "is_false")]
    default: bool,
    #[serde(rename = "notAdded", skip_serializing_if = "is_false")]
    not_added: bool,
    #[serde(skip_serializing_if = "String::is_empty")]
    vendor: String,
    #[serde(rename = "keyEnv", skip_serializing_if = "String::is_empty")]
    key_env: String,
    #[serde(skip_serializing_if = "is_false")]
    preset: bool,
    #[serde(skip_serializing_if = "is_false")]
    vision: bool,
    #[serde(rename = "webSearch", skip_serializing_if = "is_false")]
    web_search: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    efforts: Vec<String>,
    #[serde(skip_serializing_if = "String::is_empty")]
    effort: String,
    #[serde(rename = "forcesThinking", skip_serializing_if = "is_false")]
    forces_thinking: bool,
    #[serde(rename = "contextWindow", skip_serializing_if = "is_zero")]
    context_window: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    price: Option<ModelPriceView>,
}

/// Which job a list is for; `None` is every job, which only a management view
/// asks for. An absent `answers` is chat (models_catalog.go `modelScopeOf`).
fn scope_of(raw: &str) -> Option<Option<Answers>> {
    match raw.trim() {
        "" | "chat" => Some(Some(Answers::Chat)),
        "decision" => Some(Some(Answers::Decision)),
        "all" => Some(None),
        _ => None,
    }
}

/// The one query key this route reads, taken off the raw string so a malformed
/// query answers the typed refusal rather than an extractor rejection.
fn query_value(raw: Option<&str>, key: &str) -> String {
    raw.unwrap_or_default()
        .split('&')
        .filter_map(|pair| pair.split_once('='))
        .find(|(name, _)| *name == key)
        .map(|(_, value)| value.to_owned())
        .unwrap_or_default()
}

async fn models(State(state): State<RouterState>, RawQuery(query): RawQuery) -> Response {
    let Some(scope) = scope_of(&query_value(query.as_deref(), "answers")) else {
        return refuse::bad_value("answers", &["chat", "decision", "all"]);
    };
    let (path, _) = state.appearance.config_target();
    let config = Config::load_for_edit(path);
    write_json(&ModelsBody {
        models: entries(&config, &state.credentials_path, scope),
    })
}

fn entries(
    config: &Config,
    credentials_path: &Path,
    scope: Option<Answers>,
) -> Vec<ModelEntryView> {
    let current = config.default_model.trim();
    let mut out = Vec::new();
    for entry in &config.providers {
        let kind = entry.kind.trim().to_ascii_lowercase();
        let answers = answers_for_kind(&kind);
        if scope.is_some_and(|want| want != answers) {
            continue;
        }
        if entry.requires_api_key() && !slot_has_key(credentials_path, &entry.api_key_env) {
            continue;
        }
        for model in entry.model_list() {
            out.push(one(config, entry, &kind, answers, &model, current));
        }
    }
    out
}

fn one(
    config: &Config,
    entry: &ProviderEntry,
    kind: &str,
    answers: Answers,
    model: &str,
    current: &str,
) -> ModelEntryView {
    let reference = format!("{}/{}", entry.name, model);
    // The per-model price and override layers only apply through a resolution
    // that lands back on this very model; another entry's capabilities would
    // be worse than none (modelcaps.go `capabilitiesFor`).
    let resolved = config
        .resolve_model(&reference)
        .filter(|found| found.name == entry.name && found.model == model);
    let face = resolved.as_ref().unwrap_or(entry);

    let capability = reasonix_config::effort::effort_capability_for_entry(face);
    let price = face
        .price
        .as_ref()
        .filter(|price| price.input > 0.0 || price.output > 0.0)
        .map(|price| ModelPriceView {
            input: price.input,
            output: price.output,
            cache_hit: price.cache_hit,
            currency: price.currency.clone(),
            source_url: price.source_url.clone(),
            checked: price.checked.clone(),
        });

    ModelEntryView {
        active: reference == current || entry.name == current,
        default: reference == current || entry.name == current,
        reference,
        provider: entry.name.clone(),
        display_name: entry.display_name.trim().to_owned(),
        model: model.to_owned(),
        model_alias: entry
            .model_aliases
            .get(model)
            .map(|alias| alias.trim().to_owned())
            .unwrap_or_default(),
        kind: kind.to_owned(),
        answers: answers.as_str().to_owned(),
        not_added: config
            .desktop
            .provider_access
            .as_ref()
            .is_some_and(|access| !access.iter().any(|name| name == &entry.name)),
        vendor: url_host(&entry.base_url).unwrap_or_default(),
        key_env: entry.api_key_env.clone(),
        preset: !entry.preset_id.trim().is_empty(),
        vision: face.vision || face.vision_models.iter().any(|listed| listed == model),
        web_search: face.web_search == Some(true),
        efforts: capability.levels.clone(),
        effort: capability.default.clone(),
        forces_thinking: capability.supported
            && reasonix_config::effort::effort_forces_thinking(face),
        context_window: face.context_window,
        price,
    }
}

// ---------------------------------------------------------------------------
// /model and /default-model
// ---------------------------------------------------------------------------

#[derive(Default, Deserialize)]
#[serde(default)]
struct ModelRefBody {
    #[serde(rename = "ref")]
    reference: String,
}

/// Both verbs record the model this machine's new sessions start on. At
/// machine level there is no session whose model could be switched, so the
/// machine default is the only state either address can settle.
async fn set_model(State(state): State<RouterState>, request: Request<Body>) -> Response {
    let body = match refuse::decode_body::<ModelRefBody>(request.into_body()).await {
        Ok(body) => body,
        Err(_) => return refuse::bad_body(),
    };
    let reference = body.reference.trim();
    if reference.is_empty() {
        return refuse::missing_field("ref");
    }

    let (path, binding) = state.appearance.config_target();
    let _guard = state.appearance.write_lock();
    let mut config = Config::load_for_edit(path);
    let Some(entry) = config.resolve_model(reference) else {
        return refuse_response(
            StatusCode::BAD_REQUEST,
            &Reason::new(
                SETTINGS_UNKNOWN_MODEL,
                "no configured model matches that reference",
            )
            .with_param("model", reference),
        );
    };
    if answers_for_kind(&entry.kind) == Answers::Decision {
        return refuse_response(
            StatusCode::CONFLICT,
            &Reason::new(
                MODEL_DECISION_ONLY,
                "that model answers the decision job only",
            )
            .with_param("model", reference),
        );
    }
    config.default_model = format!("{}/{}", entry.name, entry.model);
    match config.save_to_in(binding, path) {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(error) => save_refusal(&error),
    }
}

// ---------------------------------------------------------------------------
// Refusals
// ---------------------------------------------------------------------------

fn save_refusal(error: &SaveError) -> Response {
    match error {
        SaveError::LoadedFromUnparsed { path, message } => refuse_response(
            StatusCode::CONFLICT,
            &Reason::unparsed_config(path, message),
        ),
        SaveError::EmptyPath => refuse_response(
            StatusCode::NOT_IMPLEMENTED,
            &Reason::new(
                "settings.config_unavailable",
                "no writable user config resolved in this profile",
            ),
        ),
        other => refuse_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            &Reason::new(
                "settings.save_failed",
                "the user config could not be written",
            )
            .with_param("detail", other.to_string()),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn temp_config(body: &str) -> (tempfile::TempDir, PathBuf) {
        let tmp = crate::test_support::tempdir();
        let path = tmp.path().join("config.toml");
        std::fs::write(&path, body).expect("fixture config");
        (tmp, path)
    }

    /// A credential store that names nothing, so a key-needing entry is off
    /// the list unless the process environment happens to carry its slot.
    fn no_credentials() -> (tempfile::TempDir, PathBuf) {
        let tmp = crate::test_support::tempdir();
        let path = tmp.path().join("missing.env");
        (tmp, path)
    }

    fn references(config: &Config, credentials: &Path, scope: Option<Answers>) -> Vec<String> {
        entries(config, credentials, scope)
            .into_iter()
            .map(|entry| entry.reference)
            .collect()
    }

    #[test]
    fn an_absent_scope_is_chat_and_all_is_every_job() {
        assert_eq!(scope_of(""), Some(Some(Answers::Chat)));
        assert_eq!(scope_of("chat"), Some(Some(Answers::Chat)));
        assert_eq!(scope_of("decision"), Some(Some(Answers::Decision)));
        assert_eq!(scope_of("all"), Some(None));
        assert_eq!(scope_of("everything"), None);
    }

    #[test]
    fn the_answers_key_is_read_off_the_raw_query() {
        assert_eq!(query_value(Some("answers=all"), "answers"), "all");
        assert_eq!(
            query_value(Some("x=1&answers=decision"), "answers"),
            "decision"
        );
        assert_eq!(query_value(None, "answers"), "");
        assert_eq!(query_value(Some("answers="), "answers"), "");
    }

    #[test]
    fn a_decision_wire_is_hidden_from_the_chat_list() {
        let (_tmp, path) = temp_config(
            r#"
[[providers]]
name = "chat"
kind = "openai"
base_url = "https://api.example"
models = ["m1"]

[[providers]]
name = "judge"
kind = "typesafe"
base_url = "https://judge.example"
models = ["m2"]
"#,
        );
        let config = Config::load_for_edit(&path);
        let (_creds, credentials) = no_credentials();
        assert_eq!(
            references(&config, &credentials, Some(Answers::Chat)),
            ["chat/m1"]
        );
        assert_eq!(
            references(&config, &credentials, None),
            ["chat/m1", "judge/m2"]
        );
    }

    #[test]
    fn a_provider_that_needs_a_key_it_lacks_is_not_listed() {
        let (_tmp, path) = temp_config(
            r#"
[[providers]]
name = "relay"
kind = "openai"
base_url = "https://relay.example"
models = ["m"]
api_key_env = "RELAY_API_KEY"
"#,
        );
        let config = Config::load_for_edit(&path);
        let (_creds, credentials) = no_credentials();
        assert!(references(&config, &credentials, None).is_empty());
    }

    #[test]
    fn the_default_reference_reads_as_active_and_default() {
        let (_tmp, path) = temp_config(
            r#"
[[providers]]
name = "relay"
kind = "openai"
base_url = "https://relay.example"
models = ["m1", "m2"]
"#,
        );
        let mut config = Config::load_for_edit(&path);
        config.default_model = "relay/m2".to_owned();
        let (_creds, credentials) = no_credentials();
        let listed = entries(&config, &credentials, Some(Answers::Chat));
        assert_eq!(listed.len(), 2);
        assert!(!listed[0].active && !listed[0].default);
        assert!(listed[1].active && listed[1].default);
    }

    #[test]
    fn an_access_list_marks_everything_outside_it_not_added() {
        let (_tmp, path) = temp_config(
            r#"
[[providers]]
name = "relay"
kind = "openai"
base_url = "https://relay.example"
models = ["m"]
"#,
        );
        let mut config = Config::load_for_edit(&path);
        let (_creds, credentials) = no_credentials();
        config.desktop.provider_access = Some(vec!["other".to_owned()]);
        assert!(entries(&config, &credentials, None)[0].not_added);
        config.desktop.provider_access = None;
        assert!(!entries(&config, &credentials, None)[0].not_added);
    }

    #[test]
    fn an_unreadable_config_reads_as_seen() {
        let (_tmp, path) = temp_config("default_model = [");
        assert!(welcomed(&Config::load_for_edit(&path)));
    }

    #[test]
    fn a_fresh_config_still_owes_the_welcome() {
        let (_tmp, path) = temp_config("");
        assert!(!welcomed(&Config::load_for_edit(&path)));
    }

    #[test]
    fn a_welcomed_config_reads_as_seen() {
        let (_tmp, path) = temp_config("[desktop]\nwelcomed = true\n");
        assert!(welcomed(&Config::load_for_edit(&path)));
    }

    /// The save error names the file the loader could not read, and that is the
    /// field the shell's `config.unparsed` sentence interpolates; the position
    /// the error does not carry stays unwritten rather than invented.
    #[tokio::test]
    async fn a_save_the_unparsed_config_refuses_names_that_file() {
        let (_tmp, path) = temp_config("default_model = [");
        let mut config = Config::load_for_edit(&path);
        config.desktop.welcomed = true;
        let error = config
            .save_to_in(&reasonix_config::RootEnv::default(), &path)
            .expect_err("a recovered config must not overwrite the file");
        let response = save_refusal(&error);
        assert_eq!(response.status(), StatusCode::CONFLICT);
        let body = axum::body::to_bytes(response.into_body(), 1 << 20)
            .await
            .expect("refusal body");
        let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(json["code"], "config.unparsed");
        assert_eq!(json["params"]["path"], path.to_string_lossy().as_ref());
        assert!(
            json["error"].as_str().unwrap().contains("does not parse"),
            "the account says what is wrong with the file: {json}"
        );
    }
}
