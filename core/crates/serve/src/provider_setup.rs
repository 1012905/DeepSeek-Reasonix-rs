//! Host-level provider setup read/write (the onboarding gate).
//!
//! A clean profile — a fresh install or an upgraded import that still names no
//! usable model — must land on the onboarding guide rather than an empty shell
//! whose only failure card offers no way to add a model. `GET /provider-setup`
//! reports whether a usable provider/model is configured; `POST /provider-setup`
//! persists the chosen provider/model reference and routes any supplied key to
//! the secure credential store. A key is never written into the config file.
//!
//! This is the host-level (hub mux) surface, not a per-runtime route: the guide
//! asks for setup state before any runtime exists.

use std::path::Path;

use axum::Router;
use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::get;
use serde::Deserialize;
use serde::Serialize;

use reasonix_config::Config;

use crate::refuse::{Reason, RefuseError, decode_body, refuse_response, write_err};
use crate::router::{RouterState, write_json};

/// The onboarding setup verdict, matching the frontend `ProviderSetup` shape.
#[derive(Default, Serialize, PartialEq, Eq, Debug)]
struct ProviderSetupBody {
    /// Whether the window must send the person through the setup guide.
    required: bool,
    /// The runtime started with no provider at all: there is no model whose key
    /// could be missing.
    #[serde(rename = "noProvider", skip_serializing_if = "Option::is_none")]
    no_provider: Option<bool>,
    #[serde(skip_serializing_if = "String::is_empty")]
    provider: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    model: String,
    #[serde(rename = "modelRef", skip_serializing_if = "String::is_empty")]
    model_ref: String,
    #[serde(rename = "keyEnv", skip_serializing_if = "String::is_empty")]
    key_env: String,
}

/// A small setup failure, mapped to a response by the handler. Kept out of the
/// response body itself so the fallible core does not carry a large `Response`
/// in its `Err` slot.
#[derive(Debug)]
enum SetupError {
    MissingField(String),
    BadValue,
    BadValueField { field: String, detail: String },
    ConfigUnavailable,
    KeyStoreUnavailable,
    StoreWrite(String),
}

fn setup_error_response(error: SetupError) -> Response {
    match error {
        SetupError::MissingField(field) => crate::refuse::missing_field(&field),
        SetupError::BadValue => {
            crate::refuse::bad_value("provider or model", &["plain identifier"])
        }
        SetupError::BadValueField { field, detail } => refuse_response(
            StatusCode::BAD_REQUEST,
            &Reason::new("request.bad_value", detail)
                .with_param("field", field)
                .with_param("detail", "invalid credential value"),
        ),
        SetupError::ConfigUnavailable => refuse_response(
            StatusCode::NOT_IMPLEMENTED,
            &Reason::new(
                "provider_setup.config_unavailable",
                "no writable user config resolved in this profile",
            ),
        ),
        SetupError::KeyStoreUnavailable => refuse_response(
            StatusCode::NOT_IMPLEMENTED,
            &Reason::new(
                "provider_setup.key_store_unavailable",
                "no secure credential store resolved; the provider and model were saved",
            ),
        ),
        SetupError::StoreWrite(message) => write_err(
            StatusCode::INTERNAL_SERVER_ERROR,
            &RefuseError::Plain(message),
        ),
    }
}

/// The setup verdict for a loaded config: a reference that resolves onto an
/// entry with a wire kind and endpoint counts as configured, and so does one
/// whose key the credential store holds; anything else requires setup.
fn verdict(config: &Config, credentials_path: &Path) -> ProviderSetupBody {
    let Some(entry) = config.resolve_model(&config.default_model) else {
        return ProviderSetupBody {
            required: true,
            no_provider: Some(true),
            ..Default::default()
        };
    };
    let usable = !entry.base_url.trim().is_empty() && !entry.kind.trim().is_empty();
    let reference = format!("{}/{}", entry.name, entry.model);
    if !usable {
        return ProviderSetupBody {
            required: true,
            no_provider: Some(false),
            provider: entry.name,
            model: entry.model,
            model_ref: reference,
            ..Default::default()
        };
    }
    // A source that needs a key and has none is not ready, however well its
    // address and protocol are recorded.
    let key_missing = entry.requires_api_key()
        && reasonix_config::is_valid_credential_key(&entry.api_key_env)
        && !crate::providers::slot_has_key(credentials_path, &entry.api_key_env);
    ProviderSetupBody {
        required: key_missing,
        no_provider: Some(false),
        provider: entry.name,
        model: entry.model,
        model_ref: reference,
        key_env: entry.api_key_env,
    }
}

fn load_config(path: &Path) -> Config {
    if path.as_os_str().is_empty() {
        return Config::builtin_defaults();
    }
    Config::load(&[path.to_path_buf()]).unwrap_or_else(|_| Config::builtin_defaults())
}

fn read_verdict(config_path: &Path, credentials_path: &Path) -> ProviderSetupBody {
    verdict(&load_config(config_path), credentials_path)
}

pub(crate) fn provider_setup_routes() -> Router<RouterState> {
    Router::new().route(
        "/provider-setup",
        get(get_setup).post(post_setup).fallback(wrong_method),
    )
}

async fn wrong_method() -> Response {
    crate::refuse::method_not_allowed()
}

async fn get_setup(State(state): State<RouterState>) -> Response {
    write_json(&read_verdict(&state.config_path, &state.credentials_path))
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct ProviderSetupPost {
    provider: String,
    model: String,
    #[serde(rename = "apiKey")]
    api_key: Option<String>,
}

async fn post_setup(State(state): State<RouterState>, request: Request<Body>) -> Response {
    let body = match decode_body::<ProviderSetupPost>(request.into_body()).await {
        Ok(body) => body,
        Err(_) => return crate::refuse::bad_body(),
    };
    match apply_setup(&state.config_path, &state.credentials_path, &body) {
        Ok(verdict) => write_json(&verdict),
        Err(error) => setup_error_response(error),
    }
}

/// Applies a setup write: persists the provider/model reference, then routes
/// any supplied key to the secure credential store. Returns the refreshed
/// verdict.
fn apply_setup(
    config_path: &Path,
    credentials_path: &Path,
    body: &ProviderSetupPost,
) -> Result<ProviderSetupBody, SetupError> {
    let provider = body.provider.trim().to_owned();
    let model = body.model.trim().to_owned();
    let api_key = body.api_key.as_ref().map(|key| key.trim().to_owned());
    let has_key = api_key.as_deref().is_some_and(|key| !key.is_empty());

    if provider.is_empty() && model.is_empty() && !has_key {
        return Err(SetupError::MissingField("provider".to_owned()));
    }
    if config_path.as_os_str().is_empty() {
        return Err(SetupError::ConfigUnavailable);
    }

    // The active provider's previous credential slot, captured before the
    // reference changes. Once the new reference is persisted, a slot no entry
    // declares any more is an orphan from the old provider and is pruned from
    // the store (A-F3); a slot another remaining entry still uses stays put.
    let previous_slot = {
        let current = load_config(config_path);
        let prev_name = current
            .default_model
            .split('/')
            .next()
            .unwrap_or_default()
            .trim()
            .to_owned();
        if prev_name.is_empty() {
            None
        } else {
            let slot = current
                .provider(&prev_name)
                .map(|entry| entry.api_key_env.clone())
                .unwrap_or_else(|| reasonix_config::api_key_env_for(&prev_name));
            (!slot.trim().is_empty()).then_some(slot)
        }
    };

    if !provider.is_empty() && !model.is_empty() {
        persist_default_model(config_path, &provider, &model)?;
    }

    if has_key {
        // A key needs a provider to allocate its credential slot. The key only
        // ever lands in the secure store, never in the config file.
        if provider.is_empty() {
            return Err(SetupError::MissingField("provider".to_owned()));
        }
        if credentials_path.as_os_str().is_empty() {
            return Err(SetupError::KeyStoreUnavailable);
        }
        let slot = credential_slot(config_path, &provider);
        reasonix_config::set_credential(
            credentials_path,
            &slot,
            api_key.as_deref().unwrap_or_default(),
            None,
        )
        .map_err(|error| match error {
            reasonix_config::CredentialError::NewlineValue(_) => SetupError::BadValueField {
                field: "apiKey".to_owned(),
                detail: "the API key must not contain a line break".to_owned(),
            },
            reasonix_config::CredentialError::InvalidKey(_) => SetupError::BadValueField {
                field: "apiKey".to_owned(),
                detail: "the credential slot is not a usable environment variable".to_owned(),
            },
            other => SetupError::StoreWrite(other.to_string()),
        })?;
    }

    prune_orphaned_slot(config_path, credentials_path, previous_slot.as_deref());

    Ok(read_verdict(config_path, credentials_path))
}

/// Removes the previous active provider's credential slot when no provider
/// entry in the refreshed config still declares it (A-F3). A missing store or
/// a still-declared slot is left untouched; this is best-effort housekeeping,
/// never a failure of the setup write.
fn prune_orphaned_slot(config_path: &Path, credentials_path: &Path, previous_slot: Option<&str>) {
    let Some(slot) = previous_slot.filter(|slot| !slot.trim().is_empty()) else {
        return;
    };
    if credentials_path.as_os_str().is_empty() {
        return;
    }
    let next = load_config(config_path);
    let still_declared = next
        .providers
        .iter()
        .any(|entry| entry.api_key_env.trim() == slot);
    if still_declared {
        return;
    }
    let _ = reasonix_config::remove_credential_from_file(credentials_path, slot);
}

/// The credential slot a provider's key lives in: the entry's own declared
/// slot when one exists, else the slot derived from the provider name.
fn credential_slot(config_path: &Path, provider: &str) -> String {
    let config = load_config(config_path);
    if let Some(entry) = config.provider(provider)
        && !entry.api_key_env.trim().is_empty()
    {
        return entry.api_key_env.clone();
    }
    reasonix_config::api_key_env_for(provider)
}

/// Persists the chosen `provider/model` as the top-level `default_model`
/// reference, touching only that line and leaving every other config byte
/// intact.
fn persist_default_model(
    config_path: &Path,
    provider: &str,
    model: &str,
) -> Result<(), SetupError> {
    if provider.contains(['"', '\\', '\n', '\r']) || model.contains(['"', '\\', '\n', '\r']) {
        return Err(SetupError::BadValue);
    }
    let reference = format!("{provider}/{model}");
    let existing = std::fs::read_to_string(config_path).unwrap_or_default();
    let line = format!("default_model = {}\n", toml_basic_string(&reference));
    let updated =
        reasonix_config::surgery::replace_toml_top_level_field(&existing, "default_model", &line);
    reasonix_config::write_config_file(config_path, updated.as_bytes(), true)
        .map_err(|error| SetupError::StoreWrite(error.to_string()))
}

/// Minimal TOML basic-string quoting for an already-validated identifier.
pub(crate) fn toml_basic_string(value: &str) -> String {
    let mut escaped = String::with_capacity(value.len() + 2);
    escaped.push('"');
    for ch in value.chars() {
        match ch {
            '\\' => escaped.push_str("\\\\"),
            '"' => escaped.push_str("\\\""),
            other => escaped.push(other),
        }
    }
    escaped.push('"');
    escaped
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paths(tmp: &tempfile::TempDir) -> (std::path::PathBuf, std::path::PathBuf) {
        (tmp.path().join("config.toml"), tmp.path().join(".env"))
    }

    fn write_config(tmp: &tempfile::TempDir, content: &str) -> std::path::PathBuf {
        let path = tmp.path().join("config.toml");
        std::fs::write(&path, content).expect("test fixture write");
        path
    }

    #[cfg(unix)]
    fn link_config(target: &std::path::Path, link: &std::path::Path) {
        std::os::unix::fs::symlink(target, link).expect("unix symlink");
    }

    #[test]
    fn an_empty_config_requires_setup() {
        let config = Config::builtin_defaults();
        let body = verdict(&config, Path::new(""));
        assert!(body.required);
        assert_eq!(body.no_provider, Some(true));
        assert!(body.provider.is_empty());
        assert!(body.model.is_empty());
    }

    #[test]
    fn a_configured_usable_entry_whose_key_is_stored_does_not_require_setup() {
        let tmp = crate::test_support::tempdir();
        let config_path = write_config(
            &tmp,
            r#"
default_model = "deepseek/flash"

[[providers]]
name = "deepseek"
kind = "openai"
base_url = "https://api.deepseek.com"
models = ["flash"]
api_key_env = "DEEPSEEK_API_KEY"
"#,
        );
        let credentials_path = tmp.path().join(".env");
        std::fs::write(&credentials_path, "DEEPSEEK_API_KEY=sk-stored\n").expect("env fixture");
        let body = read_verdict(&config_path, &credentials_path);
        assert!(!body.required);
        assert_eq!(body.provider, "deepseek");
        assert_eq!(body.model, "flash");
        assert_eq!(body.model_ref, "deepseek/flash");
        assert_eq!(body.key_env, "DEEPSEEK_API_KEY");
    }

    #[test]
    fn a_configured_entry_whose_key_is_missing_still_requires_setup() {
        let tmp = crate::test_support::tempdir();
        let config_path = write_config(
            &tmp,
            r#"
default_model = "deepseek/flash"

[[providers]]
name = "deepseek"
kind = "openai"
base_url = "https://api.deepseek.com"
models = ["flash"]
api_key_env = "DEEPSEEK_API_KEY"
"#,
        );
        let credentials_path = tmp.path().join(".env");
        let body = read_verdict(&config_path, &credentials_path);
        assert!(body.required);
        assert_eq!(body.no_provider, Some(false));
        assert_eq!(body.provider, "deepseek");
        assert_eq!(body.model_ref, "deepseek/flash");
        assert_eq!(body.key_env, "DEEPSEEK_API_KEY");
    }

    #[test]
    fn an_entry_that_needs_no_key_does_not_require_setup() {
        let tmp = crate::test_support::tempdir();
        let config_path = write_config(
            &tmp,
            r#"
default_model = "local/m"

[[providers]]
name = "local"
kind = "openai"
base_url = "http://127.0.0.1:11434/v1"
models = ["m"]
"#,
        );
        let credentials_path = tmp.path().join(".env");
        let body = read_verdict(&config_path, &credentials_path);
        assert!(!body.required);
        assert_eq!(body.provider, "local");
    }

    #[test]
    fn an_entry_without_an_endpoint_still_requires_setup() {
        let tmp = crate::test_support::tempdir();
        let config_path = write_config(
            &tmp,
            r#"
default_model = "relay/m"

[[providers]]
name = "relay"
kind = ""
base_url = ""
models = ["m"]
api_key_env = "RELAY_API_KEY"
"#,
        );
        let body = read_verdict(&config_path, &tmp.path().join(".env"));
        assert!(body.required);
        assert_eq!(body.no_provider, Some(false));
    }

    #[test]
    fn read_verdict_on_a_missing_config_reports_required() {
        let tmp = crate::test_support::tempdir();
        let (config_path, _) = paths(&tmp);
        let body = read_verdict(&config_path, &tmp.path().join(".env"));
        assert!(body.required);
        assert_eq!(body.no_provider, Some(true));
    }

    #[test]
    fn apply_setup_persists_provider_model_and_key_in_the_secure_store() {
        let tmp = crate::test_support::tempdir();
        let (config_path, credentials_path) = paths(&tmp);
        let body = ProviderSetupPost {
            provider: "deepseek".to_owned(),
            model: "flash".to_owned(),
            api_key: Some("sk-test-123".to_owned()),
        };
        apply_setup(&config_path, &credentials_path, &body).expect("apply setup");

        let config_text = std::fs::read_to_string(&config_path).unwrap();
        assert!(
            config_text.contains("default_model = \"deepseek/flash\""),
            "config = {config_text:?}"
        );
        // The key lives in the credential store, not the config file.
        assert!(!config_text.contains("sk-test-123"));
        let env_text = std::fs::read_to_string(&credentials_path).unwrap();
        assert!(
            env_text.contains("DEEPSEEK_API_KEY=sk-test-123"),
            "env = {env_text:?}"
        );
    }

    #[test]
    fn apply_setup_without_provider_and_model_refuses_a_missing_field() {
        let tmp = crate::test_support::tempdir();
        let (config_path, credentials_path) = paths(&tmp);
        let body = ProviderSetupPost::default();
        let error = apply_setup(&config_path, &credentials_path, &body).unwrap_err();
        assert!(matches!(error, SetupError::MissingField(_)));
    }

    #[cfg(unix)]
    #[test]
    fn apply_setup_writes_through_a_config_symlink_and_keeps_the_link() {
        let tmp = crate::test_support::tempdir();
        let target = tmp.path().join("real-config.toml");
        std::fs::write(&target, "old = 1\n").unwrap();
        let config_path = tmp.path().join("config.toml");
        link_config(&target, &config_path);
        let credentials_path = tmp.path().join(".env");
        let body = ProviderSetupPost {
            provider: "deepseek".to_owned(),
            model: "flash".to_owned(),
            api_key: Some("sk-test-123".to_owned()),
        };
        apply_setup(&config_path, &credentials_path, &body).expect("apply setup");

        // The user's link is preserved; the body lands on its resolved target.
        assert!(
            std::fs::symlink_metadata(&config_path)
                .unwrap()
                .file_type()
                .is_symlink()
        );
        let target_text = std::fs::read_to_string(&target).unwrap();
        assert!(
            target_text.contains("default_model = \"deepseek/flash\""),
            "target = {target_text:?}"
        );
        // The key never rides the config file, even through a link.
        assert!(!target_text.contains("sk-test-123"));
        let env_text = std::fs::read_to_string(&credentials_path).unwrap();
        assert!(env_text.contains("DEEPSEEK_API_KEY=sk-test-123"));
    }

    #[test]
    fn apply_setup_creates_missing_parent_directories_for_the_config() {
        let tmp = crate::test_support::tempdir();
        let config_path = tmp.path().join("nested").join("deep").join("config.toml");
        let credentials_path = tmp.path().join(".env");
        let body = ProviderSetupPost {
            provider: "deepseek".to_owned(),
            model: "flash".to_owned(),
            api_key: None,
        };
        apply_setup(&config_path, &credentials_path, &body).expect("apply setup");
        let text = std::fs::read_to_string(&config_path).unwrap();
        assert!(
            text.contains("default_model = \"deepseek/flash\""),
            "config = {text:?}"
        );
    }

    #[test]
    fn a_key_with_a_line_break_is_a_400_bad_value_not_a_store_failure() {
        let tmp = crate::test_support::tempdir();
        let (config_path, credentials_path) = paths(&tmp);
        let body = ProviderSetupPost {
            provider: "deepseek".to_owned(),
            model: "flash".to_owned(),
            api_key: Some("sk-line\nbreak".to_owned()),
        };
        let error = apply_setup(&config_path, &credentials_path, &body).unwrap_err();
        match error {
            SetupError::BadValueField { field, .. } => assert_eq!(field, "apiKey"),
            other => panic!("expected a 400 bad-value field, got {other:?}"),
        }
        // The rejected key never reached the store.
        assert!(
            !credentials_path.exists()
                || !std::fs::read_to_string(&credentials_path)
                    .unwrap_or_default()
                    .contains("sk-line")
        );
    }

    #[test]
    fn switching_provider_prunes_the_old_active_providers_orphan_slot() {
        let tmp = crate::test_support::tempdir();
        let (config_path, credentials_path) = paths(&tmp);
        std::fs::write(&config_path, "default_model = \"custom-relay/m\"\n")
            .expect("fixture config");
        std::fs::write(&credentials_path, "CUSTOM_RELAY_API_KEY=old-secret\n")
            .expect("fixture env");

        let body = ProviderSetupPost {
            provider: "deepseek".to_owned(),
            model: "flash".to_owned(),
            api_key: Some("sk-new-123".to_owned()),
        };
        apply_setup(&config_path, &credentials_path, &body).expect("apply setup");

        let env_text = std::fs::read_to_string(&credentials_path).unwrap();
        // The orphan slot's active assignment is gone; the store may leave its
        // cleared tombstone marker behind, which is the removed state.
        assert!(
            !env_text.contains("CUSTOM_RELAY_API_KEY="),
            "orphan old slot must be pruned, env = {env_text:?}"
        );
        assert!(env_text.contains("DEEPSEEK_API_KEY=sk-new-123"));
    }

    #[test]
    fn a_slot_still_declared_by_a_remaining_entry_is_kept_on_switch() {
        let tmp = crate::test_support::tempdir();
        let (config_path, credentials_path) = paths(&tmp);
        std::fs::write(
            &config_path,
            r#"
default_model = "relay/m"

[[providers]]
name = "relay"
kind = "openai"
base_url = "https://relay.example"
models = ["m"]
api_key_env = "RELAY_API_KEY"
"#,
        )
        .expect("fixture config");
        std::fs::write(&credentials_path, "RELAY_API_KEY=shared-secret\n").expect("fixture env");

        let body = ProviderSetupPost {
            provider: "deepseek".to_owned(),
            model: "flash".to_owned(),
            api_key: Some("sk-new-123".to_owned()),
        };
        apply_setup(&config_path, &credentials_path, &body).expect("apply setup");

        let env_text = std::fs::read_to_string(&credentials_path).unwrap();
        assert!(
            env_text.contains("RELAY_API_KEY=shared-secret"),
            "a declared slot must survive the switch, env = {env_text:?}"
        );
        assert!(env_text.contains("DEEPSEEK_API_KEY=sk-new-123"));
    }
}
