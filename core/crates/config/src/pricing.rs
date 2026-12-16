//! Config versioning and the official-default price refresh (§10.28,
//! `pricing.go`). The rates live in `reasonix_contract::pricing` and none of
//! them is restated here.
//!
//! The startup chain is deliberately not a `Load` step: it runs once at startup
//! so an edit the user made after an upgrade is never rewritten by it.

use std::collections::BTreeMap;
use std::io;
use std::path::Path;

use reasonix_contract::pricing::amount::{
    BILLING_MODE_SUBSCRIPTION_EQUIVALENT, currency_symbol, normalize_currency,
};
use reasonix_contract::pricing::rates::{
    BILLING_MODE_PAYG, OFFICIAL_RATES, RateCard, current_rate,
    default_currency as vendor_default_currency, is_official_card, rate_model_for,
    superseded_rates,
};

use crate::model::Config;
use crate::provider::{Pricing, ProviderEntry, official_provider_kind};
use crate::roots::RootEnv;

/// The newest upgrade this build applies.
pub const DEEPSEEK_PRICING_RESET_CONFIG_VERSION: i64 = 3;
pub const WINDOWS_BASH_SANDBOX_DEFAULT_CONFIG_VERSION: i64 = 4;
pub const RETIRED_AUTO_PLAN_CONFIG_VERSION: i64 = 5;
pub const BILLING_SPLIT_CONFIG_VERSION: i64 = 6;
pub const LAST_UPGRADE_CONFIG_VERSION: i64 = BILLING_SPLIT_CONFIG_VERSION;

/// The two names DeepSeek prices today. A retired name bills at the flash rate
/// and is priced by the entry that still lists it, never seeded as a choice.
pub const DEEPSEEK_FLASH_MODEL: &str = "deepseek-flash";
pub const DEEPSEEK_PRO_MODEL: &str = "deepseek-v4-pro";

const DEEPSEEK_BALANCE_URL: &str = "https://api.deepseek.com/user/balance";
const DEEPSEEK_CONTEXT_WINDOW: i64 = 1_000_000;

/// Why a startup upgrade could not run. A refusal never leaves a half-applied
/// version marker behind: the ladder only advances over bytes it did write.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum UpgradeError {
    /// The file could not be read.
    #[error("read config {path:?}: {message}")]
    Read { path: String, message: String },
    /// The file does not parse, so its version is not knowable.
    #[error("config {path:?}: {message}")]
    Decode { path: String, message: String },
    /// The edit lock could not be taken, so another writer is in the file.
    #[error("lock config edits: {message}")]
    Lock { message: String },
    /// The provider-key ledger could not be read or written.
    #[error("provider key ledger: {message}")]
    ProviderKeys { message: String },
    /// The upgraded document could not be written.
    #[error("save config {path:?}: {message}")]
    Save { path: String, message: String },
    /// The posture release step failed.
    #[error("release desktop posture: {message}")]
    Posture { message: String },
}

/// CNY and USD are the two official DeepSeek tables; every other spelling
/// answers nothing, which is how a display currency stays out of a list price.
pub fn normalize_deep_seek_pricing_currency(currency: &str) -> &'static str {
    match currency.trim().to_uppercase().as_str() {
        "CNY" | "RMB" | "CNH" | "¥" | "￥" => "CNY",
        "USD" | "$" | "US$" => "USD",
        _ => "",
    }
}

/// The four numbers a stored price is recognised by. Two prices that differ in
/// any of them are different prices, and only the first is ours to refresh.
pub fn same_pricing(a: Option<&Pricing>, b: Option<&Pricing>) -> bool {
    let (Some(a), Some(b)) = (a, b) else {
        return false;
    };
    a.cache_hit == b.cache_hit
        && a.input == b.input
        && a.output == b.output
        && a.currency == b.currency
}

/// A rate card as it lands on a provider entry: the numbers, and the currency in
/// the display symbol the reference writes.
fn pricing_from_rate_card(card: &reasonix_contract::pricing::rates::RateCard) -> Pricing {
    Pricing {
        cache_hit: card.cache_hit,
        input: card.input,
        output: card.output,
        currency: currency_symbol(card.currency),
        ..Pricing::default()
    }
}

fn official_vendor_price(vendor: &str, currency: &str, model: &str) -> Option<Pricing> {
    current_rate(vendor, model, currency)
        .as_ref()
        .map(pricing_from_rate_card)
}

/// A vendor's current rate for each model it prices. The retired names are
/// priced too but not listed here: a new entry seeded with one would be
/// offering a model nobody should pick.
fn official_vendor_prices(
    vendor: &str,
    currency: &str,
    models: &[&str],
) -> BTreeMap<String, Pricing> {
    let mut prices = BTreeMap::new();
    for model in models {
        let model = model.trim();
        if let Some(rate) = official_vendor_price(vendor, currency, model) {
            prices.insert(model.to_owned(), rate);
        }
    }
    prices
}

/// The vendor's current list prices for the models an import has to seed: the
/// v1-era line left its custom MiMo entries unpriced, and a legacy entry that
/// never declared a rate is meant to bill at the vendor's own table
/// (load.go:1054 `applyLegacyMimoCatalog` fills `mimoDomesticPrices`).
pub(crate) fn official_vendor_prices_for(
    vendor: &str,
    currency: &str,
    models: &[&str],
) -> BTreeMap<String, Pricing> {
    official_vendor_prices(vendor, currency, models)
}

/// The official regional table a currency selects. Anything but a CNY spelling
/// reads the USD table.
pub fn deep_seek_official_prices_for_currency(currency: &str) -> BTreeMap<String, Pricing> {
    let currency = if normalize_deep_seek_pricing_currency(currency) == "CNY" {
        "CNY"
    } else {
        "USD"
    };
    official_vendor_prices(
        "deepseek",
        currency,
        &[DEEPSEEK_FLASH_MODEL, DEEPSEEK_PRO_MODEL],
    )
}

/// The rate one name bills at, from the regional table the currency selects.
fn deep_seek_official_price_for_model(currency: &str, model: &str) -> Option<Pricing> {
    let table = deep_seek_official_prices_for_currency(currency);
    table.get(&rate_model_for("deepseek", model)).cloned()
}

/// Whether `price` is one of this project's built-in defaults for a vendor's
/// model — the current rate or one it has superseded.
pub fn is_known_official_pricing(vendor: &str, model: &str, price: Option<&Pricing>) -> bool {
    let model = model.trim();
    let Some(held) = price else {
        return false;
    };
    if model.is_empty() {
        return false;
    }
    let current = official_vendor_price(vendor, &held.currency, model);
    if same_pricing(price, current.as_ref()) {
        return true;
    }
    superseded_official_refresh(vendor, model, price).is_some()
}

/// The current rate for a stored price this project shipped before, in that
/// price's own currency. The currency comes from the price rather than from the
/// entry: an entry that never declared one falls back to the vendor's default,
/// and a rate quoted in the other one would go unrecognised and never be updated.
fn superseded_official_refresh(
    vendor: &str,
    model: &str,
    price: Option<&Pricing>,
) -> Option<Pricing> {
    let price = price?;
    for card in superseded_rates(vendor, model, &price.currency) {
        if same_pricing(Some(price), Some(&pricing_from_rate_card(&card))) {
            return official_vendor_price(vendor, &price.currency, model);
        }
    }
    None
}

impl Config {
    /// Which official DeepSeek table new default fills read from: the first
    /// frozen currency any official entry carries, else USD. Existing providers
    /// keep their own `billing_currency` and are not read here.
    pub fn deep_seek_official_pricing_currency(&self) -> String {
        for entry in &self.providers {
            if official_provider_kind(entry) != "deepseek" {
                continue;
            }
            let currency = entry.provider_billing_currency();
            if !currency.is_empty() {
                return currency;
            }
        }
        "USD".to_owned()
    }

    fn deep_seek_official_prices(&self) -> BTreeMap<String, Pricing> {
        deep_seek_official_prices_for_currency(&self.deep_seek_official_pricing_currency())
    }

    /// The region the list prices are written in, for the call sites that still
    /// express it as a language.
    pub fn deep_seek_official_pricing_language(&self) -> &'static str {
        if self.deep_seek_official_pricing_currency() == "CNY" {
            "zh"
        } else {
            "en"
        }
    }

    /// Refreshes built-in/official vendor prices that still match a known
    /// official default in each provider's frozen billing currency. Custom user
    /// prices and display-currency switches never rewrite a list price.
    pub fn apply_official_default_pricing(&mut self) {
        apply_official_default_pricing_with_override(self, false);
    }

    /// The user's pinned display currency: `""` is auto, and the pre-v6
    /// `[desktop]` spelling still answers until it is rewritten (billing.go
    /// `DisplayCurrencyPref`).
    pub fn display_currency_pref(&self) -> String {
        let pinned = normalize_display_currency(&self.billing.display_currency);
        if !pinned.is_empty() {
            return pinned;
        }
        self.desktop.currency().to_owned()
    }

    /// The stored prices a pinned display currency cannot convert: auto asks for
    /// nothing, a card already in that currency asks for nothing, and an endpoint
    /// that is not a vendor's own has no table to measure a card against.
    ///
    /// Enumerates the chat-model list, not the raw one (Go `ChatModelList`): a
    /// specialised model never appears in the surface that reads this, so its
    /// card is not a finding the user can be shown or asked to fix.
    pub fn unconverted_prices(&self) -> Vec<UnconvertedPrice> {
        let display = self.display_currency_pref();
        if display.is_empty() {
            return Vec::new();
        }
        let mut out = Vec::new();
        for entry in &self.providers {
            let vendor = official_provider_kind(entry);
            if vendor.is_empty() {
                continue;
            }
            for model in entry.chat_model_list() {
                let Some(price) = entry.price_for_model(&model) else {
                    continue;
                };
                let currency = normalize_currency(&price.currency);
                if currency == display {
                    continue;
                }
                let card = RateCard {
                    cache_hit: price.cache_hit,
                    input: price.input,
                    output: price.output,
                    currency: rate_book_currency(&currency),
                };
                if is_official_card(&vendor, &model, &card) {
                    continue;
                }
                out.push(UnconvertedPrice {
                    provider: entry.name.clone(),
                    model: model.trim().to_owned(),
                    currency,
                });
            }
        }
        out
    }
}

fn apply_official_default_pricing_with_override(c: &mut Config, override_persisted: bool) {
    for entry in &mut c.providers {
        let vendor = official_provider_kind(entry);
        if vendor.is_empty() {
            continue;
        }
        let currency = match entry.provider_billing_currency() {
            stated if !stated.is_empty() => stated,
            _ => vendor_default_currency(&vendor),
        };
        let recognized = is_known_official_pricing(&vendor, &entry.model, entry.price.as_ref())
            && currency_allowed_by_persistence(entry, &currency, override_persisted);
        if recognized {
            let current = official_vendor_price(&vendor, &currency, &entry.model);
            let refreshed =
                superseded_official_refresh(&vendor, &entry.model, entry.price.as_ref());
            entry.price =
                if same_pricing(entry.price.as_ref(), current.as_ref()) || override_persisted {
                    current
                } else {
                    refreshed
                };
        }
        for model in entry.prices.keys().cloned().collect::<Vec<String>>() {
            let held = entry.prices.get(&model).cloned();
            if !is_known_official_pricing(&vendor, &model, held.as_ref())
                || !currency_allowed_by_persistence(entry, &currency, override_persisted)
            {
                continue;
            }
            let current = official_vendor_price(&vendor, &currency, &model);
            let refreshed = superseded_official_refresh(&vendor, &model, held.as_ref());
            let next = if same_pricing(held.as_ref(), current.as_ref()) || override_persisted {
                current
            } else {
                refreshed
            };
            match next {
                Some(price) => {
                    entry.prices.insert(model, price);
                }
                None => {
                    entry.prices.remove(&model);
                }
            }
        }
        if entry.billing_currency.trim().is_empty() {
            entry.billing_currency = currency;
        }
    }
}

/// An explicit currency choice may replace a regional table with the selected
/// one; an auto locale may not.
fn currency_allowed_by_persistence(
    entry: &ProviderEntry,
    currency: &str,
    override_persisted: bool,
) -> bool {
    override_persisted
        || entry.persisted_official_currency.is_empty()
        || entry.persisted_official_currency == currency
}

/// Whether an entry is the template this build ships, rather than a file a
/// person edited. Three fields, all of them structural.
pub fn is_standard_deep_seek_provider_template(entry: &ProviderEntry) -> bool {
    if official_provider_kind(entry) != "deepseek" {
        return false;
    }
    entry.api_key_env.trim() == "DEEPSEEK_API_KEY"
        && entry.balance_url.trim() == DEEPSEEK_BALANCE_URL
        && entry.context_window == DEEPSEEK_CONTEXT_WINDOW
}

/// Records which recognized regional prices came from the file. Auto locale
/// refreshes preserve those values, while an explicit currency choice can still
/// replace them with the selected table.
pub fn mark_persisted_deep_seek_official_pricing(c: &mut Config) {
    for entry in &mut c.providers {
        if official_provider_kind(entry) != "deepseek" {
            continue;
        }
        entry.persisted_official_currency = complete_deep_seek_official_pricing_currency(entry);
        if c.config_version >= LAST_UPGRADE_CONFIG_VERSION
            && is_standard_deep_seek_provider_template(entry)
        {
            entry.persisted_official_currency = String::new();
        }
    }
}

/// The one regional currency every recognized price on this entry is written
/// in, or "" when the entry is not uniformly one of ours.
fn complete_deep_seek_official_pricing_currency(entry: &ProviderEntry) -> String {
    let models = entry.model_list();
    if models.len() == 1
        && let Some(price) = entry.price.as_ref()
        && is_known_official_pricing("deepseek", &models[0], Some(price))
    {
        return normalize_deep_seek_pricing_currency(&price.currency).to_owned();
    }
    if models.is_empty() || entry.price.is_some() {
        return String::new();
    }
    let mut currency = String::new();
    for model in &models {
        let Some(price) = entry.prices.get(model.trim()) else {
            return String::new();
        };
        if !is_known_official_pricing("deepseek", model, Some(price)) {
            return String::new();
        }
        let next = normalize_deep_seek_pricing_currency(&price.currency);
        if next.is_empty() {
            return String::new();
        }
        if currency.is_empty() {
            currency = next.to_owned();
        } else if currency != next {
            return String::new();
        }
    }
    currency
}

/// The v3 gate: a pre-reset config holds this project's own old numbers, so the
/// official table is written back over them.
pub fn reset_official_provider_pricing_defaults(c: &mut Config) {
    let defaults = c.deep_seek_official_prices();
    for entry in &mut c.providers {
        if official_provider_kind(entry) == "deepseek" {
            reset_deep_seek_official_pricing(entry, &defaults);
        }
    }
}

fn reset_deep_seek_official_pricing(
    entry: &mut ProviderEntry,
    defaults: &BTreeMap<String, Pricing>,
) {
    entry.price = None;
    let model = entry.model.trim().to_owned();
    if !model.is_empty()
        && entry.models.is_empty()
        && let Some(price) = defaults.get(&model)
    {
        entry.price = Some(price.clone());
        entry.prices = BTreeMap::new();
        return;
    }
    for (model, price) in defaults {
        if entry.has_model(model) {
            entry.prices.insert(model.clone(), price.clone());
        }
    }
}

/// The in-memory price table speaks ISO codes. A file may carry the displayed
/// symbol (the renderer writes `¥`), and a v1-era file may carry `RMB`, so a
/// read folds both back to `CNY`; the writer renders the symbol again. Without
/// this fold, an import written out and read back changes its currency spelling
/// while meaning the same money.
pub fn normalize_provider_price_currencies(c: &mut Config) {
    for entry in &mut c.providers {
        if let Some(price) = entry.price.as_mut() {
            let code = normalize_currency(&price.currency);
            if !code.is_empty() {
                price.currency = code;
            }
        }
        for price in entry.prices.values_mut() {
            let code = normalize_currency(&price.currency);
            if !code.is_empty() {
                price.currency = code;
            }
        }
    }
}

/// The v6 freeze: every entry states the currency its list prices are in, and
/// the mode it is billed under, so a later display switch cannot move them.
pub fn freeze_provider_billing_currencies(c: &mut Config) {
    for entry in &mut c.providers {
        if !entry.billing_currency.trim().is_empty() {
            entry.billing_currency = normalize_currency(&entry.billing_currency);
        } else {
            let frozen = entry.provider_billing_currency();
            if !frozen.is_empty() {
                entry.billing_currency = frozen;
            } else if official_provider_kind(entry) == "deepseek" {
                entry.billing_currency = "USD".to_owned();
            }
        }
        // The mode is recorded even when the currency was already frozen: a
        // rendered file that wrote only its currency must read back with the
        // mode it bills under, or a re-import would not be idempotent.
        if entry.billing_mode.trim().is_empty() {
            entry.billing_mode = if is_mimo_token_plan_provider(entry) {
                BILLING_MODE_SUBSCRIPTION_EQUIVALENT.to_owned()
            } else {
                BILLING_MODE_PAYG.to_owned()
            };
        }
    }
}

/// The Token Plan is the one MiMo connection not billed per call, and it names
/// itself in either the entry name or the preset it came from.
fn is_mimo_token_plan_provider(entry: &ProviderEntry) -> bool {
    entry.name.to_lowercase().contains("token-plan")
        || entry.preset_id.to_lowercase().contains("token-plan")
}

/// [billing].display_currency owns the choice; the legacy desktop field is only
/// where a pre-v6 file kept it.
pub fn migrate_billing_display_currency(c: &mut Config) {
    if !c.billing.display_currency.trim().is_empty() {
        c.billing.display_currency = normalize_display_currency(&c.billing.display_currency);
        return;
    }
    let legacy = c.desktop.currency();
    if !legacy.is_empty() {
        c.billing.display_currency = legacy.to_owned();
    }
}

/// The display currency the settings sheet offers: auto, CNY, or USD.
pub fn normalize_display_currency(currency: &str) -> String {
    match currency.trim().to_uppercase().as_str() {
        "" | "AUTO" => String::new(),
        "CNY" | "RMB" | "CNH" => "CNY".to_owned(),
        "USD" => "USD".to_owned(),
        _ => String::new(),
    }
}

/// A model of a vendor's own endpoint whose stored price cannot be shown in the
/// pinned currency: another currency, and not a rate this project shipped, so
/// the vendor's table has no peer for it (`unconverted_prices.go`).
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize)]
pub struct UnconvertedPrice {
    /// The provider name exactly as the file configures it.
    pub provider: String,
    /// The model, trimmed.
    pub model: String,
    /// The stored card's currency, normalized.
    pub currency: String,
}

/// The rate book's own spelling of a normalized currency. `RateCard` carries a
/// `'static` code, so the spelling is read off the rows rather than restated
/// here; one the book never quotes matches no row, exactly as in the reference.
fn rate_book_currency(currency: &str) -> &'static str {
    OFFICIAL_RATES
        .iter()
        .map(|row| row.currency)
        .find(|spelling| normalize_currency(spelling) == currency)
        .unwrap_or("")
}

/// The v5 gate: automatic planning is retired, and the file stops claiming it.
/// Returns whether the file said anything the retired behaviour needed.
pub fn normalize_retired_auto_plan(c: &mut Config) -> bool {
    let plan = c.agent.auto_plan.trim();
    let changed = (!plan.is_empty() && !plan.eq_ignore_ascii_case("off"))
        || !c.agent.auto_plan_classifier.trim().is_empty();
    c.agent.auto_plan = "off".to_owned();
    c.agent.auto_plan_classifier = String::new();
    changed
}

/// The v4 gate is a Windows one: the old template shipped an enforcement the
/// platform has no primitive for.
pub fn should_mark_windows_bash_sandbox_default_upgrade(from_version: i64, goos: &str) -> bool {
    goos == "windows" && from_version < WINDOWS_BASH_SANDBOX_DEFAULT_CONFIG_VERSION
}

/// Marked even when the user was already on off, so a later manual enforce
/// choice is not treated as the old template default.
pub fn reset_windows_bash_sandbox_default_on_upgrade(c: &mut Config) {
    if c.sandbox.bash.trim() != "enforce" {
        return;
    }
    c.sandbox.bash = "off".to_owned();
}

/// Fills the list price for every model an official entry lists, from the
/// entry's own list rather than the table's: a retired name is priced too.
pub fn backfill_deep_seek_official_prices(c: &mut Config) {
    for entry in &mut c.providers {
        if official_provider_kind(entry) != "deepseek" {
            continue;
        }
        backfill_deep_seek_official_endpoint_defaults(entry);
        let mut currency = entry.provider_billing_currency();
        if currency.is_empty() {
            currency = entry.persisted_official_currency.clone();
        }
        if currency.is_empty() {
            currency = "USD".to_owned();
        }
        if entry.price.is_some() {
            continue;
        }
        for model in entry.model_list() {
            let price = deep_seek_official_price_for_model(&currency, &model);
            if let Some(price) = price.filter(|_| !entry.prices.contains_key(&model)) {
                entry.prices.insert(model, price);
            }
        }
    }
}

/// An official endpoint's own defaults, so a file written before it published
/// them still reads the balance and the window.
fn backfill_deep_seek_official_endpoint_defaults(entry: &mut ProviderEntry) {
    if entry.balance_url.trim().is_empty() {
        entry.balance_url = DEEPSEEK_BALANCE_URL.to_owned();
    }
    if entry.context_window <= 0 {
        entry.context_window = DEEPSEEK_CONTEXT_WINDOW;
    }
}

/// The version ladder, applied to a config read from `path`.
///
/// Every gate below the running total is applied, because an old file may have
/// skipped several of them at once.
pub fn apply_versioned_gates(c: &mut Config, from: i64) {
    if from < DEEPSEEK_PRICING_RESET_CONFIG_VERSION {
        reset_official_provider_pricing_defaults(c);
    }
    if should_mark_windows_bash_sandbox_default_upgrade(from, std::env::consts::OS) {
        reset_windows_bash_sandbox_default_on_upgrade(c);
    }
    if from < RETIRED_AUTO_PLAN_CONFIG_VERSION {
        normalize_retired_auto_plan(c);
    }
    if from < BILLING_SPLIT_CONFIG_VERSION {
        migrate_billing_display_currency(c);
        freeze_provider_billing_currencies(c);
    }
    c.config_version = LAST_UPGRADE_CONFIG_VERSION;
}

/// Reads, upgrades and writes one user config through the edit-load chain
/// (`applyVersionedUpgrades`, pricing.go:272-292): `LoadForEdit`, the gates,
/// the version marker, `SaveTo`.
pub fn apply_versioned_upgrades(
    binding: &RootEnv,
    path: &Path,
    from: i64,
) -> Result<bool, UpgradeError> {
    if from >= LAST_UPGRADE_CONFIG_VERSION {
        return Ok(false);
    }
    let mut config = Config::load_for_edit(path);
    if let Some(unparsed) = config.unparsed() {
        // A file that does not parse is never rewritten by an upgrade; the
        // snapshot in memory stays a snapshot (LoadForEdit + SaveTo refuses).
        return Err(UpgradeError::Decode {
            path: path.to_string_lossy().into_owned(),
            message: unparsed.to_string(),
        });
    }
    apply_versioned_gates(&mut config, from);
    config.config_version = LAST_UPGRADE_CONFIG_VERSION;
    config
        .save_to_in(binding, path)
        .map_err(|error| UpgradeError::Save {
            path: path.to_string_lossy().into_owned(),
            message: error.to_string(),
        })?;
    Ok(true)
}

/// One-time startup migrations, run from the desktop and CLI startup paths and
/// deliberately not from every `Load`, so user edits made after an upgrade are
/// preserved.
///
/// The order is the reference's: stat, lock, re-stat in case a first startup won
/// the race, decode the header, apply the ladder, release the shipped desktop
/// posture, reconcile the provider-key ledger.
pub fn apply_user_config_upgrades_on_startup(
    binding: &RootEnv,
    path: &Path,
) -> Result<bool, UpgradeError> {
    if path.to_string_lossy().trim().is_empty() {
        return Ok(false);
    }
    if !config_exists(path)? {
        return Ok(false);
    }
    let _locks = lock_config_edit(binding, path)?;
    if !config_exists(path)? {
        return Ok(false);
    }
    let header = decode_config(path, &read_config_text(path)?)?;
    let upgraded = apply_versioned_upgrades(binding, path, header.config_version)?;
    let released = crate::posture::release_shipped_desktop_posture(path).map_err(|error| {
        UpgradeError::Posture {
            message: error.to_string(),
        }
    })?;
    let declared =
        crate::provider_kept_keys::reconcile_provider_keys(binding, path).map_err(|error| {
            UpgradeError::ProviderKeys {
                message: error.to_string(),
            }
        })?;
    Ok(upgraded || released || declared)
}

/// statConfigPath: an absent file is an answer, not an error.
fn config_exists(path: &Path) -> Result<bool, UpgradeError> {
    match std::fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(UpgradeError::Read {
            path: path.to_string_lossy().into_owned(),
            message: error.to_string(),
        }),
    }
}

fn read_config_text(path: &Path) -> Result<String, UpgradeError> {
    reasonix_core::fileencoding::read_file_utf8(path)
        .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
        .map_err(|error| UpgradeError::Read {
            path: path.to_string_lossy().into_owned(),
            message: error.to_string(),
        })
}

fn decode_config(path: &Path, body: &str) -> Result<Config, UpgradeError> {
    toml::from_str::<Config>(body).map_err(|error| UpgradeError::Decode {
        path: path.to_string_lossy().into_owned(),
        message: error.to_string(),
    })
}

/// Takes the file's edit lock for as long as the chain runs, inside an isolated
/// home when the binding pins one (`configEditLockRegistryDirFor`).
fn lock_config_edit(
    binding: &RootEnv,
    path: &Path,
) -> Result<crate::edit_lock::ConfigEditLocks, UpgradeError> {
    use crate::edit_lock::{
        CONFIG_EDIT_LOCK_TIMEOUT, config_edit_lock_identity, config_edit_lock_registry_dir,
        current_uid, lock_config_files_edits,
    };
    use crate::roots::RootId;
    let lock_error = |error: crate::edit_lock::EditLockError| UpgradeError::Lock {
        message: error.to_string(),
    };
    let uid = current_uid().map(|value| value.to_string());
    let home = binding.dir(RootId::Home);
    let isolated = binding.pinned_home_dir();
    let identity = config_edit_lock_identity(uid.as_deref(), None, Some(&path_text(&home)))
        .map_err(lock_error)?;
    let registry = config_edit_lock_registry_dir(
        &identity,
        Some(&home),
        (!isolated.as_os_str().is_empty()).then_some(isolated.as_path()),
        path,
    )
    .map_err(lock_error)?;
    lock_config_files_edits(
        &[path.to_path_buf()],
        &registry,
        CONFIG_EDIT_LOCK_TIMEOUT,
        current_uid(),
    )
    .map_err(lock_error)
}

fn path_text(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::provider::official_provider_host;
    use std::path::PathBuf;

    fn official_deepseek(models: &[&str]) -> ProviderEntry {
        ProviderEntry {
            name: "deepseek".to_owned(),
            base_url: "https://api.deepseek.com".to_owned(),
            model: models.first().copied().unwrap_or_default().to_owned(),
            models: models.iter().map(|model| (*model).to_owned()).collect(),
            api_key_env: "DEEPSEEK_API_KEY".to_owned(),
            balance_url: DEEPSEEK_BALANCE_URL.to_owned(),
            context_window: DEEPSEEK_CONTEXT_WINDOW,
            ..ProviderEntry::default()
        }
    }

    fn scratch(name: &str) -> PathBuf {
        let base = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../../target/test-tmp/upgrades")
            .join(name);
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).expect("create scratch dir");
        base
    }

    /// A binding pinned to a scratch home, so the edit lock stays inside it.
    fn binding(home: &Path) -> RootEnv {
        let mut vars = BTreeMap::new();
        vars.insert("REASONIX_RS_HOME".to_owned(), path_text(home));
        RootEnv {
            env: crate::paths::DirEnv::with_vars(vars, home.to_path_buf()),
            stated_home: home.to_path_buf(),
            configured: Vec::new(),
        }
    }

    fn config_in(dir: &Path, body: &str) -> PathBuf {
        let path = dir.join("config.toml");
        std::fs::write(&path, body).expect("write fixture");
        path
    }

    #[test]
    fn the_version_ladder_is_the_reference_s() {
        assert_eq!(DEEPSEEK_PRICING_RESET_CONFIG_VERSION, 3);
        assert_eq!(WINDOWS_BASH_SANDBOX_DEFAULT_CONFIG_VERSION, 4);
        assert_eq!(RETIRED_AUTO_PLAN_CONFIG_VERSION, 5);
        assert_eq!(BILLING_SPLIT_CONFIG_VERSION, 6);
        assert_eq!(LAST_UPGRADE_CONFIG_VERSION, 6);
        assert_eq!(crate::model::FRESH_CONFIG_VERSION, 12);
    }

    #[test]
    fn the_pricing_currency_folds_the_spellings_and_rejects_the_rest() {
        for raw in ["cny", " RMB ", "CNH", "¥", "￥"] {
            assert_eq!(normalize_deep_seek_pricing_currency(raw), "CNY", "{raw}");
        }
        for raw in ["USD", "$", "us$"] {
            assert_eq!(normalize_deep_seek_pricing_currency(raw), "USD", "{raw}");
        }
        assert_eq!(normalize_deep_seek_pricing_currency("EUR"), "");
        assert_eq!(normalize_deep_seek_pricing_currency(""), "");
    }

    #[test]
    fn same_pricing_needs_all_four_numbers() {
        let one = Pricing {
            cache_hit: 0.003,
            input: 0.15,
            output: 0.6,
            currency: "$".to_owned(),
            ..Pricing::default()
        };
        assert!(same_pricing(Some(&one), Some(&one.clone())));
        assert!(!same_pricing(Some(&one), None));
        assert!(!same_pricing(None, Some(&one)));
        let moved_currency = Pricing {
            currency: "USD".to_owned(),
            ..one.clone()
        };
        assert!(!same_pricing(Some(&one), Some(&moved_currency)));
        let moved_output = Pricing {
            output: 1.2,
            ..one.clone()
        };
        assert!(!same_pricing(Some(&one), Some(&moved_output)));
    }

    #[test]
    fn the_price_carries_the_display_symbol_of_its_table() {
        let prices = deep_seek_official_prices_for_currency("CNY");
        assert_eq!(prices[DEEPSEEK_FLASH_MODEL].currency, "¥");
        let prices = deep_seek_official_prices_for_currency("USD");
        assert_eq!(prices[DEEPSEEK_FLASH_MODEL].currency, "$");
        assert_eq!(
            prices[DEEPSEEK_FLASH_MODEL],
            Pricing {
                cache_hit: 0.003,
                input: 0.15,
                output: 0.6,
                currency: "$".to_owned(),
                ..Pricing::default()
            }
        );
    }

    #[test]
    fn a_display_currency_switch_never_rewrites_a_list_price() {
        let mut config = Config::default();
        config.billing.display_currency = "USD".to_owned();
        let mut entry = official_deepseek(&["deepseek-flash"]);
        entry.billing_currency = "CNY".to_owned();
        entry.price = deep_seek_official_price_for_model("CNY", "deepseek-flash");
        let frozen = entry.price.clone();
        config.providers = vec![entry];
        config.apply_official_default_pricing();
        assert_eq!(config.providers[0].price, frozen);
        assert_eq!(config.providers[0].billing_currency, "CNY");
    }

    #[test]
    fn only_a_price_still_matching_an_official_default_refreshes() {
        let mut config = Config::default();
        let mut custom = official_deepseek(&["deepseek-flash"]);
        custom.price = Some(Pricing {
            cache_hit: 0.01,
            input: 0.5,
            output: 1.0,
            currency: "$".to_owned(),
            ..Pricing::default()
        });
        let kept = custom.price.clone();
        // The first generation this project shipped for flash in USD.
        let mut stale = official_deepseek(&["deepseek-v4-pro"]);
        stale.name = "deepseek-pro".to_owned();
        stale.price = Some(Pricing {
            cache_hit: 0.003625,
            input: 0.435,
            output: 0.87,
            currency: "$".to_owned(),
            ..Pricing::default()
        });
        config.providers = vec![custom, stale];
        config.apply_official_default_pricing();
        assert_eq!(
            config.providers[0].price, kept,
            "a chosen price is not ours"
        );
        let refreshed = config.providers[1].price.clone().expect("refreshed");
        assert_eq!(refreshed.input, 0.66, "the current pro rate");
        assert_eq!(refreshed.currency, "$");
    }

    #[test]
    fn a_known_price_is_the_current_rate_or_one_we_superseded() {
        let current = deep_seek_official_price_for_model("USD", "deepseek-flash");
        assert!(is_known_official_pricing(
            "deepseek",
            "deepseek-flash",
            current.as_ref()
        ));
        let shipped = Pricing {
            cache_hit: 0.0028,
            input: 0.14,
            output: 0.28,
            currency: "$".to_owned(),
            ..Pricing::default()
        };
        assert!(is_known_official_pricing(
            "deepseek",
            "deepseek-flash",
            Some(&shipped)
        ));
        let chosen = Pricing {
            input: 0.13,
            ..shipped.clone()
        };
        assert!(!is_known_official_pricing(
            "deepseek",
            "deepseek-flash",
            Some(&chosen)
        ));
        assert!(!is_known_official_pricing("deepseek", "", current.as_ref()));
        assert!(!is_known_official_pricing(
            "mimo",
            "mimo-v2.5",
            current.as_ref()
        ));
    }

    #[test]
    fn the_standard_template_is_named_by_three_fields() {
        let entry = official_deepseek(&["deepseek-flash"]);
        assert!(is_standard_deep_seek_provider_template(&entry));
        let relay = ProviderEntry {
            base_url: "https://relay.example.com/v1".to_owned(),
            ..entry.clone()
        };
        assert!(!is_standard_deep_seek_provider_template(&relay));
        let narrower = ProviderEntry {
            context_window: 128_000,
            ..entry.clone()
        };
        assert!(!is_standard_deep_seek_provider_template(&narrower));
        let renamed = ProviderEntry {
            api_key_env: "MY_KEY".to_owned(),
            ..entry.clone()
        };
        assert!(!is_standard_deep_seek_provider_template(&renamed));
    }

    #[test]
    fn backfill_prices_every_model_the_entry_lists_including_retired_names() {
        let mut config = Config::default();
        let mut entry = official_deepseek(&["deepseek-v4-flash"]);
        entry.balance_url = String::new();
        entry.context_window = 0;
        config.providers = vec![entry];
        backfill_deep_seek_official_prices(&mut config);
        let entry = &config.providers[0];
        assert_eq!(
            entry.prices.keys().collect::<Vec<_>>(),
            vec!["deepseek-v4-flash"],
            "the entry's own list, not the table's"
        );
        assert_eq!(
            entry.prices["deepseek-v4-flash"],
            deep_seek_official_price_for_model("USD", "deepseek-v4-flash").expect("flash rate")
        );
        assert_eq!(entry.balance_url, DEEPSEEK_BALANCE_URL);
        assert_eq!(entry.context_window, DEEPSEEK_CONTEXT_WINDOW);
    }

    #[test]
    fn backfill_leaves_a_stated_price_and_a_held_row_alone() {
        let mut config = Config::default();
        let mut entry = official_deepseek(&["deepseek-flash", "deepseek-v4-pro"]);
        entry.price = Some(Pricing {
            input: 9.0,
            ..Pricing::default()
        });
        let mut listed = official_deepseek(&["deepseek-flash"]);
        listed.name = "listed".to_owned();
        listed.prices.insert(
            "deepseek-flash".to_owned(),
            Pricing {
                input: 7.0,
                ..Pricing::default()
            },
        );
        config.providers = vec![entry, listed];
        backfill_deep_seek_official_prices(&mut config);
        assert!(
            config.providers[0].prices.is_empty(),
            "a stated price is the answer"
        );
        assert_eq!(config.providers[1].prices["deepseek-flash"].input, 7.0);
    }

    #[test]
    fn the_frozen_currency_wins_over_the_persisted_one_then_usd() {
        let mut config = Config::default();
        let mut entry = official_deepseek(&["deepseek-flash"]);
        entry.persisted_official_currency = "CNY".to_owned();
        config.providers = vec![entry];
        backfill_deep_seek_official_prices(&mut config);
        assert_eq!(
            config.providers[0].prices["deepseek-flash"],
            deep_seek_official_price_for_model("CNY", "deepseek-flash").expect("cny rate")
        );

        let mut config = Config::default();
        let mut entry = official_deepseek(&["deepseek-flash"]);
        entry.billing_currency = "CNY".to_owned();
        entry.persisted_official_currency = "USD".to_owned();
        config.providers = vec![entry];
        backfill_deep_seek_official_prices(&mut config);
        assert_eq!(
            config.providers[0].prices["deepseek-flash"].currency, "¥",
            "the entry's frozen currency outranks the persisted one"
        );
    }

    #[test]
    fn the_persisted_mark_reads_the_table_only_while_the_file_predates_the_ladder() {
        let mut config = Config::default();
        let mut entry = official_deepseek(&["deepseek-flash"]);
        entry.price = deep_seek_official_price_for_model("CNY", "deepseek-flash");
        entry.billing_currency = String::new();
        config.providers = vec![entry];
        config.config_version = LAST_UPGRADE_CONFIG_VERSION;
        mark_persisted_deep_seek_official_pricing(&mut config);
        assert_eq!(
            config.providers[0].persisted_official_currency, "",
            "a current standard template is ours to move"
        );

        config.config_version = LAST_UPGRADE_CONFIG_VERSION - 1;
        mark_persisted_deep_seek_official_pricing(&mut config);
        assert_eq!(config.providers[0].persisted_official_currency, "CNY");

        config.providers[0].api_key_env = "OTHER_KEY".to_owned();
        mark_persisted_deep_seek_official_pricing(&mut config);
        assert_eq!(
            config.providers[0].persisted_official_currency, "CNY",
            "an edited entry keeps the currency its file said"
        );
    }

    #[test]
    fn the_pricing_language_follows_the_frozen_table() {
        let mut config = Config::default();
        let mut entry = official_deepseek(&["deepseek-flash"]);
        entry.billing_currency = "CNY".to_owned();
        config.providers = vec![entry];
        assert_eq!(config.deep_seek_official_pricing_language(), "zh");

        config.providers[0].billing_currency = "USD".to_owned();
        assert_eq!(config.deep_seek_official_pricing_language(), "en");
        config.providers.clear();
        assert_eq!(config.deep_seek_official_pricing_currency(), "USD");
    }

    #[test]
    fn the_v5_gate_retires_whatever_auto_plan_said() {
        let mut config = Config {
            ..Config::default()
        };
        config.agent.auto_plan = "auto".to_owned();
        config.agent.auto_plan_classifier = "small".to_owned();
        assert!(normalize_retired_auto_plan(&mut config));
        assert_eq!(config.agent.auto_plan, "off");
        assert_eq!(config.agent.auto_plan_classifier, "");

        let mut quiet = Config::default();
        assert!(
            !normalize_retired_auto_plan(&mut quiet),
            "a file already saying off changed nothing"
        );
        assert_eq!(quiet.agent.auto_plan, "off");
    }

    #[test]
    fn the_v4_gate_is_a_windows_one_and_marks_off_too() {
        assert!(should_mark_windows_bash_sandbox_default_upgrade(
            3, "windows"
        ));
        assert!(!should_mark_windows_bash_sandbox_default_upgrade(
            4, "windows"
        ));
        assert!(!should_mark_windows_bash_sandbox_default_upgrade(
            3, "linux"
        ));

        let mut enforce = Config::default();
        enforce.sandbox.bash = " enforce ".to_owned();
        reset_windows_bash_sandbox_default_on_upgrade(&mut enforce);
        assert_eq!(enforce.sandbox.bash, "off");

        let mut already_off = Config::default();
        already_off.sandbox.bash = "off".to_owned();
        reset_windows_bash_sandbox_default_on_upgrade(&mut already_off);
        assert_eq!(
            already_off.sandbox.bash, "off",
            "the gate never rewrites a value"
        );
    }

    #[test]
    fn the_v6_gate_moves_the_legacy_desktop_currency_into_billing() {
        let mut config = Config::default();
        config.desktop.currency = "rmb".to_owned();
        migrate_billing_display_currency(&mut config);
        assert_eq!(config.billing.display_currency, "CNY");

        let mut stated = Config::default();
        stated.billing.display_currency = "￥".to_owned();
        migrate_billing_display_currency(&mut stated);
        assert_eq!(
            stated.billing.display_currency, "",
            "a display currency outside the three spellings is not a choice"
        );
        assert_eq!(normalize_display_currency("EURO"), "");
        assert_eq!(normalize_display_currency("auto"), "");
    }

    #[test]
    fn the_v6_gate_freezes_what_a_display_switch_cannot_move() {
        let mut config = Config::default();
        let mut priced = official_deepseek(&["deepseek-flash"]);
        priced.price = deep_seek_official_price_for_model("CNY", "deepseek-flash");
        let token_plan = ProviderEntry {
            name: "mimo-token-plan".to_owned(),
            base_url: "https://token-plan-cn.xiaomimimo.com/v1".to_owned(),
            ..ProviderEntry::default()
        };
        let mut stated = ProviderEntry {
            name: "relay".to_owned(),
            base_url: "https://relay.example.com/v1".to_owned(),
            billing_currency: " euro ".to_owned(),
            billing_mode: "token_plan".to_owned(),
            ..ProviderEntry::default()
        };
        stated.billing_currency = "euro".to_owned();
        config.providers = vec![priced, token_plan, stated];
        freeze_provider_billing_currencies(&mut config);
        assert_eq!(config.providers[0].billing_currency, "CNY");
        assert_eq!(config.providers[0].billing_mode, BILLING_MODE_PAYG);
        assert_eq!(
            config.providers[1].billing_mode,
            BILLING_MODE_SUBSCRIPTION_EQUIVALENT
        );
        assert_eq!(config.providers[2].billing_currency, "EUR");
        assert_eq!(config.providers[2].billing_mode, "token_plan");
    }

    #[test]
    fn the_ladder_below_the_current_version_is_an_untouched_answer() {
        let dir = scratch("already-current");
        let path = config_in(
            &dir,
            "config_version = 6\ndefault_model = \"deepseek-flash\"\n",
        );
        let home = binding(&dir);
        assert!(!apply_versioned_upgrades(&home, &path, 6).expect("no upgrade"));
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "config_version = 6\ndefault_model = \"deepseek-flash\"\n"
        );
    }

    #[test]
    fn an_upgrade_writes_only_the_keys_the_ladder_changed() {
        let dir = scratch("scalar-write");
        let body = concat!(
            "# a person's comment survives the ladder\n",
            "config_version = 4\n",
            "default_model = \"gateway/kept\"\n",
            "future_key = \"untouched\"\n",
            "\n",
            "[agent]\n",
            "auto_plan = \"auto\"\n",
            "auto_plan_classifier = \"small\"\n",
            "max_steps = 40\n",
            "\n",
            "[desktop]\n",
            "currency = \"cny\"\n",
            "\n",
            "[[providers]]\n",
            "name = \"gateway\"\n",
            "base_url = \"https://gateway.example.com/v1\"\n",
            "billing_currency = \"USD\"\n",
            "billing_mode = \"payg\"\n",
        );
        let path = config_in(&dir, body);
        let home = binding(&dir);
        assert!(apply_versioned_upgrades(&home, &path, 4).expect("upgrade"));
        let after = std::fs::read_to_string(&path).unwrap();
        assert!(after.contains("config_version = 6\n"));
        // The v5 renderer drops both retired keys rather than writing the
        // default, so an older binary also reads the manual-only default.
        assert!(!after.contains("auto_plan"));
        assert!(!after.contains("auto_plan_classifier"));
        // The v6 gate's display currency is a normalized view of the raw
        // `[desktop] currency`, which the patched save leaves in place.
        // Everything this build has no reason to touch keeps its bytes.
        assert!(after.contains("default_model = \"gateway/kept\""));
        assert!(after.contains("future_key = \"untouched\""));
        assert!(after.contains("# a person's comment survives the ladder"));
        // Retired step limits are stripped from a user save rather than carried
        // as a setting nothing honours (preserve.go retiredUserConfigKeys).
        assert!(
            !after.contains("max_steps"),
            "retired step limit kept:\n{after}"
        );
        assert!(after.contains("currency = \"cny\""));
        assert!(after.contains("base_url = \"https://gateway.example.com/v1\""));
    }

    #[test]
    fn a_provider_rewrite_persists_the_defaults_under_the_version_marker() {
        // from < 3 resets the official DeepSeek table onto the entry. The version
        // marker may only advance because the patched save carried the prices into
        // the file (CONFIG-030's patch-then-verify), not just into memory.
        let dir = scratch("provider-write");
        let body = concat!(
            "config_version = 2\n",
            "\n",
            "[[providers]]\n",
            "name = \"deepseek\"\n",
            "base_url = \"https://api.deepseek.com\"\n",
            "model = \"deepseek-flash\"\n",
            "balance_format = \"deepseek\"\n",
        );
        let path = config_in(&dir, body);
        let home = binding(&dir);
        assert!(apply_versioned_upgrades(&home, &path, 2).expect("upgrade"));
        let after = std::fs::read_to_string(&path).unwrap();
        assert!(after.contains("config_version = 6\n"));
        assert!(
            after.contains("price = {"),
            "the reset price must reach the file, got:\n{after}"
        );
        assert!(after.contains("balance_format = \"deepseek\""));
        // The marker now stops a second run from resetting a price the person
        // edited afterwards.
        assert!(!apply_versioned_upgrades(&home, &path, 6).expect("already current"));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), after);
    }

    #[test]
    fn the_startup_ladder_advances_every_version_below_six_and_stops() {
        for from in 0..6 {
            let dir = scratch(&format!("ladder-{from}"));
            let body = format!(
                "config_version = {from}\n\
                 [desktop]\n\
                 currency = \"cny\"\n\
                 [[providers]]\n\
                 name = \"deepseek\"\n\
                 base_url = \"https://api.deepseek.com\"\n\
                 model = \"deepseek-flash\"\n"
            );
            let path = config_in(&dir, &body);
            let home = binding(&dir);
            assert!(
                apply_user_config_upgrades_on_startup(&home, &path).expect("ladder"),
                "version {from} must advance"
            );
            let after = std::fs::read_to_string(&path).unwrap();
            assert!(
                after.contains("config_version = 6\n"),
                "version {from} did not reach the top:\n{after}"
            );
            if from < DEEPSEEK_PRICING_RESET_CONFIG_VERSION {
                assert!(
                    after.contains("price = {"),
                    "the v3 price reset was not persisted for version {from}:\n{after}"
                );
            }
            // The ladder is one-shot: the marker stops a second run.
            assert!(
                !apply_user_config_upgrades_on_startup(&home, &path).expect("second run"),
                "version {from} ran the ladder twice"
            );
            assert_eq!(std::fs::read_to_string(&path).unwrap(), after);
        }
    }

    #[test]
    fn the_startup_ladder_writes_the_retired_auto_plan_default_once() {
        let dir = scratch("ladder-auto-plan");
        let body =
            "config_version = 4\n[agent]\nauto_plan = \"auto\"\nauto_plan_classifier = \"small\"\n";
        let path = config_in(&dir, body);
        let home = binding(&dir);
        assert!(apply_user_config_upgrades_on_startup(&home, &path).expect("ladder"));
        let after = std::fs::read_to_string(&path).unwrap();
        assert!(after.contains("config_version = 6\n"));
        assert!(!after.contains("auto_plan"), "{after}");
    }
    #[test]
    fn the_startup_chain_answers_nothing_for_a_file_that_is_not_there() {
        let dir = scratch("startup-absent");
        let home = binding(&dir);
        assert!(!apply_user_config_upgrades_on_startup(&home, Path::new("   ")).expect("blank"));
        let absent = dir.join("nothing.toml");
        assert!(!apply_user_config_upgrades_on_startup(&home, &absent).expect("absent"));
        assert!(!absent.exists());
    }

    #[test]
    fn the_startup_chain_upgrades_once_and_releases_the_posture() {
        let dir = scratch("startup-chain");
        let body = concat!(
            "config_version = 5\n",
            "\n",
            "[desktop]\n",
            "default_tool_approval_mode = \"auto\"\n",
            "\n",
            "[[providers]]\n",
            "name = \"gateway\"\n",
            "base_url = \"https://gateway.example.com/v1\"\n",
            "billing_currency = \"USD\"\n",
            "billing_mode = \"payg\"\n",
        );
        let path = config_in(&dir, body);
        let home = binding(&dir);
        assert!(apply_user_config_upgrades_on_startup(&home, &path).expect("chain"));
        let after = std::fs::read_to_string(&path).unwrap();
        assert!(after.contains("config_version = 6\n"));
        assert!(!after.contains("default_tool_approval_mode"));
        assert!(crate::posture::desktop_posture_released(&path));

        // Startup a second time: the ladder is past, the marker is set, and the
        // user's own edit after it is theirs.
        std::fs::write(&path, format!("{after}\n[agent]\nmax_steps = 12\n")).expect("user edit");
        assert!(!apply_user_config_upgrades_on_startup(&home, &path).expect("second chain"));
        let kept = std::fs::read_to_string(&path).unwrap();
        assert!(kept.contains("max_steps = 12"));
        assert!(kept.contains("config_version = 6"));
    }

    #[test]
    fn the_startup_chain_refuses_a_file_it_cannot_read() {
        let dir = scratch("startup-malformed");
        let path = config_in(&dir, "config_version = \"five\"\n");
        let home = binding(&dir);
        assert!(matches!(
            apply_user_config_upgrades_on_startup(&home, &path),
            Err(UpgradeError::Decode { .. })
        ));
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "config_version = \"five\"\n"
        );
    }

    #[test]
    fn a_relay_never_reads_as_the_vendor_it_relay_for() {
        let entry = ProviderEntry {
            base_url: "https://api.deepseek.com.evil.example/v1".to_owned(),
            ..ProviderEntry::default()
        };
        assert_eq!(
            official_provider_host(&entry.base_url),
            "api.deepseek.com.evil.example"
        );
        assert_eq!(official_provider_kind(&entry), "");
    }
}
