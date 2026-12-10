//! `GET /providers/presets` and `POST /providers/presets/install`: the curated
//! model sources, and installing one by id.
//!
//! An install writes the credential to the secure store and the entry to the
//! user config; a key never enters the config file and never reaches a
//! response.

use std::path::Path;

use axum::Router;
use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::get;
use serde::{Deserialize, Serialize};

use reasonix_config::provider_presets::{provider_preset, provider_presets};

use super::save::{SaveError, choose_slot, is_valid_name, save_error_response, store_key};
use super::write_entry;
use crate::refuse::{Reason, decode_body, refuse_response, write_err};
use crate::router::{RouterState, write_json};

/// One curated source as the window lists it (Go `providerPresetView`).
#[derive(Debug, Serialize)]
struct PresetView {
    id: &'static str,
    label: &'static str,
    kind: String,
    #[serde(rename = "baseUrl")]
    base_url: String,
    vendor: &'static str,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct PresetInstall {
    #[serde(rename = "presetId")]
    preset_id: String,
    name: String,
    #[serde(rename = "apiKey")]
    api_key: String,
}

#[derive(Debug)]
enum InstallError {
    PresetIdRequired,
    PresetUnknown { id: String },
    NameInvalid,
    NameTaken { name: String },
    Save(SaveError),
}

fn install_error_response(error: InstallError) -> Response {
    match error {
        InstallError::PresetIdRequired => crate::refuse::missing_field("presetId"),
        InstallError::PresetUnknown { id } => refuse_response(
            StatusCode::NOT_FOUND,
            &Reason::new("provider.preset_unknown", "no such preset").with_param("presetId", id),
        ),
        InstallError::NameInvalid => refuse_response(
            StatusCode::BAD_REQUEST,
            &Reason::new("provider.name_invalid", "name has invalid characters"),
        ),
        InstallError::NameTaken { name } => refuse_response(
            StatusCode::CONFLICT,
            &Reason::new(
                "provider.name_taken",
                "a source with that name already exists",
            )
            .with_param("name", name),
        ),
        InstallError::Save(error) => save_error_response(error),
    }
}

/// A name nothing in the config claims, so an unnamed install lands beside
/// earlier ones of the same preset rather than over one.
fn unique_name(base: &str, config: &reasonix_config::Config) -> String {
    if config.provider(base).is_none() {
        return base.to_owned();
    }
    (2..)
        .map(|index| format!("{base}-{index}"))
        .find(|candidate| config.provider(candidate).is_none())
        .unwrap_or_else(|| base.to_owned())
}

fn apply_install(
    config_path: &Path,
    credentials_path: &Path,
    request: &PresetInstall,
) -> Result<InstalledBody, InstallError> {
    let preset_id = request.preset_id.trim();
    if preset_id.is_empty() {
        return Err(InstallError::PresetIdRequired);
    }
    let preset = provider_preset(preset_id).ok_or_else(|| InstallError::PresetUnknown {
        id: preset_id.to_owned(),
    })?;
    if config_path.as_os_str().is_empty() {
        return Err(InstallError::Save(SaveError::ConfigUnreadable));
    }
    let config = if config_path.exists() {
        reasonix_config::Config::load_strict(&[config_path.to_path_buf()])
            .map_err(|_| InstallError::Save(SaveError::ConfigUnreadable))?
    } else {
        reasonix_config::Config::builtin_defaults()
    };

    let requested = request.name.trim();
    let name = if requested.is_empty() {
        unique_name(preset.entry.name.as_str(), &config)
    } else {
        if !is_valid_name(requested) {
            return Err(InstallError::NameInvalid);
        }
        if config.provider(requested).is_some() {
            return Err(InstallError::NameTaken {
                name: requested.to_owned(),
            });
        }
        requested.to_owned()
    };

    let key = request.api_key.trim();
    let slot = choose_slot(
        &config,
        None,
        &name,
        &preset.entry.base_url,
        key,
        credentials_path,
    )
    .map_err(InstallError::Save)?;

    let mut entry = preset.entry.clone();
    entry.name = name.clone();
    entry.api_key_env = slot.clone();
    reasonix_config::provider::normalize_provider_effort_fields(&mut entry);

    write_entry(config_path, &config, &entry).map_err(InstallError::Save)?;
    if !key.is_empty() {
        store_key(credentials_path, &slot, key).map_err(InstallError::Save)?;
    }

    Ok(InstalledBody {
        model_ref: super::first_model_ref(&entry),
        names: vec![name],
    })
}

#[derive(Debug, Serialize)]
struct InstalledBody {
    names: Vec<String>,
    /// The reference a placeholder runtime moves onto; never serialized.
    #[serde(skip)]
    model_ref: String,
}

pub(crate) fn routes() -> Router<RouterState> {
    Router::new()
        .route(
            "/providers/presets",
            get(list).fallback(super::wrong_method),
        )
        .route(
            "/providers/presets/install",
            axum::routing::post(install).fallback(super::wrong_method),
        )
}

async fn list() -> Response {
    let views: Vec<PresetView> = provider_presets()
        .into_iter()
        .map(|preset| PresetView {
            id: preset.id,
            label: preset.label,
            kind: preset.entry.kind,
            base_url: preset.entry.base_url,
            vendor: preset.vendor,
        })
        .collect();
    write_json(&views)
}

async fn install(State(state): State<RouterState>, request: Request<Body>) -> Response {
    let body = match decode_body::<PresetInstall>(request.into_body()).await {
        Ok(body) => body,
        Err(_) => return crate::refuse::bad_body(),
    };
    match apply_install(&state.config_path, &state.credentials_path, &body) {
        Ok(installed) => match super::leave_no_provider(&state, &installed.model_ref) {
            Ok(()) => write_json(&installed),
            Err(error) => write_err(StatusCode::INTERNAL_SERVER_ERROR, &error),
        },
        Err(error) => install_error_response(error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paths(tmp: &tempfile::TempDir) -> (std::path::PathBuf, std::path::PathBuf) {
        (tmp.path().join("config.toml"), tmp.path().join(".env"))
    }

    fn install(preset_id: &str, name: &str, api_key: &str) -> PresetInstall {
        PresetInstall {
            preset_id: preset_id.to_owned(),
            name: name.to_owned(),
            api_key: api_key.to_owned(),
        }
    }

    #[test]
    fn an_unknown_preset_is_refused() {
        let tmp = crate::test_support::tempdir();
        let (config_path, credentials_path) = paths(&tmp);
        let error = apply_install(
            &config_path,
            &credentials_path,
            &install("not-a-preset", "", ""),
        )
        .expect_err("unknown");
        assert!(
            matches!(error, InstallError::PresetUnknown { .. }),
            "{error:?}"
        );
    }

    #[test]
    fn an_install_writes_the_entry_and_keeps_the_key_out_of_the_config() {
        let tmp = crate::test_support::tempdir();
        let (config_path, credentials_path) = paths(&tmp);
        let installed = apply_install(
            &config_path,
            &credentials_path,
            &install("glm-cn", "", "sk-preset-secret"),
        )
        .expect("installed");
        assert_eq!(installed.names.len(), 1);

        let text = std::fs::read_to_string(&config_path).expect("config written");
        assert!(text.contains("[[providers]]"), "{text}");
        assert!(!text.contains("sk-preset-secret"), "{text}");

        let reloaded =
            reasonix_config::Config::load(std::slice::from_ref(&config_path)).expect("reloads");
        let entry = reloaded
            .provider(&installed.names[0])
            .expect("the source is there");
        assert_eq!(entry.preset_id, "glm-cn");
        assert!(reasonix_config::env_file_has_value(
            &credentials_path,
            &entry.api_key_env
        ));
        assert_eq!(
            reloaded.default_model,
            format!("{}/{}", entry.name, entry.default)
        );
    }

    #[test]
    fn a_second_unnamed_install_lands_beside_the_first() {
        let tmp = crate::test_support::tempdir();
        let (config_path, credentials_path) = paths(&tmp);
        let first = apply_install(&config_path, &credentials_path, &install("glm-cn", "", ""))
            .expect("first");
        let second = apply_install(&config_path, &credentials_path, &install("glm-cn", "", ""))
            .expect("second");
        assert_ne!(first.names[0], second.names[0]);
    }

    #[test]
    fn a_taken_name_is_refused_and_an_invalid_one_too() {
        let tmp = crate::test_support::tempdir();
        let (config_path, credentials_path) = paths(&tmp);
        apply_install(
            &config_path,
            &credentials_path,
            &install("glm-cn", "mine", ""),
        )
        .expect("first");
        let taken = apply_install(
            &config_path,
            &credentials_path,
            &install("glm-cn", "mine", ""),
        )
        .expect_err("taken");
        assert!(matches!(taken, InstallError::NameTaken { .. }), "{taken:?}");

        let invalid = apply_install(
            &config_path,
            &credentials_path,
            &install("glm-cn", "-bad", ""),
        )
        .expect_err("invalid");
        assert!(matches!(invalid, InstallError::NameInvalid), "{invalid:?}");
    }

    #[test]
    fn the_listing_carries_no_key() {
        let json = serde_json::to_value(
            provider_presets()
                .into_iter()
                .map(|preset| PresetView {
                    id: preset.id,
                    label: preset.label,
                    kind: preset.entry.kind,
                    base_url: preset.entry.base_url,
                    vendor: preset.vendor,
                })
                .collect::<Vec<_>>(),
        )
        .expect("serializes");
        for entry in json.as_array().expect("an array") {
            for key in ["id", "label", "kind", "baseUrl", "vendor"] {
                assert!(entry.get(key).is_some(), "missing {key} in {entry}");
            }
            assert!(entry.get("apiKey").is_none());
        }
    }
}
