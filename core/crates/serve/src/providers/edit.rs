//! `POST /providers/edit`, `/providers/remove` and `/providers/display-name`:
//! changing a source that already exists.
//!
//! An edit starts from the saved entry, so every field the panel cannot show
//! survives it; the write replaces that one `[[providers]]` block and leaves
//! every other byte of the config alone. A key goes to the credential store
//! and never to the config file.

use std::collections::BTreeMap;
use std::path::Path;

use axum::Router;
use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use serde::{Deserialize, Serialize};

use reasonix_config::effort::{stored_effort_levels, stored_reasoning_protocol};
use reasonix_config::provider::{Pricing, ProviderEntry, normalize_provider_effort_fields};
use reasonix_config::{
    Config, ExtraBodyError, extra_body_from_json, free_api_key_env_for, remove_provider_table,
    upsert_provider_table, write_config_file,
};

use super::protocols::{
    answers_for, is_supported_kind, resolve_kind, supports_server_web_search,
    supports_stateful_continuation,
};
use super::save::{SaveError, save_error_response, store_key};
use crate::refuse::{Reason, decode_body, refuse_response};
use crate::router::RouterState;

/// Longest label a source may carry, in characters (Go
/// `MaxProviderDisplayNameRunes`).
const MAX_DISPLAY_NAME_CHARS: usize = 64;
/// Wallet readout formats this kernel decodes (Go `billing.Format`).
const BALANCE_FORMATS: [&str; 3] = ["deepseek", "moonshot", "openrouter"];
/// The two billing modes a quote knows (Go `pricing.BillingMode*`).
const BILLING_MODES: [&str; 2] = [
    reasonix_contract::pricing::rates::BILLING_MODE_PAYG,
    reasonix_contract::pricing::rates::BILLING_MODE_SUBSCRIPTION_EQUIVALENT,
];

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct EditBody {
    name: String,
    #[serde(rename = "baseUrl")]
    base_url: String,
    kind: Option<String>,
    #[serde(rename = "apiKey")]
    api_key: String,
    models: Vec<String>,
    default: String,
    vision: Vec<String>,
    #[serde(rename = "modelAliases")]
    model_aliases: Option<BTreeMap<String, String>>,
    #[serde(rename = "hideModelPrefix")]
    hide_model_prefix: Option<bool>,
    #[serde(rename = "contextWindow")]
    context_window: Option<i64>,
    #[serde(rename = "maxOutputTokens")]
    max_output_tokens: Option<i64>,
    #[serde(rename = "idleTimeoutSeconds")]
    idle_timeout_seconds: Option<i64>,
    #[serde(rename = "balanceUrl")]
    balance_url: Option<String>,
    #[serde(rename = "balanceFormat")]
    balance_format: Option<String>,
    headers: Option<BTreeMap<String, String>>,
    #[serde(rename = "extraBody")]
    extra_body: Option<BTreeMap<String, serde_json::Value>>,
    #[serde(rename = "reasoningProtocol")]
    reasoning_protocol: Option<String>,
    #[serde(rename = "webSearch")]
    web_search: Option<bool>,
    continuation: Option<String>,
    #[serde(rename = "supportedEfforts")]
    supported_efforts: Option<Vec<String>>,
    #[serde(rename = "defaultEffort")]
    default_effort: Option<String>,
    #[serde(rename = "modelEfforts")]
    model_efforts: Option<BTreeMap<String, ModelEffortBody>>,
    #[serde(rename = "modelLimits")]
    model_limits: Option<BTreeMap<String, ModelLimitsBody>>,
    #[serde(rename = "modelPrices")]
    model_prices: Option<BTreeMap<String, Option<ModelPriceBody>>>,
    #[serde(rename = "billingMode")]
    billing_mode: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct ModelEffortBody {
    #[serde(rename = "supportedEfforts")]
    supported_efforts: Vec<String>,
    #[serde(rename = "defaultEffort")]
    default_effort: String,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct ModelLimitsBody {
    #[serde(rename = "contextWindow")]
    context_window: i64,
    #[serde(rename = "maxOutputTokens")]
    max_output_tokens: i64,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct ModelPriceBody {
    input: f64,
    output: f64,
    #[serde(rename = "cacheHit")]
    cache_hit: f64,
    currency: String,
    #[serde(rename = "sourceUrl")]
    source_url: String,
    checked: String,
}

#[derive(Debug)]
enum EditError {
    Shape(ShapeError),
    Wire(WireError),
    Model(ModelError),
    Store(StoreError),
}

#[derive(Debug)]
enum ShapeError {
    Missing,
    NameRequired,
    NamesRequired,
    NoModelsPicked,
    DefaultNotSelected { model: String },
    KindUnsupported { kind: String },
    KindPinnedEndpoint { kind: String },
    DisplayNameTooLong,
    DisplayNameInvalid,
    ExtraBodyNull { path: String },
}

#[derive(Debug)]
enum WireError {
    BadContextWindow,
    BadMaxOutputTokens,
    BadIdleTimeout,
    BalanceUrlInvalid,
    BalanceFormatUnknown { format: String },
    BillingModeUnknown,
    NoWebSearchWire,
    NoContinuation,
    BadContinuation,
    BadReasoningProtocol { protocol: String },
    DefaultEffortNotListed { level: String },
}

#[derive(Debug)]
enum ModelError {
    ModelEffortUnlisted { model: String },
    ModelDefaultEffortNotListed { model: String, level: String },
    ModelLimitsUnlisted { model: String },
    BadModelContextWindow { model: String },
    ModelPricesUnlisted { model: String },
    BadModelPrice { model: String },
    BadPriceSource { model: String },
    ModelAliasUnlisted { model: String },
}

#[derive(Debug)]
enum StoreError {
    ConfigUnreadable,
    StoreWrite(String),
    Key(SaveError),
}

fn edit_error_response(error: EditError) -> Response {
    match error {
        EditError::Shape(inner) => shape_refusal(inner),
        EditError::Wire(inner) => wire_refusal(inner),
        EditError::Model(inner) => model_refusal(inner),
        EditError::Store(inner) => store_refusal(inner),
    }
}

fn shape_refusal(error: ShapeError) -> Response {
    match error {
        ShapeError::Missing => crate::refuse::not_found("provider", ""),
        ShapeError::NameRequired => refuse_response(
            StatusCode::BAD_REQUEST,
            &Reason::new("provider.name_required", "a provider name is required"),
        ),
        ShapeError::NamesRequired => crate::refuse::missing_field("names"),
        ShapeError::NoModelsPicked => refuse_response(
            StatusCode::BAD_REQUEST,
            &Reason::new("provider.no_models_picked", "pick at least one model"),
        ),
        ShapeError::DefaultNotSelected { model } => refuse_response(
            StatusCode::BAD_REQUEST,
            &Reason::new(
                "provider.default_not_selected",
                "the default is not one of the selected models",
            )
            .with_param("model", model),
        ),
        ShapeError::KindUnsupported { kind } => refuse_response(
            StatusCode::UNPROCESSABLE_ENTITY,
            &Reason::new("provider.kind_unsupported", "unsupported provider kind")
                .with_param("kind", kind),
        ),
        ShapeError::KindPinnedEndpoint { kind } => refuse_response(
            StatusCode::CONFLICT,
            &Reason::new(
                "provider.kind_pinned_endpoint",
                "this source pins a request URL or auth header written for its current protocol",
            )
            .with_param("kind", kind),
        ),
        ShapeError::DisplayNameTooLong => refuse_response(
            StatusCode::BAD_REQUEST,
            &Reason::new(
                "provider.display_name_too_long",
                "the display name is too long",
            )
            .with_param("max", MAX_DISPLAY_NAME_CHARS as i64),
        ),
        ShapeError::DisplayNameInvalid => refuse_response(
            StatusCode::BAD_REQUEST,
            &Reason::new(
                "provider.display_name_invalid",
                "the display name contains a control character",
            ),
        ),
        ShapeError::ExtraBodyNull { path } => refuse_response(
            StatusCode::BAD_REQUEST,
            &Reason::new(
                "provider.extra_body_null",
                "extra body field cannot be null",
            )
            .with_param("path", path),
        ),
    }
}

fn wire_refusal(error: WireError) -> Response {
    match error {
        WireError::BadContextWindow => refuse_response(
            StatusCode::BAD_REQUEST,
            &Reason::new(
                "provider.bad_context_window",
                "context window cannot be negative",
            ),
        ),
        WireError::BadMaxOutputTokens => refuse_response(
            StatusCode::BAD_REQUEST,
            &Reason::new(
                "provider.bad_max_output_tokens",
                "maximum output tokens cannot be negative",
            ),
        ),
        WireError::BadIdleTimeout => refuse_response(
            StatusCode::BAD_REQUEST,
            &Reason::new(
                "provider.bad_idle_timeout",
                "idle timeout is outside the allowed range",
            )
            .with_param("min", reasonix_provider::config::MIN_IDLE_TIMEOUT_SECONDS)
            .with_param("max", reasonix_provider::config::MAX_IDLE_TIMEOUT_SECONDS),
        ),
        WireError::BalanceUrlInvalid => refuse_response(
            StatusCode::BAD_REQUEST,
            &Reason::new(
                "provider.balance_url_invalid",
                "the balance address must be an http or https URL",
            ),
        ),
        WireError::BalanceFormatUnknown { format } => refuse_response(
            StatusCode::BAD_REQUEST,
            &Reason::new(
                "provider.balance_format_unknown",
                "that balance format is not one of the declared formats",
            )
            .with_param("format", format)
            .with_param("formats", BALANCE_FORMATS.to_vec()),
        ),
        WireError::BillingModeUnknown => refuse_response(
            StatusCode::BAD_REQUEST,
            &Reason::new(
                "provider.billing_mode_unknown",
                "the billing mode must be payg or subscription_equivalent",
            )
            .with_param("modes", BILLING_MODES.to_vec()),
        ),
        WireError::NoWebSearchWire => refuse_response(
            StatusCode::BAD_REQUEST,
            &Reason::new(
                "provider.no_websearch_wire",
                "this protocol has no wire format for a provider-executed web search",
            ),
        ),
        WireError::NoContinuation => refuse_response(
            StatusCode::BAD_REQUEST,
            &Reason::new(
                "provider.no_continuation",
                "this protocol carries no stored state between turns",
            ),
        ),
        WireError::BadContinuation => {
            crate::refuse::bad_value("continuation", &["auto", "stateful", "stateless"])
        }
        WireError::BadReasoningProtocol { protocol } => refuse_response(
            StatusCode::BAD_REQUEST,
            &Reason::new(
                "provider.bad_reasoning_protocol",
                "unknown reasoning protocol",
            )
            .with_param("protocol", protocol),
        ),
        WireError::DefaultEffortNotListed { level } => refuse_response(
            StatusCode::BAD_REQUEST,
            &Reason::new(
                "provider.default_effort_not_listed",
                "default effort is not one of the declared levels",
            )
            .with_param("level", level),
        ),
    }
}

fn model_refusal(error: ModelError) -> Response {
    match error {
        ModelError::ModelEffortUnlisted { model } => refuse_response(
            StatusCode::BAD_REQUEST,
            &Reason::new(
                "provider.model_effort_unlisted",
                "that is not one of the selected models",
            )
            .with_param("model", model),
        ),
        ModelError::ModelDefaultEffortNotListed { model, level } => refuse_response(
            StatusCode::BAD_REQUEST,
            &Reason::new(
                "provider.model_default_effort_not_listed",
                "default effort is not one of the levels declared for that model",
            )
            .with_param("model", model)
            .with_param("level", level),
        ),
        ModelError::ModelLimitsUnlisted { model } => refuse_response(
            StatusCode::BAD_REQUEST,
            &Reason::new(
                "provider.model_limits_unlisted",
                "that is not one of the selected models",
            )
            .with_param("model", model),
        ),
        ModelError::BadModelContextWindow { model } => refuse_response(
            StatusCode::BAD_REQUEST,
            &Reason::new(
                "provider.bad_model_context_window",
                "context window for that model cannot be negative",
            )
            .with_param("model", model),
        ),
        ModelError::ModelPricesUnlisted { model } => refuse_response(
            StatusCode::BAD_REQUEST,
            &Reason::new(
                "provider.model_prices_unlisted",
                "that is not one of the selected models",
            )
            .with_param("model", model),
        ),
        ModelError::BadModelPrice { model } => refuse_response(
            StatusCode::BAD_REQUEST,
            &Reason::new(
                "provider.bad_model_price",
                "the price must be a non-negative number in a known currency",
            )
            .with_param("model", model),
        ),
        ModelError::BadPriceSource { model } => refuse_response(
            StatusCode::BAD_REQUEST,
            &Reason::new(
                "provider.bad_price_source",
                "the source of the price must be an http or https link",
            )
            .with_param("model", model),
        ),
        ModelError::ModelAliasUnlisted { model } => refuse_response(
            StatusCode::BAD_REQUEST,
            &Reason::new(
                "provider.model_alias_unlisted",
                "model aliases must name selected models by their exact IDs",
            )
            .with_param("model", model),
        ),
    }
}

fn store_refusal(error: StoreError) -> Response {
    match error {
        StoreError::ConfigUnreadable => refuse_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            &Reason::new(
                "provider.config_unreadable",
                "the user config could not be read",
            ),
        ),
        StoreError::StoreWrite(message) => crate::refuse::write_err(
            StatusCode::INTERNAL_SERVER_ERROR,
            &crate::refuse::RefuseError::Plain(message),
        ),
        StoreError::Key(error) => save_error_response(error),
    }
}

/// The label a person gave a source, normalized, or the typed reason it cannot
/// be stored.
fn normalize_display_name(raw: &str) -> Result<String, EditError> {
    let trimmed = raw.trim();
    if trimmed.chars().count() > MAX_DISPLAY_NAME_CHARS {
        return Err(EditError::Shape(ShapeError::DisplayNameTooLong));
    }
    if trimmed.chars().any(char::is_control) {
        return Err(EditError::Shape(ShapeError::DisplayNameInvalid));
    }
    Ok(trimmed.to_owned())
}

fn trimmed_non_empty(values: &[String]) -> Vec<String> {
    super::save::dedup(values)
}

fn load_config(config_path: &Path) -> Result<Config, EditError> {
    if config_path.as_os_str().is_empty() {
        return Err(EditError::Store(StoreError::ConfigUnreadable));
    }
    if !config_path.exists() {
        return Ok(Config::builtin_defaults());
    }
    Config::load_strict(&[config_path.to_path_buf()])
        .map_err(|_| EditError::Store(StoreError::ConfigUnreadable))
}

fn write_body(config_path: &Path, updated: String) -> Result<(), EditError> {
    write_config_file(config_path, updated.as_bytes(), true)
        .map_err(|error| EditError::Store(StoreError::StoreWrite(error.to_string())))
}

fn apply_edit(
    config_path: &Path,
    credentials_path: &Path,
    body: &EditBody,
) -> Result<(), EditError> {
    let name = body.name.trim().to_owned();
    let config = load_config(config_path)?;
    let mut entry = config
        .provider(&name)
        .cloned()
        .ok_or(EditError::Shape(ShapeError::Missing))?;
    let models = trimmed_non_empty(&body.models);
    if models.is_empty() {
        return Err(EditError::Shape(ShapeError::NoModelsPicked));
    }
    let default = body.default.trim().to_owned();
    if !default.is_empty() && !models.contains(&default) {
        return Err(EditError::Shape(ShapeError::DefaultNotSelected {
            model: default,
        }));
    }

    let base_url = body.base_url.trim().to_owned();
    if !base_url.is_empty() {
        entry.base_url = base_url;
    }
    if let Some(requested) = body.kind.as_deref() {
        let kind = resolve_kind(requested);
        if !is_supported_kind(&kind) || answers_for(&kind) != answers_for(&entry.kind) {
            return Err(EditError::Shape(ShapeError::KindUnsupported { kind }));
        }
        if kind != resolve_kind(&entry.kind)
            && (!entry.request_url.trim().is_empty()
                || !entry.chat_url.trim().is_empty()
                || entry.auth_header)
        {
            return Err(EditError::Shape(ShapeError::KindPinnedEndpoint { kind }));
        }
        entry.kind = kind;
    }

    entry.models = models.clone();
    entry.model = String::new();
    entry.default = default;
    apply_model_aliases(&mut entry, &models, body.model_aliases.as_ref())?;
    if let Some(hide) = body.hide_model_prefix {
        entry.hide_model_prefix = hide;
    }
    entry.vision_models = trimmed_non_empty(&body.vision);
    entry.vision = false;
    for model in &models {
        if let Some(over) = entry.model_overrides.get_mut(model) {
            over.vision = Some(entry.vision_models.contains(model));
        }
    }

    apply_numeric_fields(&mut entry, body)?;
    apply_model_limits(&mut entry, &models, body.model_limits.as_ref())?;
    if let Some(headers) = body.headers.as_ref() {
        entry.headers = headers
            .iter()
            .filter_map(|(raw_name, raw_value)| {
                let name = raw_name.trim();
                let value = raw_value.trim();
                (!name.is_empty() && !value.is_empty()).then(|| (name.to_owned(), value.to_owned()))
            })
            .collect();
    }
    apply_reasoning_fields(&mut entry, &models, body)?;
    apply_endpoint_switches(&mut entry, body)?;
    apply_billing_mode(&mut entry, body.billing_mode.as_deref())?;
    apply_balance_fields(&mut entry, body)?;
    if let Some(extra) = body.extra_body.as_ref() {
        entry.extra_body = extra_body_from_json(extra).map_err(|error| match error {
            ExtraBodyError::Null { path } => EditError::Shape(ShapeError::ExtraBodyNull { path }),
            other => EditError::Store(StoreError::StoreWrite(other.to_string())),
        })?;
    }
    apply_model_prices(&mut entry, &models, body.model_prices.as_ref())?;

    normalize_provider_effort_fields(&mut entry);

    let text = std::fs::read_to_string(config_path).unwrap_or_default();
    write_body(config_path, upsert_provider_table(&text, &entry))?;

    let key = body.api_key.trim();
    if !key.is_empty() {
        if entry.api_key_env.trim().is_empty() {
            entry.api_key_env = free_api_key_env_for(&entry.name, &config.providers, |_| false)
                .map_err(|_| {
                    EditError::Store(StoreError::Key(SaveError::BadKeySlot {
                        name: entry.name.clone(),
                        slot: reasonix_config::api_key_env_for(&entry.name),
                    }))
                })?;
            let text = std::fs::read_to_string(config_path).unwrap_or_default();
            write_body(config_path, upsert_provider_table(&text, &entry))?;
        }
        store_key(credentials_path, &entry.api_key_env, key)
            .map_err(|error| EditError::Store(StoreError::Key(error)))?;
    }
    Ok(())
}

fn apply_model_aliases(
    entry: &mut ProviderEntry,
    models: &[String],
    sent: Option<&BTreeMap<String, String>>,
) -> Result<(), EditError> {
    let Some(sent) = sent else {
        return Ok(());
    };
    let mut next = entry.model_aliases.clone();
    for (model, value) in sent {
        let model = model.trim().to_owned();
        if !models.contains(&model) {
            return Err(EditError::Model(ModelError::ModelAliasUnlisted { model }));
        }
        next.insert(model, normalize_display_name(value)?);
    }
    for model in models {
        if sent
            .iter()
            .all(|(key, value)| key.trim() != model || value.trim().is_empty())
        {
            next.remove(model);
        }
    }
    entry.model_aliases = next;
    Ok(())
}

fn apply_numeric_fields(entry: &mut ProviderEntry, body: &EditBody) -> Result<(), EditError> {
    if let Some(window) = body.context_window {
        if window < 0 {
            return Err(EditError::Wire(WireError::BadContextWindow));
        }
        entry.context_window = window;
    }
    if let Some(max_out) = body.max_output_tokens {
        if max_out < 0 {
            return Err(EditError::Wire(WireError::BadMaxOutputTokens));
        }
        entry.max_output_tokens = max_out;
    }
    if let Some(idle) = body.idle_timeout_seconds {
        let min = reasonix_provider::config::MIN_IDLE_TIMEOUT_SECONDS as i64;
        let max = reasonix_provider::config::MAX_IDLE_TIMEOUT_SECONDS as i64;
        if idle != 0 && !(min..=max).contains(&idle) {
            return Err(EditError::Wire(WireError::BadIdleTimeout));
        }
        entry.idle_timeout_seconds = idle;
    }
    Ok(())
}

fn apply_model_limits(
    entry: &mut ProviderEntry,
    models: &[String],
    sent: Option<&BTreeMap<String, ModelLimitsBody>>,
) -> Result<(), EditError> {
    let Some(sent) = sent else {
        return Ok(());
    };
    for model in sent.keys() {
        if !models.contains(&model.trim().to_owned()) {
            return Err(EditError::Model(ModelError::ModelLimitsUnlisted {
                model: model.trim().to_owned(),
            }));
        }
    }
    for model in models {
        let want = sent
            .iter()
            .find(|(key, _)| key.trim() == model)
            .map(|(_, value)| value);
        let (window, max_out) = want.map_or((0, 0), |v| (v.context_window, v.max_output_tokens));
        if window < 0 {
            return Err(EditError::Model(ModelError::BadModelContextWindow {
                model: model.clone(),
            }));
        }
        let over = entry.model_overrides.entry(model.clone()).or_default();
        over.context_window = window;
        over.max_output_tokens = max_out;
        if window == 0 && max_out == 0 {
            entry.model_overrides.remove(model);
        }
    }
    Ok(())
}

fn apply_reasoning_fields(
    entry: &mut ProviderEntry,
    models: &[String],
    body: &EditBody,
) -> Result<(), EditError> {
    if let Some(raw) = body.reasoning_protocol.as_deref() {
        let (stored, recognized) = stored_reasoning_protocol(raw);
        if !recognized {
            return Err(EditError::Wire(WireError::BadReasoningProtocol {
                protocol: raw.trim().to_owned(),
            }));
        }
        entry.reasoning_protocol = stored;
    }
    if body.supported_efforts.is_some() || body.default_effort.is_some() {
        if let Some(levels) = body.supported_efforts.as_ref() {
            entry.supported_efforts = stored_effort_levels(levels);
        }
        if let Some(default) = body.default_effort.as_deref() {
            entry.default_effort = default.trim().to_ascii_lowercase();
        }
        if !entry.default_effort.is_empty()
            && !entry.supported_efforts.contains(&entry.default_effort)
        {
            if !entry.supported_efforts.is_empty() {
                return Err(EditError::Wire(WireError::DefaultEffortNotListed {
                    level: entry.default_effort.clone(),
                }));
            }
            entry.default_effort = String::new();
        }
    }
    let Some(sent) = body.model_efforts.as_ref() else {
        return Ok(());
    };
    for model in sent.keys() {
        if !models.contains(&model.trim().to_owned()) {
            return Err(EditError::Model(ModelError::ModelEffortUnlisted {
                model: model.trim().to_owned(),
            }));
        }
    }
    for model in models {
        let want = sent
            .iter()
            .find(|(key, _)| key.trim() == model)
            .map(|(_, value)| value);
        let levels = want.map_or_else(Vec::new, |v| stored_effort_levels(&v.supported_efforts));
        let default = want
            .map(|v| v.default_effort.trim().to_ascii_lowercase())
            .unwrap_or_default();
        if !default.is_empty() && !levels.contains(&default) {
            return Err(EditError::Model(ModelError::ModelDefaultEffortNotListed {
                model: model.clone(),
                level: default,
            }));
        }
        let over = entry.model_overrides.entry(model.clone()).or_default();
        over.supported_efforts = levels;
        over.default_effort = default;
        if over.supported_efforts.is_empty() && over.default_effort.is_empty() {
            entry.model_overrides.remove(model);
        }
    }
    Ok(())
}

fn apply_endpoint_switches(entry: &mut ProviderEntry, body: &EditBody) -> Result<(), EditError> {
    if let Some(on) = body.web_search {
        if !supports_server_web_search(&entry.kind) {
            return Err(EditError::Wire(WireError::NoWebSearchWire));
        }
        entry.web_search = Some(on);
    }
    if let Some(raw) = body.continuation.as_deref() {
        let mode = raw.trim().to_ascii_lowercase();
        if !matches!(mode.as_str(), "auto" | "stateful" | "stateless") {
            return Err(EditError::Wire(WireError::BadContinuation));
        }
        if !supports_stateful_continuation(&entry.kind) {
            return Err(EditError::Wire(WireError::NoContinuation));
        }
        entry.responses_stateful = None;
        entry.responses_mode = if mode == "auto" { String::new() } else { mode };
    }
    Ok(())
}

fn apply_billing_mode(entry: &mut ProviderEntry, mode: Option<&str>) -> Result<(), EditError> {
    let Some(raw) = mode else {
        return Ok(());
    };
    let mode = raw.trim();
    if !BILLING_MODES.contains(&mode) {
        return Err(EditError::Wire(WireError::BillingModeUnknown));
    }
    entry.billing_mode = mode.to_owned();
    Ok(())
}

fn apply_balance_fields(entry: &mut ProviderEntry, body: &EditBody) -> Result<(), EditError> {
    if let Some(raw) = body.balance_url.as_deref() {
        let trimmed = raw.trim().to_owned();
        if !trimmed.is_empty() && !is_http_url(&trimmed) {
            return Err(EditError::Wire(WireError::BalanceUrlInvalid));
        }
        entry.balance_url = trimmed.clone();
        if trimmed.is_empty() {
            entry.balance_format = String::new();
        }
    }
    if let Some(raw) = body.balance_format.as_deref() {
        let format = raw.trim().to_owned();
        if !format.is_empty() && !BALANCE_FORMATS.contains(&format.as_str()) {
            return Err(EditError::Wire(WireError::BalanceFormatUnknown { format }));
        }
        entry.balance_format = format;
    }
    Ok(())
}

fn is_http_url(raw: &str) -> bool {
    let rest = raw
        .strip_prefix("https://")
        .or_else(|| raw.strip_prefix("http://"));
    let Some(rest) = rest else {
        return false;
    };
    let host = rest.split(['/', '?', '#']).next().unwrap_or_default();
    !host.is_empty()
}

fn apply_model_prices(
    entry: &mut ProviderEntry,
    models: &[String],
    sent: Option<&BTreeMap<String, Option<ModelPriceBody>>>,
) -> Result<(), EditError> {
    let Some(sent) = sent else {
        return Ok(());
    };
    for model in sent.keys() {
        if !models.contains(&model.trim().to_owned()) {
            return Err(EditError::Model(ModelError::ModelPricesUnlisted {
                model: model.trim().to_owned(),
            }));
        }
    }
    for model in models {
        let want = sent
            .iter()
            .find(|(key, _)| key.trim() == model)
            .and_then(|(_, value)| value.as_ref());
        let Some(want) = want else {
            entry.prices.remove(model);
            continue;
        };
        if want.input < 0.0 || want.output < 0.0 || want.cache_hit < 0.0 {
            return Err(EditError::Model(ModelError::BadModelPrice {
                model: model.clone(),
            }));
        }
        let source = want.source_url.trim();
        if !source.is_empty() && !is_http_url(source) {
            return Err(EditError::Model(ModelError::BadPriceSource {
                model: model.clone(),
            }));
        }
        entry.prices.insert(
            model.clone(),
            Pricing {
                cache_hit: want.cache_hit,
                input: want.input,
                output: want.output,
                currency: reasonix_contract::pricing::amount::normalize_currency(&want.currency),
                source_url: source.to_owned(),
                checked: want.checked.trim().to_owned(),
            },
        );
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Display name
// ---------------------------------------------------------------------------

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct RenameBody {
    names: Vec<String>,
    #[serde(rename = "displayName")]
    display_name: String,
}

/// The label every named source carries, or nothing at all: one missing name
/// leaves the whole account unlabelled rather than partly relabelled.
fn apply_rename(config_path: &Path, body: &RenameBody) -> Result<(), EditError> {
    let names = trimmed_non_empty(&body.names);
    if names.is_empty() {
        return Err(EditError::Shape(ShapeError::NamesRequired));
    }
    let label = normalize_display_name(&body.display_name)?;
    let config = load_config(config_path)?;
    let mut entries: Vec<ProviderEntry> = Vec::with_capacity(names.len());
    for name in &names {
        let entry = config
            .provider(name)
            .cloned()
            .ok_or(EditError::Shape(ShapeError::Missing))?;
        entries.push(entry);
    }
    let mut text = std::fs::read_to_string(config_path).unwrap_or_default();
    for mut entry in entries {
        entry.display_name = label.clone();
        text = upsert_provider_table(&text, &entry);
    }
    write_body(config_path, text)
}

// ---------------------------------------------------------------------------
// Removal
// ---------------------------------------------------------------------------

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct RemoveBody {
    name: String,
}

/// What a removal changed besides the source: role ids handed to another
/// source or emptied (Go `providerRemovalView`).
#[derive(Debug, Default, Serialize, PartialEq, Eq)]
struct RemovalView {
    #[serde(rename = "movedTo")]
    moved_to: String,
    moved: Vec<String>,
    cleared: Vec<String>,
}

fn apply_remove(config_path: &Path, body: &RemoveBody) -> Result<RemovalView, EditError> {
    let name = body.name.trim().to_owned();
    if name.is_empty() {
        return Err(EditError::Shape(ShapeError::NameRequired));
    }
    let config = load_config(config_path)?;
    if config.provider(&name).is_none() {
        // Already gone is the state the caller asked for.
        return Ok(RemovalView::default());
    }
    let fallback = config
        .providers
        .iter()
        .find(|other| {
            other.name != name
                && !other.base_url.trim().is_empty()
                && !other.kind.trim().is_empty()
                && !other.model_list().is_empty()
        })
        .map(|other| format!("{}/{}", other.name, other.default_model()));

    let mut text = remove_provider_table(
        &std::fs::read_to_string(config_path).unwrap_or_default(),
        &name,
    );
    let mut removal = RemovalView::default();
    let targets = |reference: &str| reference.split('/').next().unwrap_or_default().trim() == name;

    if targets(&config.default_model) {
        text = role_line(text, "default_model", fallback.as_deref());
        record(&mut removal, "default", fallback.as_deref());
    }
    if targets(&config.agent.planner_model) {
        text = role_line_in_section(text, "agent", "planner_model", fallback.as_deref());
        record(&mut removal, "planner", fallback.as_deref());
    }
    if targets(&config.agent.subagent_model) {
        text = role_line_in_section(text, "agent", "subagent_model", fallback.as_deref());
        record(&mut removal, "subagent", fallback.as_deref());
    }
    let mut subagent_models = config.agent.subagent_models.clone();
    let mut skills: Vec<String> = subagent_models
        .iter()
        .filter(|(_, reference)| targets(reference))
        .map(|(skill, _)| skill.clone())
        .collect();
    skills.sort();
    for skill in skills {
        match fallback.as_deref() {
            Some(target) => {
                subagent_models.insert(skill.clone(), target.to_owned());
                removal.moved.push(format!("subagent:{skill}"));
                removal.moved_to = target.to_owned();
            }
            None => {
                subagent_models.remove(&skill);
                removal.cleared.push(format!("subagent:{skill}"));
            }
        }
    }
    if !subagent_models.is_empty() || !config.agent.subagent_models.is_empty() {
        let rendered = reasonix_config::render_scope::render_string_map(&subagent_models);
        text = reasonix_config::surgery::upsert_toml_section_key(
            &text,
            "agent",
            "subagent_models",
            &format!("subagent_models = {rendered}"),
        );
    }
    if let Some(access) = config.desktop.provider_access.as_ref() {
        let kept: Vec<String> = access
            .iter()
            .filter(|listed| listed.trim() != name)
            .cloned()
            .collect();
        if kept.len() != access.len() {
            let rendered = reasonix_config::render_scope::render_string_array(&kept);
            text = reasonix_config::surgery::upsert_toml_section_key(
                &text,
                "desktop",
                "provider_access",
                &format!("provider_access = {rendered}"),
            );
        }
    }

    write_body(config_path, text)?;
    Ok(removal)
}

fn record(removal: &mut RemovalView, role: &str, fallback: Option<&str>) {
    match fallback {
        Some(target) => {
            removal.moved.push(role.to_owned());
            removal.moved_to = target.to_owned();
        }
        None => removal.cleared.push(role.to_owned()),
    }
}

fn role_line(text: String, key: &str, value: Option<&str>) -> String {
    let reference = value.unwrap_or_default();
    reasonix_config::surgery::replace_toml_top_level_field(
        &text,
        key,
        &format!(
            "{key} = {}\n",
            crate::provider_setup::toml_basic_string(reference)
        ),
    )
}

fn role_line_in_section(text: String, section: &str, key: &str, value: Option<&str>) -> String {
    let reference = value.unwrap_or_default();
    reasonix_config::surgery::upsert_toml_section_key(
        &text,
        section,
        key,
        &format!(
            "{key} = {}\n",
            crate::provider_setup::toml_basic_string(reference)
        ),
    )
}

// ---------------------------------------------------------------------------
// Routes
// ---------------------------------------------------------------------------

pub(crate) fn routes() -> Router<RouterState> {
    Router::new()
        .route("/providers/edit", post(edit).fallback(super::wrong_method))
        .route(
            "/providers/remove",
            post(remove).fallback(super::wrong_method),
        )
        .route(
            "/providers/display-name",
            post(rename).fallback(super::wrong_method),
        )
}

async fn edit(State(state): State<RouterState>, request: Request<Body>) -> Response {
    let body = match decode_body::<EditBody>(request.into_body()).await {
        Ok(body) => body,
        Err(_) => return crate::refuse::bad_body(),
    };
    let name = body.name.trim().to_owned();
    match apply_edit(&state.config_path, &state.credentials_path, &body) {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(EditError::Shape(ShapeError::Missing)) => crate::refuse::not_found("provider", &name),
        Err(error) => edit_error_response(error),
    }
}

async fn rename(State(state): State<RouterState>, request: Request<Body>) -> Response {
    let body = match decode_body::<RenameBody>(request.into_body()).await {
        Ok(body) => body,
        Err(_) => return crate::refuse::bad_body(),
    };
    if trimmed_non_empty(&body.names).is_empty() {
        return crate::refuse::missing_field("names");
    }
    match apply_rename(&state.config_path, &body) {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(EditError::Shape(ShapeError::Missing)) => {
            crate::refuse::not_found("provider", &body.names.join(", "))
        }
        Err(error) => edit_error_response(error),
    }
}

async fn remove(State(state): State<RouterState>, request: Request<Body>) -> Response {
    let body = match decode_body::<RemoveBody>(request.into_body()).await {
        Ok(body) => body,
        Err(_) => return crate::refuse::bad_body(),
    };
    if body.name.trim().is_empty() {
        return refuse_response(
            StatusCode::BAD_REQUEST,
            &Reason::new("provider.name_required", "a provider name is required"),
        );
    }
    match apply_remove(&state.config_path, &body) {
        Ok(removal) if removal.moved.is_empty() && removal.cleared.is_empty() => {
            StatusCode::NO_CONTENT.into_response()
        }
        Ok(removal) => crate::router::write_json(&removal),
        Err(error) => edit_error_response(error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paths(tmp: &tempfile::TempDir) -> (std::path::PathBuf, std::path::PathBuf) {
        (tmp.path().join("config.toml"), tmp.path().join(".env"))
    }

    fn seed(config_path: &Path) {
        std::fs::write(
            config_path,
            concat!(
                "default_model = \"deepseek/pro\"\n\n",
                "[[providers]]\n",
                "name = \"deepseek\"\n",
                "kind = \"openai\"\n",
                "base_url = \"https://api.deepseek.com\"\n",
                "models = [\"flash\", \"pro\"]\n",
                "default = \"pro\"\n",
                "api_key_env = \"DEEPSEEK_API_KEY\"\n",
                "headers = { X-Auth = \"kept\" }\n",
                "model_aliases = { pro = \"Pro\" }\n",
            ),
        )
        .expect("fixture");
    }

    fn edit() -> EditBody {
        EditBody {
            name: "deepseek".to_owned(),
            models: vec!["flash".to_owned(), "pro".to_owned()],
            default: "pro".to_owned(),
            ..EditBody::default()
        }
    }

    #[test]
    fn an_edit_changes_only_the_fields_it_names() {
        let tmp = crate::test_support::tempdir();
        let (config_path, credentials_path) = paths(&tmp);
        seed(&config_path);

        let mut body = edit();
        body.base_url = "https://relay.example/v1".to_owned();
        body.context_window = Some(0);
        apply_edit(&config_path, &credentials_path, &body).expect("edited");

        let reloaded = Config::load(std::slice::from_ref(&config_path)).expect("reloads");
        let entry = reloaded.provider("deepseek").expect("entry");
        assert_eq!(entry.base_url, "https://relay.example/v1");
        assert_eq!(entry.context_window, 0);
        assert_eq!(
            entry.headers.get("X-Auth").map(String::as_str),
            Some("kept")
        );
        assert_eq!(
            entry.model_aliases.get("pro").map(String::as_str),
            Some("Pro")
        );
        assert_eq!(entry.api_key_env, "DEEPSEEK_API_KEY");
    }

    #[test]
    fn a_typed_key_reaches_the_store_and_never_the_config() {
        let tmp = crate::test_support::tempdir();
        let (config_path, credentials_path) = paths(&tmp);
        seed(&config_path);

        let mut body = edit();
        body.api_key = "sk-rotated-secret".to_owned();
        apply_edit(&config_path, &credentials_path, &body).expect("edited");

        let text = std::fs::read_to_string(&config_path).expect("config");
        assert!(!text.contains("sk-rotated-secret"), "{text}");
        assert!(reasonix_config::env_file_has_value(
            &credentials_path,
            "DEEPSEEK_API_KEY"
        ));
    }

    #[test]
    fn the_wire_refusals_answer_before_any_write() {
        let tmp = crate::test_support::tempdir();
        let (config_path, credentials_path) = paths(&tmp);
        seed(&config_path);
        let before = std::fs::read_to_string(&config_path).expect("config");

        let mut no_models = edit();
        no_models.models = vec!["  ".to_owned()];
        assert!(matches!(
            apply_edit(&config_path, &credentials_path, &no_models),
            Err(EditError::Shape(ShapeError::NoModelsPicked))
        ));

        let mut bad_default = edit();
        bad_default.default = "missing".to_owned();
        assert!(matches!(
            apply_edit(&config_path, &credentials_path, &bad_default),
            Err(EditError::Shape(ShapeError::DefaultNotSelected { .. }))
        ));

        let mut bad_kind = edit();
        bad_kind.kind = Some("telepathy".to_owned());
        assert!(matches!(
            apply_edit(&config_path, &credentials_path, &bad_kind),
            Err(EditError::Shape(ShapeError::KindUnsupported { .. }))
        ));

        let mut bad_window = edit();
        bad_window.context_window = Some(-1);
        assert!(matches!(
            apply_edit(&config_path, &credentials_path, &bad_window),
            Err(EditError::Wire(WireError::BadContextWindow))
        ));

        let mut bad_idle = edit();
        bad_idle.idle_timeout_seconds = Some(1_000_000);
        assert!(matches!(
            apply_edit(&config_path, &credentials_path, &bad_idle),
            Err(EditError::Wire(WireError::BadIdleTimeout))
        ));

        let mut bad_balance = edit();
        bad_balance.balance_url = Some("ftp://wallet".to_owned());
        assert!(matches!(
            apply_edit(&config_path, &credentials_path, &bad_balance),
            Err(EditError::Wire(WireError::BalanceUrlInvalid))
        ));

        let mut bad_billing = edit();
        bad_billing.billing_mode = Some("barter".to_owned());
        assert!(matches!(
            apply_edit(&config_path, &credentials_path, &bad_billing),
            Err(EditError::Wire(WireError::BillingModeUnknown))
        ));

        let mut bad_web_search = edit();
        bad_web_search.web_search = Some(true);
        assert!(matches!(
            apply_edit(&config_path, &credentials_path, &bad_web_search),
            Err(EditError::Wire(WireError::NoWebSearchWire))
        ));

        let mut bad_protocol = edit();
        bad_protocol.reasoning_protocol = Some("telepathy".to_owned());
        assert!(matches!(
            apply_edit(&config_path, &credentials_path, &bad_protocol),
            Err(EditError::Wire(WireError::BadReasoningProtocol { .. }))
        ));

        let mut unlisted_price = edit();
        unlisted_price.model_prices = Some(BTreeMap::from([(
            "gone".to_owned(),
            Some(ModelPriceBody::default()),
        )]));
        assert!(matches!(
            apply_edit(&config_path, &credentials_path, &unlisted_price),
            Err(EditError::Model(ModelError::ModelPricesUnlisted { .. }))
        ));

        let mut null_body = edit();
        null_body.extra_body = Some(BTreeMap::from([(
            "thinking".to_owned(),
            serde_json::Value::Null,
        )]));
        assert!(matches!(
            apply_edit(&config_path, &credentials_path, &null_body),
            Err(EditError::Shape(ShapeError::ExtraBodyNull { .. }))
        ));

        assert_eq!(
            std::fs::read_to_string(&config_path).expect("config"),
            before,
            "no refusal may write the config"
        );
    }

    #[test]
    fn an_unlisted_model_keeps_its_declaration_only_when_untouched() {
        let tmp = crate::test_support::tempdir();
        let (config_path, credentials_path) = paths(&tmp);
        seed(&config_path);

        let mut body = edit();
        body.models = vec!["pro".to_owned()];
        body.default = "pro".to_owned();
        body.model_limits = Some(BTreeMap::from([(
            "pro".to_owned(),
            ModelLimitsBody {
                context_window: 128_000,
                max_output_tokens: 8_192,
            },
        )]));
        apply_edit(&config_path, &credentials_path, &body).expect("edited");

        let reloaded = Config::load(std::slice::from_ref(&config_path)).expect("reloads");
        let entry = reloaded.provider("deepseek").expect("entry");
        assert_eq!(entry.model_list(), vec!["pro".to_owned()]);
        let over = entry.model_overrides.get("pro").expect("declared limits");
        assert_eq!(over.context_window, 128_000);
        assert_eq!(over.max_output_tokens, 8_192);
    }

    #[test]
    fn a_rename_labels_every_named_source_or_none() {
        let tmp = crate::test_support::tempdir();
        let (config_path, _) = paths(&tmp);
        seed(&config_path);

        apply_rename(
            &config_path,
            &RenameBody {
                names: vec!["deepseek".to_owned()],
                display_name: "  DeepSeek  ".to_owned(),
            },
        )
        .expect("renamed");
        let reloaded = Config::load(std::slice::from_ref(&config_path)).expect("reloads");
        assert_eq!(
            reloaded.provider("deepseek").expect("entry").display_name,
            "DeepSeek"
        );

        assert!(matches!(
            apply_rename(
                &config_path,
                &RenameBody {
                    names: vec!["deepseek".to_owned(), "nope".to_owned()],
                    display_name: "Whole".to_owned(),
                },
            ),
            Err(EditError::Shape(ShapeError::Missing))
        ));
        let reloaded = Config::load(std::slice::from_ref(&config_path)).expect("reloads");
        assert_eq!(
            reloaded.provider("deepseek").expect("entry").display_name,
            "DeepSeek",
            "a partly applied rename must not land"
        );

        assert!(matches!(
            apply_rename(
                &config_path,
                &RenameBody {
                    names: vec!["deepseek".to_owned()],
                    display_name: "line\nbreak".to_owned(),
                },
            ),
            Err(EditError::Shape(ShapeError::DisplayNameInvalid))
        ));
    }

    #[test]
    fn removing_the_source_in_use_moves_the_default_role() {
        let tmp = crate::test_support::tempdir();
        let (config_path, _) = paths(&tmp);
        std::fs::write(
            &config_path,
            concat!(
                "default_model = \"deepseek/pro\"\n\n",
                "[[providers]]\n",
                "name = \"deepseek\"\n",
                "kind = \"openai\"\n",
                "base_url = \"https://api.deepseek.com\"\n",
                "models = [\"pro\"]\n",
                "default = \"pro\"\n\n",
                "[[providers]]\n",
                "name = \"relay\"\n",
                "kind = \"openai\"\n",
                "base_url = \"https://relay.example\"\n",
                "models = [\"m\"]\n",
                "default = \"m\"\n",
            ),
        )
        .expect("fixture");

        let removal = apply_remove(
            &config_path,
            &RemoveBody {
                name: "deepseek".to_owned(),
            },
        )
        .expect("removed");
        assert_eq!(removal.moved, vec!["default".to_owned()]);
        assert_eq!(removal.moved_to, "relay/m");

        let reloaded = Config::load(std::slice::from_ref(&config_path)).expect("reloads");
        assert!(reloaded.provider("deepseek").is_none());
        assert_eq!(reloaded.default_model, "relay/m");
        assert!(reloaded.resolve_model(&reloaded.default_model).is_some());
    }

    #[test]
    fn removing_the_last_source_clears_the_default_role() {
        let tmp = crate::test_support::tempdir();
        let (config_path, _) = paths(&tmp);
        seed(&config_path);

        let removal = apply_remove(
            &config_path,
            &RemoveBody {
                name: "deepseek".to_owned(),
            },
        )
        .expect("removed");
        assert_eq!(removal.cleared, vec!["default".to_owned()]);
        assert!(removal.moved.is_empty());

        let text = std::fs::read_to_string(&config_path).expect("config");
        assert!(!text.contains("[[providers]]"), "{text}");
        let reloaded = Config::load(std::slice::from_ref(&config_path)).expect("reloads");
        assert!(reloaded.default_model.trim().is_empty());
        assert!(reloaded.resolve_model(&reloaded.default_model).is_none());
    }

    #[test]
    fn removing_a_source_that_is_already_gone_changes_nothing() {
        let tmp = crate::test_support::tempdir();
        let (config_path, _) = paths(&tmp);
        seed(&config_path);
        let before = std::fs::read_to_string(&config_path).expect("config");

        let removal = apply_remove(
            &config_path,
            &RemoveBody {
                name: "nope".to_owned(),
            },
        )
        .expect("already gone");
        assert_eq!(removal, RemovalView::default());
        assert_eq!(
            std::fs::read_to_string(&config_path).expect("config"),
            before
        );
    }
}
