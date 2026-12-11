//! `POST /providers`: save one model source to the user config, routing any
//! supplied key to the credential store. A key never enters the config file and
//! never reaches a response.

use std::collections::BTreeMap;
use std::path::Path;

use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::StatusCode;
use axum::response::Response;
use serde::{Deserialize, Serialize};

use reasonix_config::effort::stored_reasoning_protocol;
use reasonix_config::provider::normalize_provider_effort_fields;
use reasonix_config::{
    Config, CredentialError, ExtraBodyError, ProviderEntry, api_key_env_for, extra_body_from_json,
    free_api_key_env_for, set_credential, upsert_provider_table, write_config_file,
};

use super::protocols::{is_supported_kind, resolve_kind};
use crate::refuse::{Reason, RefuseError, decode_body, refuse_response, write_err};
use crate::router::{RouterState, write_json};

/// One source the window asks to save (Go `providerDraft`).
#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct ProviderDraft {
    name: String,
    kind: String,
    #[serde(rename = "baseUrl")]
    base_url: String,
    #[serde(rename = "apiKey")]
    api_key: String,
    models: Vec<String>,
    default: String,
    #[serde(rename = "authHeader")]
    auth_header: bool,
    #[serde(rename = "noProxy")]
    no_proxy: bool,
    effort: String,
    vision: Vec<String>,
    #[serde(rename = "contextWindow")]
    context_window: i64,
    #[serde(rename = "maxOutputTokens")]
    max_output_tokens: i64,
    #[serde(rename = "reasoningProtocol")]
    reasoning_protocol: Option<String>,
    headers: BTreeMap<String, String>,
    #[serde(rename = "extraBody")]
    extra_body: BTreeMap<String, serde_json::Value>,
    replace: bool,
}

/// What a save answers with (Go `saveProvider`).
#[derive(Debug, Serialize, PartialEq, Eq)]
struct SavedBody {
    name: String,
    models: Vec<String>,
    /// The reference a placeholder runtime moves onto; never serialized.
    #[serde(skip)]
    model_ref: String,
}

/// A save refusal, mapped to a response by the handler so the fallible core
/// never carries a `Response` in its `Err` slot.
#[derive(Debug)]
pub(crate) enum SaveError {
    NameRequired,
    NameInvalid,
    KindUnsupported { kind: String },
    EndpointRequired,
    NoModelsPicked,
    DefaultNotSelected { model: String },
    BadTokenLimit { field: &'static str },
    BadReasoningProtocol { protocol: String },
    ExtraBodyNull { path: String },
    NameTaken { name: String },
    BadKeySlot { name: String, slot: String },
    BadKeyValue { detail: &'static str },
    KeyStoreUnavailable,
    ConfigUnreadable,
    StoreWrite(String),
}

pub(crate) fn save_error_response(error: SaveError) -> Response {
    match error {
        SaveError::NameRequired => refuse_response(
            StatusCode::UNPROCESSABLE_ENTITY,
            &Reason::new("provider.name_required", "name is required"),
        ),
        SaveError::NameInvalid => refuse_response(
            StatusCode::UNPROCESSABLE_ENTITY,
            &Reason::new("provider.name_invalid", "name has invalid characters"),
        ),
        SaveError::KindUnsupported { kind } => refuse_response(
            StatusCode::UNPROCESSABLE_ENTITY,
            &Reason::new("provider.kind_unsupported", "unsupported protocol")
                .with_param("kind", kind),
        ),
        SaveError::EndpointRequired => refuse_response(
            StatusCode::UNPROCESSABLE_ENTITY,
            &Reason::new("provider.endpoint_required", "base URL is required"),
        ),
        SaveError::NoModelsPicked => refuse_response(
            StatusCode::UNPROCESSABLE_ENTITY,
            &Reason::new("provider.no_models_picked", "pick at least one model"),
        ),
        SaveError::DefaultNotSelected { model } => refuse_response(
            StatusCode::UNPROCESSABLE_ENTITY,
            &Reason::new(
                "provider.default_not_selected",
                "the default model must be one of the picked models",
            )
            .with_param("model", model),
        ),
        SaveError::BadTokenLimit { field } => refuse_response(
            StatusCode::BAD_REQUEST,
            &Reason::new(
                "provider.bad_token_limit",
                "token limit must not be negative",
            )
            .with_param("field", field),
        ),
        SaveError::BadReasoningProtocol { protocol } => refuse_response(
            StatusCode::BAD_REQUEST,
            &Reason::new(
                "provider.bad_reasoning_protocol",
                "unknown reasoning protocol",
            )
            .with_param("protocol", protocol),
        ),
        SaveError::ExtraBodyNull { path } => refuse_response(
            StatusCode::BAD_REQUEST,
            &Reason::new(
                "provider.extra_body_null",
                "extra body field cannot be null",
            )
            .with_param("path", path),
        ),
        SaveError::NameTaken { name } => refuse_response(
            StatusCode::CONFLICT,
            &Reason::new("provider.name_taken", "name already in use").with_param("name", name),
        ),
        SaveError::BadKeySlot { name, slot } => refuse_response(
            StatusCode::BAD_REQUEST,
            &Reason::new("provider.bad_key_slot", "credential slot is not usable")
                .with_param("name", name)
                .with_param("slot", slot),
        ),
        SaveError::BadKeyValue { detail } => refuse_response(
            StatusCode::BAD_REQUEST,
            &Reason::new("request.bad_value", detail)
                .with_param("field", "apiKey")
                .with_param("detail", detail),
        ),
        SaveError::KeyStoreUnavailable => refuse_response(
            StatusCode::NOT_IMPLEMENTED,
            &Reason::new(
                "provider.key_store_unavailable",
                "no secure credential store resolved; the source was saved without its key",
            ),
        ),
        SaveError::ConfigUnreadable => refuse_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            &Reason::new(
                "provider.config_unreadable",
                "the user config could not be read",
            ),
        ),
        SaveError::StoreWrite(message) => write_err(
            StatusCode::INTERNAL_SERVER_ERROR,
            &RefuseError::Plain(message),
        ),
    }
}

pub(crate) fn is_valid_name(name: &str) -> bool {
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    first.is_ascii_alphanumeric()
        && name.chars().count() <= 64
        && chars.all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-'))
}

pub(crate) fn dedup(values: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for value in values {
        let value = value.trim();
        if !value.is_empty() && !out.iter().any(|seen| seen == value) {
            out.push(value.to_owned());
        }
    }
    out
}

/// The credential slot this save writes to: the entry's own slot when it is
/// being replaced, the slot another source on the same address already holds
/// when no key was typed, else a slot nothing else claims.
pub(crate) fn choose_slot(
    config: &Config,
    existing: Option<&ProviderEntry>,
    name: &str,
    base_url: &str,
    api_key: &str,
    credentials_path: &Path,
) -> Result<String, SaveError> {
    if let Some(previous) = existing
        && !previous.api_key_env.trim().is_empty()
    {
        return Ok(previous.api_key_env.clone());
    }
    if api_key.trim().is_empty()
        && let Some(shared) = config
            .providers
            .iter()
            .find(|entry| entry.base_url.trim() == base_url && !entry.api_key_env.trim().is_empty())
    {
        return Ok(shared.api_key_env.clone());
    }
    free_api_key_env_for(name, &config.providers, |slot| {
        reasonix_config::env_file_has_value(credentials_path, slot)
    })
    .map_err(|_| SaveError::BadKeySlot {
        name: name.to_owned(),
        slot: api_key_env_for(name),
    })
}

fn apply_save(
    config_path: &Path,
    credentials_path: &Path,
    draft: &ProviderDraft,
) -> Result<SavedBody, SaveError> {
    let name = draft.name.trim().to_owned();
    if name.is_empty() {
        return Err(SaveError::NameRequired);
    }
    if !is_valid_name(&name) {
        return Err(SaveError::NameInvalid);
    }
    let kind = resolve_kind(&draft.kind);
    if !is_supported_kind(&kind) {
        return Err(SaveError::KindUnsupported { kind });
    }
    let base_url = draft.base_url.trim().to_owned();
    if base_url.is_empty() {
        return Err(SaveError::EndpointRequired);
    }
    let models = dedup(&draft.models);
    if models.is_empty() {
        return Err(SaveError::NoModelsPicked);
    }
    let default = draft.default.trim().to_owned();
    if default.is_empty() || !models.contains(&default) {
        return Err(SaveError::DefaultNotSelected { model: default });
    }
    if draft.context_window < 0 {
        return Err(SaveError::BadTokenLimit {
            field: "contextWindow",
        });
    }
    if draft.max_output_tokens < 0 {
        return Err(SaveError::BadTokenLimit {
            field: "maxOutputTokens",
        });
    }
    let reasoning_protocol = match &draft.reasoning_protocol {
        Some(raw) => {
            let (stored, recognized) = stored_reasoning_protocol(raw);
            if !recognized {
                return Err(SaveError::BadReasoningProtocol {
                    protocol: raw.trim().to_owned(),
                });
            }
            stored
        }
        None => String::new(),
    };
    let extra_body = extra_body_from_json(&draft.extra_body).map_err(|error| match error {
        ExtraBodyError::Null { path } => SaveError::ExtraBodyNull { path },
        other => SaveError::StoreWrite(other.to_string()),
    })?;
    if config_path.as_os_str().is_empty() {
        return Err(SaveError::ConfigUnreadable);
    }
    let config = if config_path.exists() {
        Config::load_strict(&[config_path.to_path_buf()])
            .map_err(|_| SaveError::ConfigUnreadable)?
    } else {
        Config::builtin_defaults()
    };
    let existing = config.provider(&name).cloned();
    if existing.is_some() && !draft.replace {
        return Err(SaveError::NameTaken { name });
    }
    let slot = choose_slot(
        &config,
        existing.as_ref(),
        &name,
        &base_url,
        &draft.api_key,
        credentials_path,
    )?;

    let mut entry = ProviderEntry::default();
    entry.name = name.clone();
    entry.kind = kind;
    entry.base_url = base_url;
    entry.models = models;
    entry.default = default;
    entry.api_key_env = slot.clone();
    entry.auth_header = draft.auth_header;
    entry.no_proxy = draft.no_proxy;
    entry.effort = draft.effort.trim().to_owned();
    entry.vision_models = dedup(&draft.vision);
    entry.context_window = draft.context_window;
    entry.max_output_tokens = draft.max_output_tokens;
    entry.reasoning_protocol = reasoning_protocol;
    entry.headers = draft.headers.clone();
    entry.extra_body = extra_body;
    if let Some(previous) = &existing {
        entry.display_name = previous.display_name.clone();
        entry.preset_id = previous.preset_id.clone();
        entry.preset_version = previous.preset_version;
    }
    normalize_provider_effort_fields(&mut entry);

    write_entry(config_path, &config, &entry)?;

    let key = draft.api_key.trim();
    if !key.is_empty() {
        store_key(credentials_path, &slot, key)?;
    }

    Ok(SavedBody {
        model_ref: super::first_model_ref(&entry),
        name,
        models: entry.model_list(),
    })
}

/// Routes one key to the secure credential store. A store this profile does
/// not resolve is a refusal, never a silent write into the config file.
pub(crate) fn store_key(credentials_path: &Path, slot: &str, key: &str) -> Result<(), SaveError> {
    if credentials_path.as_os_str().is_empty() {
        return Err(SaveError::KeyStoreUnavailable);
    }
    set_credential(credentials_path, slot, key, None)
        .map_err(|error| match error {
            CredentialError::NewlineValue(_) => SaveError::BadKeyValue {
                detail: "the API key must not contain a line break",
            },
            CredentialError::InvalidKey(_) => SaveError::BadKeyValue {
                detail: "the credential slot is not a usable environment variable",
            },
            other => SaveError::StoreWrite(other.to_string()),
        })
        .map(|_| ())
}

/// Writes one provider table plus, when the profile points at nothing that
/// resolves, the `default_model` that makes the source the one it uses.
pub(crate) fn write_entry(
    config_path: &Path,
    config: &Config,
    entry: &ProviderEntry,
) -> Result<(), SaveError> {
    let body = std::fs::read_to_string(config_path).unwrap_or_default();
    let updated = upsert_provider_table(&body, entry);
    // A source the profile does not already point at becomes the one it uses,
    // so a first save leaves the profile configured rather than still gated.
    let updated = if config.resolve_model(&config.default_model).is_none() {
        let reference = format!("{}/{}", entry.name, entry.default);
        let line = format!(
            "default_model = {}\n",
            crate::provider_setup::toml_basic_string(&reference)
        );
        reasonix_config::surgery::replace_toml_top_level_field(&updated, "default_model", &line)
    } else {
        updated
    };
    write_config_file(config_path, updated.as_bytes(), true)
        .map_err(|error| SaveError::StoreWrite(error.to_string()))
}

pub(crate) async fn save(State(state): State<RouterState>, request: Request<Body>) -> Response {
    let body = match decode_body::<ProviderDraft>(request.into_body()).await {
        Ok(body) => body,
        Err(_) => return crate::refuse::bad_body(),
    };
    match apply_save(&state.config_path, &state.credentials_path, &body) {
        // No rebuild: switches read config from disk. A runtime that started
        // with no provider holds a stand-in, so it moves to the new one now.
        Ok(saved) => match super::leave_no_provider(&state, &saved.model_ref) {
            Ok(()) => write_json(&saved),
            Err(error) => write_err(StatusCode::INTERNAL_SERVER_ERROR, &error),
        },
        Err(error) => save_error_response(error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn draft() -> ProviderDraft {
        ProviderDraft {
            name: "deepseek".to_owned(),
            kind: "openai".to_owned(),
            base_url: "https://api.deepseek.com".to_owned(),
            api_key: "sk-test-key".to_owned(),
            models: vec!["flash".to_owned(), "pro".to_owned()],
            default: "pro".to_owned(),
            ..ProviderDraft::default()
        }
    }

    fn paths(tmp: &tempfile::TempDir) -> (std::path::PathBuf, std::path::PathBuf) {
        (tmp.path().join("config.toml"), tmp.path().join(".env"))
    }

    #[test]
    fn a_new_source_is_saved_and_its_key_stays_out_of_the_config() {
        let tmp = crate::test_support::tempdir();
        let (config_path, credentials_path) = paths(&tmp);
        let saved = apply_save(&config_path, &credentials_path, &draft()).expect("saved");
        assert_eq!(saved.name, "deepseek");
        assert_eq!(saved.models, vec!["flash".to_owned(), "pro".to_owned()]);

        let text = std::fs::read_to_string(&config_path).expect("config written");
        assert!(text.contains("[[providers]]"), "{text}");
        assert!(text.contains("api_key_env"), "{text}");
        assert!(!text.contains("sk-test-key"), "{text}");

        let reloaded = Config::load(std::slice::from_ref(&config_path)).expect("reloads");
        let entry = reloaded.provider("deepseek").expect("the source is there");
        assert_eq!(entry.kind, "openai");
        assert_eq!(entry.base_url, "https://api.deepseek.com");
        assert_eq!(entry.default_model(), "pro");
        assert!(reasonix_config::env_file_has_value(
            &credentials_path,
            &entry.api_key_env
        ));
    }

    #[test]
    fn a_taken_name_refuses_and_leaves_the_file_alone() {
        let tmp = crate::test_support::tempdir();
        let (config_path, credentials_path) = paths(&tmp);
        apply_save(&config_path, &credentials_path, &draft()).expect("first save");
        let before = std::fs::read_to_string(&config_path).expect("config");

        let error = apply_save(&config_path, &credentials_path, &draft()).expect_err("taken");
        assert!(matches!(error, SaveError::NameTaken { .. }), "{error:?}");
        assert_eq!(
            std::fs::read_to_string(&config_path).expect("config"),
            before
        );
    }

    #[test]
    fn replacing_keeps_one_block_and_the_display_name() {
        let tmp = crate::test_support::tempdir();
        let (config_path, credentials_path) = paths(&tmp);
        apply_save(&config_path, &credentials_path, &draft()).expect("first save");
        let first = Config::load(std::slice::from_ref(&config_path)).expect("reloads");
        let slot = first
            .provider("deepseek")
            .expect("entry")
            .api_key_env
            .clone();

        let mut replaced = draft();
        replaced.replace = true;
        replaced.models = vec!["pro".to_owned()];
        replaced.default = "pro".to_owned();
        let saved = apply_save(&config_path, &credentials_path, &replaced).expect("replaced");
        assert_eq!(saved.models, vec!["pro".to_owned()]);

        let text = std::fs::read_to_string(&config_path).expect("config");
        assert_eq!(text.matches("[[providers]]").count(), 1, "{text}");
        let reloaded = Config::load(std::slice::from_ref(&config_path)).expect("reloads");
        let entry = reloaded.provider("deepseek").expect("entry");
        assert_eq!(entry.api_key_env, slot);
        assert_eq!(entry.model_list(), vec!["pro".to_owned()]);
    }

    #[test]
    fn the_wire_refusals_answer_before_any_write() {
        let tmp = crate::test_support::tempdir();
        let (config_path, credentials_path) = paths(&tmp);

        let mut bad_name = draft();
        bad_name.name = "  ".to_owned();
        assert!(matches!(
            apply_save(&config_path, &credentials_path, &bad_name),
            Err(SaveError::NameRequired)
        ));

        let mut bad_name = draft();
        bad_name.name = "-nope".to_owned();
        assert!(matches!(
            apply_save(&config_path, &credentials_path, &bad_name),
            Err(SaveError::NameInvalid)
        ));

        let mut bad_kind = draft();
        bad_kind.kind = "telepathy".to_owned();
        assert!(matches!(
            apply_save(&config_path, &credentials_path, &bad_kind),
            Err(SaveError::KindUnsupported { .. })
        ));

        let mut no_endpoint = draft();
        no_endpoint.base_url = "  ".to_owned();
        assert!(matches!(
            apply_save(&config_path, &credentials_path, &no_endpoint),
            Err(SaveError::EndpointRequired)
        ));

        let mut no_models = draft();
        no_models.models = vec!["  ".to_owned()];
        assert!(matches!(
            apply_save(&config_path, &credentials_path, &no_models),
            Err(SaveError::NoModelsPicked)
        ));

        let mut bad_default = draft();
        bad_default.default = "missing".to_owned();
        assert!(matches!(
            apply_save(&config_path, &credentials_path, &bad_default),
            Err(SaveError::DefaultNotSelected { .. })
        ));

        let mut bad_protocol = draft();
        bad_protocol.reasoning_protocol = Some("telepathy".to_owned());
        assert!(matches!(
            apply_save(&config_path, &credentials_path, &bad_protocol),
            Err(SaveError::BadReasoningProtocol { .. })
        ));

        let mut bad_limit = draft();
        bad_limit.context_window = -1;
        assert!(matches!(
            apply_save(&config_path, &credentials_path, &bad_limit),
            Err(SaveError::BadTokenLimit { .. })
        ));

        let mut null_body = draft();
        null_body
            .extra_body
            .insert("thinking".to_owned(), serde_json::Value::Null);
        assert!(matches!(
            apply_save(&config_path, &credentials_path, &null_body),
            Err(SaveError::ExtraBodyNull { .. })
        ));

        assert!(!config_path.exists(), "no refusal may write the config");
    }

    #[test]
    fn a_blank_key_on_a_known_address_shares_that_slot() {
        let tmp = crate::test_support::tempdir();
        let (config_path, credentials_path) = paths(&tmp);
        apply_save(&config_path, &credentials_path, &draft()).expect("first save");
        let first = Config::load(std::slice::from_ref(&config_path)).expect("reloads");
        let slot = first
            .provider("deepseek")
            .expect("entry")
            .api_key_env
            .clone();

        let mut second = draft();
        second.name = "deepseek-mirror".to_owned();
        second.api_key = String::new();
        apply_save(&config_path, &credentials_path, &second).expect("second save");

        let reloaded = Config::load(std::slice::from_ref(&config_path)).expect("reloads");
        let entry = reloaded.provider("deepseek-mirror").expect("entry");
        assert_eq!(entry.api_key_env, slot);
    }

    #[test]
    fn an_unparseable_config_is_refused_rather_than_overwritten() {
        let tmp = crate::test_support::tempdir();
        let (config_path, credentials_path) = paths(&tmp);
        std::fs::write(&config_path, "this is not toml = = =\n").expect("fixture");
        assert!(matches!(
            apply_save(&config_path, &credentials_path, &draft()),
            Err(SaveError::ConfigUnreadable)
        ));
    }

    #[test]
    fn a_first_save_points_the_profile_at_the_saved_source() {
        let tmp = crate::test_support::tempdir();
        let (config_path, credentials_path) = paths(&tmp);
        apply_save(&config_path, &credentials_path, &draft()).expect("saved");

        let reloaded = Config::load(std::slice::from_ref(&config_path)).expect("reloads");
        assert_eq!(reloaded.default_model, "deepseek/pro");
        assert_eq!(
            reloaded
                .resolve_model(&reloaded.default_model)
                .map(|entry| entry.name),
            Some("deepseek".to_owned())
        );
    }

    #[test]
    fn a_save_leaves_a_profile_that_already_resolves_alone() {
        let tmp = crate::test_support::tempdir();
        let (config_path, credentials_path) = paths(&tmp);
        std::fs::write(
            &config_path,
            "default_model = \"other/kept\"\n\n[[providers]]\nname = \"other\"\nkind = \"openai\"\nbase_url = \"https://example.test\"\nmodels = [\"kept\"]\ndefault = \"kept\"\n",
        )
        .expect("fixture");
        apply_save(&config_path, &credentials_path, &draft()).expect("saved");

        let reloaded = Config::load(std::slice::from_ref(&config_path)).expect("reloads");
        assert_eq!(reloaded.default_model, "other/kept");
    }
}
