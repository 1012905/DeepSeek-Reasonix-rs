//! The v1-era provider normalizers: custom providers the old UI wrote without
//! a shipped preset, and the official model an entry with no model list still
//! implies.
//!
//! Anchors: `normalizeLegacyMimoCustomProviders` (load.go:1196-1222),
//! `applyLegacyMimoCatalog` (load.go:1054-1095), `normalizeLegacyProviderModels`
//! (load.go:1181-1194), docs/contracts/config.md §9.4. Both normalizers run on
//! every load in the reference and again during the one-time import, so a file
//! the old line wrote keeps the models and endpoint it meant.
//!
//! Only absent fields are filled: an entry the user has since pointed at a
//! relay, renamed a model on, or priced themselves keeps every choice it made.

use crate::model::Config;
use crate::pricing::{DEEPSEEK_FLASH_MODEL, DEEPSEEK_PRO_MODEL};

/// The two models the v1-era MiMo presets listed (preset_upgrade.rs).
pub(crate) const LEGACY_MIMO_MODELS: &[&str] = &["mimo-v2.5-pro", "mimo-v2.5"];

const MIMO_API_BASE_URL: &str = "https://api.xiaomimimo.com/v1";
const MIMO_TOKEN_PLAN_BASE_URL: &str = "https://token-plan-cn.xiaomimimo.com/v1";
const MIMO_API_KEY_ENV: &str = "MIMO_API_KEY";
const MIMO_CONTEXT_WINDOW: i64 = 1_048_576;
const MIMO_FLASH_CONTEXT_WINDOW: i64 = 1_000_000;
const MIMO_API_VISION: &[&str] = &["mimo-v2.5", "mimo-v2-omni"];
const MIMO_TOKEN_PLAN_VISION: &[&str] = &["mimo-v2.5"];
const MIMO_FLASH_MODELS: &[&str] = &[LEGACY_MIMO_MODELS[1]];
const MIMO_FLASH_VISION: &[&str] = &[LEGACY_MIMO_MODELS[1]];

/// The three model names the MiMo API host used to list, omni included
/// (`legacyMimoAPIModels` = the PAYG rows plus `mimo-v2-omni`).
const LEGACY_MIMO_API_MODELS: &[&str] = &["mimo-v2.5-pro", "mimo-v2.5", "mimo-v2-omni"];

/// One legacy custom-provider shape (`legacyMimoCustomProvider`, load.go:1287).
struct MimoProfile {
    kind: &'static str,
    base_url: &'static str,
    models: &'static [&'static str],
    default: &'static str,
    vision: &'static [&'static str],
    context_window: i64,
}

fn api_profile() -> MimoProfile {
    MimoProfile {
        kind: "openai",
        base_url: MIMO_API_BASE_URL,
        models: LEGACY_MIMO_API_MODELS,
        default: LEGACY_MIMO_MODELS[0],
        vision: MIMO_API_VISION,
        context_window: MIMO_CONTEXT_WINDOW,
    }
}

fn token_plan_profile() -> MimoProfile {
    MimoProfile {
        kind: "openai",
        base_url: MIMO_TOKEN_PLAN_BASE_URL,
        models: LEGACY_MIMO_MODELS,
        default: LEGACY_MIMO_MODELS[0],
        vision: MIMO_TOKEN_PLAN_VISION,
        context_window: MIMO_CONTEXT_WINDOW,
    }
}

fn flash_profile() -> MimoProfile {
    MimoProfile {
        kind: "openai",
        base_url: MIMO_API_BASE_URL,
        models: MIMO_FLASH_MODELS,
        default: LEGACY_MIMO_MODELS[1],
        vision: MIMO_FLASH_VISION,
        context_window: MIMO_FLASH_CONTEXT_WINDOW,
    }
}

fn mimo_profile(name: &str) -> Option<MimoProfile> {
    match name.trim().to_ascii_lowercase().as_str() {
        "mimo" | "mimo-pro" | "mimo-api" | "xiaomi-mimo" | "xiaomi_mimo" => Some(api_profile()),
        "mimo-token-plan" => Some(token_plan_profile()),
        "mimo-flash" => Some(flash_profile()),
        _ => None,
    }
}

/// The catalog a MiMo host implies, for a custom entry the UI named itself
/// (`normalizeLegacyMimoProviderCatalogs`, load.go:1030-1053).
fn host_profile(base_url: &str) -> Option<MimoProfile> {
    let rest = base_url
        .trim()
        .split_once("://")
        .map_or(base_url.trim(), |(_, rest)| rest);
    let authority = rest.split(['/', '?', '#']).next().unwrap_or(rest);
    let host = authority
        .rsplit_once('@')
        .map_or(authority, |(_, host)| host)
        .split_once(':')
        .map_or(authority, |(host, _)| host);
    match host.to_ascii_lowercase().as_str() {
        "api.xiaomimimo.com" => Some(api_profile()),
        "token-plan-cn.xiaomimimo.com" => Some(token_plan_profile()),
        _ => None,
    }
}

/// Fills the legacy custom providers: the MiMo endpoints, keys, catalogs,
/// context windows and domestic prices the v1-era UI created without a
/// preset. `xiaomi-mimo` and `xiaomi_mimo` are the same entry under an older
/// spelling and are renamed to `mimo` when that name is free.
///
/// Returns the notes for what was filled, in provider order; an empty list
/// means every entry already carried its own answer.
pub fn normalize_legacy_mimo_custom_providers(cfg: &mut Config) -> Vec<String> {
    let mut notes = Vec::new();
    rename_legacy_mimo_aliases(cfg, &mut notes);
    for entry in &mut cfg.providers {
        let Some(profile) = mimo_profile(&entry.name) else {
            continue;
        };
        let mut filled = false;
        if entry.kind.trim().is_empty() {
            entry.kind = profile.kind.to_owned();
            filled = true;
        }
        if entry.base_url.trim().is_empty() {
            entry.base_url = profile.base_url.to_owned();
            filled = true;
        }
        if entry.api_key_env.trim().is_empty() {
            entry.api_key_env = MIMO_API_KEY_ENV.to_owned();
            filled = true;
        }
        // A catalog the user curated stays exactly as written: `applyLegacyMimoCatalog`
        // only speaks for an entry that lists no models.
        if !entry.model_list().is_empty() {
            if filled {
                notes.push(format!(
                    "filled the legacy MiMo endpoint for provider {}",
                    entry.name
                ));
            }
            continue;
        }
        fill_catalog(entry, &profile);
        notes.push(format!(
            "filled the legacy MiMo catalog for provider {}",
            entry.name
        ));
    }
    // An entry the user named themselves but pointed at a MiMo host keeps the
    // catalog the host implies; a curated list is still never touched.
    for entry in &mut cfg.providers {
        if !entry.model_list().is_empty() {
            continue;
        }
        let Some(profile) = host_profile(&entry.base_url) else {
            continue;
        };
        fill_catalog(entry, &profile);
        notes.push(format!(
            "filled the legacy MiMo catalog for provider {} from its endpoint",
            entry.name
        ));
    }
    notes
}

/// `applyLegacyMimoCatalog` (load.go:1054-1095): the list, default, context
/// window, vision set, no-proxy flag and domestic prices, only for an entry
/// that listed no model of its own.
fn fill_catalog(entry: &mut crate::provider::ProviderEntry, profile: &MimoProfile) {
    entry.models = profile
        .models
        .iter()
        .map(|model| (*model).to_owned())
        .collect();
    entry.default = profile.default.to_owned();
    if entry.context_window <= 0 {
        entry.context_window = profile.context_window;
    }
    if entry.vision_models.is_empty() {
        entry.vision_models = profile
            .vision
            .iter()
            .map(|model| (*model).to_owned())
            .collect();
    }
    entry.no_proxy = true;
    if entry.price.is_none() && entry.prices.is_empty() {
        entry.prices = crate::pricing::official_vendor_prices_for("mimo", "CNY", profile.models);
    }
}

/// `xiaomi-mimo`/`xiaomi_mimo` → `mimo` (load.go:1198), skipping the rename when
/// another entry already holds the target name so two providers never collapse.
/// A reference that used the old spelling follows the entry to its new name.
fn rename_legacy_mimo_aliases(cfg: &mut Config, notes: &mut Vec<String>) {
    if cfg
        .providers
        .iter()
        .any(|entry| entry.name.trim().eq_ignore_ascii_case("mimo"))
    {
        return;
    }
    let mut renamed = None;
    for entry in &mut cfg.providers {
        let old = entry.name.trim().to_owned();
        if matches!(
            old.to_ascii_lowercase().as_str(),
            "xiaomi-mimo" | "xiaomi_mimo"
        ) {
            entry.name = "mimo".to_owned();
            renamed = Some(old);
            break;
        }
    }
    let Some(old) = renamed else {
        return;
    };
    retarget_provider_refs(cfg, &old, "mimo");
    notes.push(format!("renamed the legacy provider {old} to mimo"));
}

/// A `default_model` and the desktop access list name providers; both follow a
/// renamed legacy entry so the rename does not orphan the user's selection.
fn retarget_provider_refs(cfg: &mut Config, old: &str, new: &str) {
    if let Some(rest) = provider_ref_rest(&cfg.default_model, old) {
        cfg.default_model = format!("{new}{rest}");
    }
    if let Some(access) = cfg.desktop.provider_access.as_mut() {
        for name in access {
            if name.trim().eq_ignore_ascii_case(old) {
                *name = new.to_owned();
            }
        }
    }
}

/// The `/model` tail of `old`, `old/model`, or `old`; `None` when the value
/// names another provider.
fn provider_ref_rest(value: &str, old: &str) -> Option<String> {
    let value = value.trim();
    if value.eq_ignore_ascii_case(old) {
        return Some(String::new());
    }
    let (name, rest) = value.split_once('/')?;
    name.trim()
        .eq_ignore_ascii_case(old)
        .then(|| format!("/{rest}"))
}

/// Fills a model for a legacy entry that named itself but listed no model
/// (`normalizeLegacyProviderModels`, load.go:1181). Runs after the MiMo normalizer
/// so the richer MiMo catalog wins; only the names the old UI shipped are known.
pub fn normalize_legacy_provider_models(cfg: &mut Config) -> Vec<String> {
    let mut notes = Vec::new();
    for entry in &mut cfg.providers {
        if entry.model.trim().is_empty() && entry.models.is_empty() {
            let name = entry.name.trim().to_ascii_lowercase();
            let model = match name.as_str() {
                "deepseek-flash" => DEEPSEEK_FLASH_MODEL,
                "deepseek-pro" | "deepseek-reasoner" => DEEPSEEK_PRO_MODEL,
                "mimo" | "mimo-pro" | "mimo-api" | "mimo-token-plan" => LEGACY_MIMO_MODELS[0],
                "mimo-flash" => LEGACY_MIMO_MODELS[1],
                _ => continue,
            };
            entry.model = model.to_owned();
            notes.push(format!(
                "filled the model {model} for the legacy provider {}",
                entry.name
            ));
        }
    }
    notes
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::provider::ProviderEntry;

    fn entry(name: &str) -> ProviderEntry {
        ProviderEntry {
            name: name.to_owned(),
            ..ProviderEntry::default()
        }
    }

    #[test]
    fn a_mimo_provider_with_no_models_gets_the_legacy_catalog_and_domestic_prices() {
        let mut cfg = Config::builtin_defaults();
        cfg.providers = vec![entry("mimo-pro")];

        let notes = normalize_legacy_mimo_custom_providers(&mut cfg);

        assert_eq!(notes.len(), 1, "one fill is reported: {notes:?}");
        let provider = &cfg.providers[0];
        assert_eq!(provider.kind, "openai");
        assert_eq!(provider.base_url, MIMO_API_BASE_URL);
        assert_eq!(provider.api_key_env, MIMO_API_KEY_ENV);
        assert_eq!(
            provider.models,
            vec![
                "mimo-v2.5-pro".to_owned(),
                "mimo-v2.5".to_owned(),
                "mimo-v2-omni".to_owned()
            ]
        );
        assert_eq!(provider.default, "mimo-v2.5-pro");
        assert_eq!(provider.context_window, MIMO_CONTEXT_WINDOW);
        assert_eq!(
            provider.vision_models,
            vec!["mimo-v2.5".to_owned(), "mimo-v2-omni".to_owned()]
        );
        assert!(provider.no_proxy);
        assert!(
            provider.prices.contains_key("mimo-v2.5-pro"),
            "the domestic table seeds the catalog: {:?}",
            provider.prices
        );
        assert_eq!(
            provider.provider_billing_currency(),
            "CNY",
            "the domestic table seeds the catalog: {:?}",
            provider.prices
        );
    }

    #[test]
    fn a_user_named_entry_on_a_mimo_host_keeps_the_catalog_the_host_implies() {
        let mut cfg = Config::builtin_defaults();
        let mut mine = entry("my-mimo");
        mine.base_url = "https://token-plan-cn.xiaomimimo.com/v1".to_owned();
        cfg.providers = vec![mine];

        let notes = normalize_legacy_mimo_custom_providers(&mut cfg);

        assert_eq!(notes.len(), 1, "one fill is reported: {notes:?}");
        let provider = &cfg.providers[0];
        assert_eq!(
            provider.models,
            vec!["mimo-v2.5-pro".to_owned(), "mimo-v2.5".to_owned()]
        );
        assert_eq!(provider.default, "mimo-v2.5-pro");
        assert_eq!(provider.context_window, MIMO_CONTEXT_WINDOW);
        assert_eq!(provider.vision_models, vec!["mimo-v2.5".to_owned()]);
        assert!(provider.no_proxy);
        assert!(
            provider.prices.contains_key("mimo-v2.5"),
            "the domestic table seeds the catalog: {:?}",
            provider.prices
        );
    }

    #[test]
    fn a_curated_list_on_a_mimo_host_is_left_alone() {
        let mut cfg = Config::builtin_defaults();
        let mut mine = entry("my-mimo");
        mine.base_url = "https://api.xiaomimimo.com/v1".to_owned();
        mine.models = vec!["my-own-model".to_owned()];
        cfg.providers = vec![mine];

        assert!(normalize_legacy_mimo_custom_providers(&mut cfg).is_empty());
        assert_eq!(cfg.providers[0].models, vec!["my-own-model".to_owned()]);
        assert!(cfg.providers[0].prices.is_empty());
    }

    #[test]
    fn the_token_plan_endpoint_keeps_its_own_base_and_one_vision_model() {
        let mut cfg = Config::builtin_defaults();
        cfg.providers = vec![entry("mimo-token-plan")];

        normalize_legacy_mimo_custom_providers(&mut cfg);

        let provider = &cfg.providers[0];
        assert_eq!(provider.base_url, MIMO_TOKEN_PLAN_BASE_URL);
        assert_eq!(
            provider.models,
            vec!["mimo-v2.5-pro".to_owned(), "mimo-v2.5".to_owned()]
        );
        assert_eq!(provider.vision_models, vec!["mimo-v2.5".to_owned()]);
    }

    #[test]
    fn mimo_flash_is_one_model_at_a_million_tokens() {
        let mut cfg = Config::builtin_defaults();
        cfg.providers = vec![entry("mimo-flash")];

        normalize_legacy_mimo_custom_providers(&mut cfg);

        let provider = &cfg.providers[0];
        assert_eq!(provider.models, vec!["mimo-v2.5".to_owned()]);
        assert_eq!(provider.default, "mimo-v2.5");
        assert_eq!(provider.context_window, MIMO_FLASH_CONTEXT_WINDOW);
    }

    #[test]
    fn a_curated_entry_keeps_every_choice_it_made() {
        let mut cfg = Config::builtin_defaults();
        let mut curated = entry("mimo");
        curated.kind = "openai".to_owned();
        curated.base_url = "https://relay.example/v1".to_owned();
        curated.api_key_env = "RELAY_KEY".to_owned();
        curated.models = vec!["mimo-v2.5-pro".to_owned()];
        curated.context_window = 32_768;
        curated.price = Some(crate::provider::Pricing {
            input: 1.0,
            output: 2.0,
            currency: "USD".to_owned(),
            ..crate::provider::Pricing::default()
        });
        cfg.providers = vec![curated];

        let notes = normalize_legacy_mimo_custom_providers(&mut cfg);

        assert!(notes.is_empty(), "no fill on a curated entry: {notes:?}");
        let provider = &cfg.providers[0];
        assert_eq!(provider.base_url, "https://relay.example/v1");
        assert_eq!(provider.api_key_env, "RELAY_KEY");
        assert_eq!(provider.models, vec!["mimo-v2.5-pro".to_owned()]);
        assert_eq!(provider.context_window, 32_768);
        assert_eq!(
            provider.price.as_ref().map(|price| price.currency.as_str()),
            Some("USD")
        );
    }

    #[test]
    fn xiaomi_mimo_is_renamed_and_the_default_model_follows() {
        let mut cfg = Config::builtin_defaults();
        cfg.providers = vec![entry("xiaomi_mimo")];
        cfg.default_model = "xiaomi_mimo/mimo-v2.5".to_owned();

        let notes = normalize_legacy_mimo_custom_providers(&mut cfg);

        assert_eq!(cfg.providers[0].name, "mimo");
        assert_eq!(cfg.default_model, "mimo/mimo-v2.5");
        assert!(
            notes.iter().any(|note| note.contains("xiaomi_mimo")),
            "the rename is reported: {notes:?}"
        );
    }

    #[test]
    fn a_second_provider_named_mimo_blocks_the_rename_instead_of_collapsing() {
        let mut cfg = Config::builtin_defaults();
        cfg.providers = vec![entry("mimo"), entry("xiaomi-mimo")];

        normalize_legacy_mimo_custom_providers(&mut cfg);

        assert_eq!(cfg.providers[0].name, "mimo");
        assert_eq!(cfg.providers[1].name, "xiaomi-mimo");
    }

    #[test]
    fn the_model_backfill_names_the_legacy_entries_and_never_overwrites() {
        let mut cfg = Config::builtin_defaults();
        let mut probed = entry("deepseek-pro");
        probed.model = "deepseek-v4-pro".to_owned();
        cfg.providers = vec![entry("deepseek-flash"), probed, entry("unrelated")];

        let notes = normalize_legacy_provider_models(&mut cfg);

        assert_eq!(cfg.providers[0].model, DEEPSEEK_FLASH_MODEL);
        assert_eq!(cfg.providers[1].model, "deepseek-v4-pro");
        assert!(cfg.providers[2].model.is_empty());
        assert_eq!(notes.len(), 1, "only the empty one is filled: {notes:?}");
    }

    #[test]
    fn the_two_normalizers_are_idempotent() {
        let mut cfg = Config::builtin_defaults();
        cfg.providers = vec![entry("mimo")];
        normalize_legacy_mimo_custom_providers(&mut cfg);
        let after_first = cfg.clone();

        assert!(normalize_legacy_mimo_custom_providers(&mut cfg).is_empty());
        assert!(normalize_legacy_provider_models(&mut cfg).is_empty());
        assert_eq!(cfg, after_first);
    }
}
