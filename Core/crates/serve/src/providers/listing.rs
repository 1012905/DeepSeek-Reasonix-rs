//! `GET /providers`: the model sources this profile has, as the desktop reads
//! them. A key never appears here — only whether the slot holds one.

use std::collections::BTreeMap;
use std::path::Path;

use axum::extract::State;
use axum::response::Response;
use serde::Serialize;

use reasonix_config::provider::Pricing;
use reasonix_config::{Config, ProviderEntry};

use crate::router::{RouterState, write_json};

/// One source (Go `providerView`), carrying the fields the desktop reads plus
/// the stored declarations it edits.
#[derive(Debug, Serialize)]
pub(crate) struct ProviderView {
    pub name: String,
    #[serde(rename = "displayName", skip_serializing_if = "String::is_empty")]
    pub display_name: String,
    pub kind: String,
    #[serde(rename = "baseUrl")]
    pub base_url: String,
    pub models: Vec<String>,
    #[serde(rename = "modelAliases", skip_serializing_if = "BTreeMap::is_empty")]
    pub model_aliases: BTreeMap<String, String>,
    #[serde(rename = "hideModelPrefix", skip_serializing_if = "is_false")]
    pub hide_model_prefix: bool,
    #[serde(rename = "visionModels")]
    pub vision_models: Vec<String>,
    pub default: String,
    #[serde(rename = "hasKey")]
    pub has_key: bool,
    #[serde(rename = "keyEnv", skip_serializing_if = "String::is_empty")]
    pub key_env: String,
    #[serde(rename = "inUse")]
    pub in_use: bool,
    pub preset: bool,
    #[serde(rename = "contextWindow", skip_serializing_if = "is_zero")]
    pub context_window: i64,
    #[serde(rename = "maxOutputTokens", skip_serializing_if = "is_zero")]
    pub max_output_tokens: i64,
    #[serde(rename = "idleTimeoutSeconds", skip_serializing_if = "is_zero")]
    pub idle_timeout_seconds: i64,
    #[serde(rename = "balanceUrl")]
    pub balance_url: String,
    #[serde(rename = "balanceFormat")]
    pub balance_format: String,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub headers: BTreeMap<String, String>,
    #[serde(rename = "extraBody", skip_serializing_if = "Option::is_none")]
    pub extra_body: Option<serde_json::Map<String, serde_json::Value>>,
    #[serde(rename = "reasoningProtocol", skip_serializing_if = "String::is_empty")]
    pub reasoning_protocol: String,
    #[serde(rename = "supportedEfforts", skip_serializing_if = "Vec::is_empty")]
    pub supported_efforts: Vec<String>,
    #[serde(rename = "defaultEffort", skip_serializing_if = "String::is_empty")]
    pub default_effort: String,
    #[serde(rename = "modelEfforts", skip_serializing_if = "BTreeMap::is_empty")]
    pub model_efforts: BTreeMap<String, ModelEffortView>,
    #[serde(rename = "modelProtocols", skip_serializing_if = "BTreeMap::is_empty")]
    pub model_protocols: BTreeMap<String, String>,
    #[serde(rename = "modelLimits", skip_serializing_if = "BTreeMap::is_empty")]
    pub model_limits: BTreeMap<String, ModelLimitsView>,
    #[serde(rename = "modelPrices", skip_serializing_if = "BTreeMap::is_empty")]
    pub model_prices: BTreeMap<String, ModelPriceView>,
    #[serde(rename = "billingMode")]
    pub billing_mode: &'static str,
    #[serde(rename = "officialPricing", skip_serializing_if = "is_false")]
    pub official_pricing: bool,
}

#[derive(Debug, Serialize)]
pub(crate) struct ModelEffortView {
    #[serde(rename = "supportedEfforts")]
    pub supported_efforts: Vec<String>,
    #[serde(rename = "defaultEffort", skip_serializing_if = "String::is_empty")]
    pub default_effort: String,
    // Declared ladders never claim it; Go sets Official on inherited ones only.
    #[serde(skip_serializing_if = "is_false")]
    pub official: bool,
}

#[derive(Debug, Serialize)]
pub(crate) struct ModelLimitsView {
    #[serde(rename = "contextWindow", skip_serializing_if = "is_zero")]
    pub context_window: i64,
    #[serde(rename = "maxOutputTokens", skip_serializing_if = "is_zero")]
    pub max_output_tokens: i64,
}

#[derive(Debug, Serialize)]
pub(crate) struct ModelPriceView {
    pub input: f64,
    pub output: f64,
    #[serde(rename = "cacheHit")]
    pub cache_hit: f64,
    pub currency: String,
    #[serde(rename = "sourceUrl", skip_serializing_if = "String::is_empty")]
    pub source_url: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub checked: String,
    // True only where the card is the vendor's own table's (Go modelPricesOf).
    #[serde(skip_serializing_if = "is_false")]
    pub official: bool,
}

fn is_false(value: &bool) -> bool {
    !*value
}

fn is_zero(value: &i64) -> bool {
    *value == 0
}

fn price_view(vendor: &str, model: &str, price: &Pricing) -> ModelPriceView {
    ModelPriceView {
        input: price.input,
        output: price.output,
        cache_hit: price.cache_hit,
        currency: price.currency.clone(),
        source_url: price.source_url.clone(),
        checked: price.checked.clone(),
        official: !vendor.is_empty()
            && reasonix_config::pricing::is_known_official_pricing(vendor, model, Some(price)),
    }
}

/// The provider half of the active model reference.
pub(crate) fn current_provider(config: &Config) -> String {
    config
        .default_model
        .split('/')
        .next()
        .unwrap_or_default()
        .trim()
        .to_owned()
}

/// Whether the slot holds a key: the credential store and nothing else. The
/// reference's read is `storedCredentialValue`, which opens the file and never
/// the process env, that being the store's own write target (CONFIG-020).
pub(crate) fn slot_has_key(credentials_path: &Path, slot: &str) -> bool {
    let slot = slot.trim();
    if slot.is_empty() {
        return false;
    }
    reasonix_config::env_file_has_value(credentials_path, slot)
}

pub(crate) fn view(entry: &ProviderEntry, current: &str, has_key: bool) -> ProviderView {
    let vendor = reasonix_config::provider::official_provider_kind(entry);
    let mut model_efforts = BTreeMap::new();
    let mut model_protocols = BTreeMap::new();
    let mut model_limits = BTreeMap::new();
    for (model, over) in &entry.model_overrides {
        if !over.supported_efforts.is_empty() || !over.default_effort.is_empty() {
            model_efforts.insert(
                model.clone(),
                ModelEffortView {
                    supported_efforts: over.supported_efforts.clone(),
                    default_effort: over.default_effort.clone(),
                    official: false,
                },
            );
        }
        if !over.reasoning_protocol.is_empty() {
            model_protocols.insert(model.clone(), over.reasoning_protocol.clone());
        }
        if over.context_window > 0 || over.max_output_tokens > 0 {
            model_limits.insert(
                model.clone(),
                ModelLimitsView {
                    context_window: over.context_window,
                    max_output_tokens: over.max_output_tokens,
                },
            );
        }
    }

    ProviderView {
        name: entry.name.clone(),
        display_name: entry.display_name.trim().to_owned(),
        kind: entry.kind.trim().to_ascii_lowercase(),
        base_url: entry.base_url.clone(),
        models: entry.model_list(),
        model_aliases: entry.model_aliases.clone(),
        hide_model_prefix: entry.hide_model_prefix,
        vision_models: entry.vision_models.clone(),
        default: entry.default_model(),
        has_key,
        key_env: entry.api_key_env.clone(),
        in_use: entry.name == current,
        preset: !entry.preset_id.trim().is_empty(),
        context_window: entry.context_window,
        max_output_tokens: entry.max_output_tokens,
        idle_timeout_seconds: entry.idle_timeout_seconds,
        balance_url: entry.balance_url.trim().to_owned(),
        balance_format: entry.balance_format.trim().to_owned(),
        headers: entry.headers.clone(),
        extra_body: serde_json::to_value(&entry.extra_body)
            .ok()
            .and_then(|value| value.as_object().cloned()),
        reasoning_protocol: entry.reasoning_protocol.trim().to_ascii_lowercase(),
        supported_efforts: entry.supported_efforts.clone(),
        default_effort: entry.default_effort.trim().to_ascii_lowercase(),
        model_efforts,
        model_protocols,
        model_limits,
        model_prices: entry
            .prices
            .iter()
            .map(|(model, price)| (model.clone(), price_view(&vendor, model, price)))
            .collect(),
        billing_mode: entry.provider_billing_mode(),
        official_pricing: !vendor.is_empty(),
    }
}

pub(crate) fn views(config: &Config, credentials_path: &Path) -> Vec<ProviderView> {
    let current = current_provider(config);
    config
        .providers
        .iter()
        .map(|entry| {
            let has_key = slot_has_key(credentials_path, &entry.api_key_env);
            view(entry, &current, has_key)
        })
        .collect()
}

pub(crate) async fn list(State(state): State<RouterState>) -> Response {
    let config = super::load_config(&state.config_path);
    write_json(&views(&config, &state.credentials_path))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry() -> ProviderEntry {
        let mut entry = ProviderEntry::default();
        entry.name = "deepseek".to_owned();
        entry.kind = "OpenAI".to_owned();
        entry.base_url = "https://api.deepseek.com".to_owned();
        entry.models = vec!["flash".to_owned(), "pro".to_owned()];
        entry.default = "pro".to_owned();
        entry.api_key_env = "DEEPSEEK_API_KEY".to_owned();
        entry.resolved_api_key = "sk-never-echoed".to_owned();
        entry
    }

    #[test]
    fn a_view_carries_every_field_the_desktop_reads() {
        let json = serde_json::to_value(view(&entry(), "deepseek", true)).expect("serializes");
        for key in [
            "name", "kind", "baseUrl", "models", "default", "hasKey", "inUse", "preset",
        ] {
            assert!(json.get(key).is_some(), "missing {key} in {json}");
        }
        assert_eq!(json["kind"], "openai");
        assert_eq!(json["default"], "pro");
        assert_eq!(json["inUse"], true);
        assert_eq!(json["hasKey"], true);
        assert_eq!(json["keyEnv"], "DEEPSEEK_API_KEY");
        assert_eq!(json["billingMode"], "payg");
    }

    #[test]
    fn a_view_never_carries_the_resolved_key() {
        let json = serde_json::to_value(view(&entry(), "deepseek", true)).expect("serializes");
        let rendered = json.to_string();
        assert!(!rendered.contains("sk-never-echoed"), "{rendered}");
    }

    /// Go modelPricesOf: `official` is the card the vendor's own table
    /// carries, judged per model; a declared effort ladder never claims it
    /// (Go sets Official on inherited ladders only).
    #[test]
    fn a_vendor_table_price_reads_official_and_a_user_price_does_not() {
        use reasonix_config::provider::ProviderModelOverride;

        let mut official = entry();
        let card = reasonix_config::pricing::deep_seek_official_prices_for_currency("USD")
            .remove(reasonix_config::pricing::DEEPSEEK_PRO_MODEL)
            .expect("the vendor table prices the pro model");
        official.prices.insert(
            reasonix_config::pricing::DEEPSEEK_PRO_MODEL.to_owned(),
            card,
        );
        let json = serde_json::to_value(view(&official, "deepseek", true)).expect("serializes");
        assert_eq!(json["officialPricing"], true, "{json}");
        assert_eq!(
            json["modelPrices"][reasonix_config::pricing::DEEPSEEK_PRO_MODEL]["official"],
            true,
            "{json}"
        );

        let mut user = entry();
        user.prices.insert(
            reasonix_config::pricing::DEEPSEEK_PRO_MODEL.to_owned(),
            Pricing {
                input: 1.0,
                output: 2.0,
                currency: "USD".to_owned(),
                ..Pricing::default()
            },
        );
        let json = serde_json::to_value(view(&user, "deepseek", true)).expect("serializes");
        assert!(
            json["modelPrices"][reasonix_config::pricing::DEEPSEEK_PRO_MODEL]
                .get("official")
                .is_none(),
            "a price the vendor's table does not carry is the user's own: {json}"
        );

        let mut declared = official;
        declared.model_overrides.insert(
            reasonix_config::pricing::DEEPSEEK_PRO_MODEL.to_owned(),
            ProviderModelOverride {
                supported_efforts: vec!["standard".to_owned()],
                ..ProviderModelOverride::default()
            },
        );
        let json = serde_json::to_value(view(&declared, "deepseek", true)).expect("serializes");
        assert!(
            json["modelEfforts"][reasonix_config::pricing::DEEPSEEK_PRO_MODEL]
                .get("official")
                .is_none(),
            "a declared ladder is not the vendor's contract: {json}"
        );
    }

    #[test]
    fn only_the_active_reference_reads_as_in_use() {
        let other = view(&entry(), "relay", false);
        assert!(!other.in_use);
        assert!(!other.has_key);
    }

    #[test]
    fn an_empty_slot_holds_no_key() {
        let tmp = crate::test_support::tempdir();
        assert!(!slot_has_key(
            &tmp.path().join("missing.env"),
            "DEEPSEEK_API_KEY"
        ));
        assert!(!slot_has_key(&tmp.path().join("missing.env"), "  "));
    }

    /// The pin makes an ambient name a same-process fact, so the predicate has
    /// to keep answering from the file alone (Go `storedCredentialValue`).
    #[test]
    fn an_ambient_name_without_a_stored_line_is_not_a_key() {
        const SLOT: &str = "CONFIG020_SERVE_AMBIENT_ONLY";
        let tmp = crate::test_support::tempdir();
        let path = tmp.path().join(".env");
        reasonix_platform::envpin::pin(SLOT, "ambient");
        let ambient_only = slot_has_key(&path, SLOT);
        reasonix_config::set_credential(&path, SLOT, "stored", None).expect("store write");
        let stored = slot_has_key(&path, SLOT);
        reasonix_platform::envpin::unpin(SLOT);
        assert!(!ambient_only, "the environment is not the store");
        assert!(stored, "the stored line is");
    }

    #[test]
    fn the_list_is_an_array_even_with_no_source() {
        let config = Config::builtin_defaults();
        let tmp = crate::test_support::tempdir();
        assert!(views(&config, &tmp.path().join("missing.env")).is_empty());
    }
}
