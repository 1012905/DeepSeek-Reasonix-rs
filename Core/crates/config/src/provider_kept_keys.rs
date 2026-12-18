//! The provider-entry keys the 1.x line does not know, kept beside the user
//! config (`internal/contract/config/provider_kept_keys.go`).
//!
//! The 1.x line rewrites the shared file whole from the keys it knows, so a key
//! such as `balance_format` or a price's `source_url` is gone after its next
//! save. This record puts it back while what the key describes is unchanged:
//! the wallet address, or the price. It does not record `config_version`.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::provider::{Pricing, ProviderEntry};
use crate::roots::RootEnv;

/// The general record.
const PROVIDER_KEYS_FILE: &str = "provider-keys.json";
/// The record the balance format kept alone, read once when the general record
/// does not exist yet, and left as it is.
const LEGACY_BALANCE_FORMATS_FILE: &str = "balance-formats.json";

#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
pub struct BalanceKey {
    pub url: String,
    pub format: String,
}

#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
pub struct PriceSourceKey {
    pub guard: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub source_url: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub checked: String,
}

#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProviderKeys {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub balance: Option<BalanceKey>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub billing_mode: String,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub prices: BTreeMap<String, PriceSourceKey>,
}

#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProviderKeyLedger {
    pub providers: BTreeMap<String, ProviderKeys>,
}

impl ProviderKeyLedger {
    fn entry(&mut self, name: &str) -> &mut ProviderKeys {
        self.providers.entry(name.to_owned()).or_default()
    }
}

/// Why the ledger could not be read or written.
#[derive(Debug, thiserror::Error)]
pub enum ProviderKeysError {
    #[error("read provider key ledger: {message}")]
    Read { message: String },
    #[error("write provider key ledger: {message}")]
    Write { message: String },
    #[error("save config {path:?}: {message}")]
    Save { path: String, message: String },
}

/// Reads the record and whether any record existed, the general one or the
/// balance format's own. A record that does not parse counts as existed and
/// empty, so a damaged record is replaced rather than trusted.
pub fn read_provider_key_ledger(dir: &Path) -> (ProviderKeyLedger, bool) {
    let general = dir.join(PROVIDER_KEYS_FILE);
    if let Ok(data) = std::fs::read(&general) {
        return match serde_json::from_slice::<ProviderKeyLedger>(&data) {
            Ok(ledger) => (ledger, true),
            Err(_) => (ProviderKeyLedger::default(), true),
        };
    }
    let legacy = dir.join(LEGACY_BALANCE_FORMATS_FILE);
    let Ok(data) = std::fs::read(&legacy) else {
        return (ProviderKeyLedger::default(), false);
    };
    let mut ledger = ProviderKeyLedger::default();
    if let Ok(old) = serde_json::from_slice::<LegacyBalanceFormats>(&data) {
        for (name, record) in old.entries {
            ledger.providers.insert(
                name,
                ProviderKeys {
                    balance: Some(record),
                    ..ProviderKeys::default()
                },
            );
        }
    }
    (ledger, true)
}

#[derive(Debug, Default, Deserialize)]
struct LegacyBalanceFormats {
    #[serde(default)]
    entries: BTreeMap<String, BalanceKey>,
}

/// Writes the record, dropping entries that describe nothing. A person who
/// removed a key goes through `forget_provider_keys`, so a removal is not undone.
pub fn write_provider_key_ledger(
    dir: &Path,
    mut ledger: ProviderKeyLedger,
) -> Result<(), ProviderKeysError> {
    ledger.providers.retain(|_, keys| {
        keys.balance.is_some() || !keys.billing_mode.is_empty() || !keys.prices.is_empty()
    });
    let mut data = serde_json::to_vec(&ledger).map_err(|error| ProviderKeysError::Write {
        message: error.to_string(),
    })?;
    data.push(b'\n');
    reasonix_core::fileutil::atomic_write_file(&dir.join(PROVIDER_KEYS_FILE), &data, 0o600).map_err(
        |error| ProviderKeysError::Write {
            message: error.to_string(),
        },
    )
}

/// An entry whose wallet address is not a vendor's own host, the only kind
/// that needs a declared format.
fn relay_balance_entry(entry: &ProviderEntry) -> bool {
    !entry.balance_url.trim().is_empty()
        && crate::wallet_format::implied(&entry.balance_url).is_empty()
}

/// What a price's source describes. A price changed by hand has a different
/// guard, so it does not inherit the source of the one it replaced.
fn price_guard(model: &str, price: &Pricing) -> String {
    format!(
        "{model}|{}|{}|{}|{}",
        price.input, price.output, price.cache_hit, price.currency
    )
}

/// The mode an entry states, empty for the default (`payg`), which needs no
/// record.
fn stated_billing_mode(entry: &ProviderEntry) -> String {
    let mode = entry.billing_mode.trim();
    if mode.is_empty() || mode == "payg" {
        return String::new();
    }
    mode.to_owned()
}

/// Keeps these keys across a rewrite by the 1.x line. The first run declares
/// `deepseek` where a relay names no balance format, which is how such an address
/// was always read; later runs put back what the file lost while what it describes
/// is unchanged. A removal on purpose goes through `forget_provider_keys`.
pub fn reconcile_provider_keys(binding: &RootEnv, path: &Path) -> Result<bool, ProviderKeysError> {
    let dir = path.parent().map(Path::to_path_buf).unwrap_or_default();
    let (mut ledger, existed) = read_provider_key_ledger(&dir);
    let mut config = crate::model::Config::load_for_edit(path);
    if let Some(unparsed) = config.unparsed() {
        return Err(ProviderKeysError::Save {
            path: path.to_string_lossy().into_owned(),
            message: format!("loaded from an unparsed file: {unparsed}"),
        });
    }
    let stating = providers_stating_billing_mode(path);
    let mut changed = false;
    for entry in &mut config.providers {
        let name = entry.name.clone();
        let stated = stating.get(&name).copied().unwrap_or(false);
        let keys = ledger.entry(&name);
        changed = reconcile_balance(entry, keys, existed) || changed;
        changed = reconcile_billing(entry, keys, stated) || changed;
        changed = reconcile_price_sources(entry, keys) || changed;
    }
    if changed {
        config
            .save_to_in(binding, path)
            .map_err(|error| ProviderKeysError::Save {
                path: path.to_string_lossy().into_owned(),
                message: error.to_string(),
            })?;
    }
    write_provider_key_ledger(&dir, ledger)?;
    Ok(changed)
}

fn reconcile_balance(entry: &mut ProviderEntry, keys: &mut ProviderKeys, existed: bool) -> bool {
    if !relay_balance_entry(entry) {
        return false;
    }
    let url = entry.balance_url.trim().to_owned();
    if !entry.balance_format.trim().is_empty() {
        keys.balance = Some(BalanceKey {
            url,
            format: entry.balance_format.clone(),
        });
        return false;
    }
    if let Some(balance) = keys.balance.as_ref()
        && balance.url == url
        && crate::wallet_format::valid(&balance.format)
    {
        entry.balance_format = balance.format.clone();
        return true;
    }
    if !existed {
        entry.balance_format = "deepseek".to_owned();
        keys.balance = Some(BalanceKey {
            url,
            format: entry.balance_format.clone(),
        });
        return true;
    }
    false
}

/// Puts back a mode the file lost. A load fills the default in, so "lost" is
/// read from the file itself: the entry states no `billing_mode` there.
fn reconcile_billing(entry: &mut ProviderEntry, keys: &mut ProviderKeys, stated: bool) -> bool {
    if stated {
        keys.billing_mode = stated_billing_mode(entry);
        return false;
    }
    if !keys.billing_mode.is_empty() {
        entry.billing_mode = keys.billing_mode.clone();
        return true;
    }
    false
}

/// Lists the entries whose `billing_mode` is written in the file, as opposed
/// to defaulted by the load.
fn providers_stating_billing_mode(path: &Path) -> BTreeMap<String, bool> {
    let mut out = BTreeMap::new();
    let Ok(text) = std::fs::read_to_string(path) else {
        return out;
    };
    let Ok(value) = text.parse::<toml::Value>() else {
        return out;
    };
    let Some(providers) = value.get("providers").and_then(toml::Value::as_array) else {
        return out;
    };
    for provider in providers {
        let Some(table) = provider.as_table() else {
            continue;
        };
        let Some(name) = table.get("name").and_then(toml::Value::as_str) else {
            continue;
        };
        let states = table
            .get("billing_mode")
            .and_then(toml::Value::as_str)
            .is_some_and(|mode| !mode.trim().is_empty());
        out.insert(name.to_owned(), states);
    }
    out
}

fn reconcile_price_sources(entry: &mut ProviderEntry, keys: &mut ProviderKeys) -> bool {
    let mut changed = false;
    for (model, price) in &mut entry.prices {
        let guard = price_guard(model, price);
        if !price.source_url.is_empty() || !price.checked.is_empty() {
            keys.prices.insert(
                model.clone(),
                PriceSourceKey {
                    guard,
                    source_url: price.source_url.clone(),
                    checked: price.checked.clone(),
                },
            );
            continue;
        }
        if let Some(record) = keys.prices.get(model)
            && record.guard == guard
        {
            price.source_url = record.source_url.clone();
            price.checked = record.checked.clone();
            changed = true;
        }
    }
    changed
}

/// Drops the record of an entry, so a person who removed a key or the whole
/// connection is not given it back at the next start.
pub fn forget_provider_keys(path: &Path, provider: &str) -> Result<(), ProviderKeysError> {
    let dir = path.parent().map(Path::to_path_buf).unwrap_or_default();
    let (mut ledger, _) = read_provider_key_ledger(&dir);
    if ledger.providers.remove(provider).is_none() {
        return Ok(());
    }
    write_provider_key_ledger(&dir, ledger)
}

/// Records what an editor save left on an entry, nothing for a key the person
/// cleared, so a removal is not undone.
pub fn note_provider_keys(path: &Path, entry: &ProviderEntry) -> Result<(), ProviderKeysError> {
    let dir = path.parent().map(Path::to_path_buf).unwrap_or_default();
    let (mut ledger, _) = read_provider_key_ledger(&dir);
    ledger.providers.remove(&entry.name);
    let mut keys = ProviderKeys::default();
    if relay_balance_entry(entry) && !entry.balance_format.trim().is_empty() {
        keys.balance = Some(BalanceKey {
            url: entry.balance_url.trim().to_owned(),
            format: entry.balance_format.clone(),
        });
    }
    keys.billing_mode = stated_billing_mode(entry);
    for (model, price) in &entry.prices {
        if !price.source_url.is_empty() || !price.checked.is_empty() {
            keys.prices.insert(
                model.clone(),
                PriceSourceKey {
                    guard: price_guard(model, price),
                    source_url: price.source_url.clone(),
                    checked: price.checked.clone(),
                },
            );
        }
    }
    ledger.providers.insert(entry.name.clone(), keys);
    write_provider_key_ledger(&dir, ledger)
}

/// The ledger's directory for a config path, exposed so a caller can hold the
/// same lock before reconciling.
pub fn ledger_dir(path: &Path) -> PathBuf {
    path.parent().map(Path::to_path_buf).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::paths::DirEnv;

    fn binding(home: &Path) -> RootEnv {
        let mut vars = BTreeMap::new();
        #[cfg(windows)]
        {
            vars.insert(
                "USERPROFILE".to_owned(),
                home.to_string_lossy().into_owned(),
            );
            vars.insert(
                "APPDATA".to_owned(),
                home.join("config").to_string_lossy().into_owned(),
            );
        }
        #[cfg(not(windows))]
        {
            vars.insert("HOME".to_owned(), home.to_string_lossy().into_owned());
            vars.insert(
                "XDG_CONFIG_HOME".to_owned(),
                home.join("config").to_string_lossy().into_owned(),
            );
        }
        RootEnv {
            env: DirEnv::with_vars(vars, home.to_path_buf()),
            stated_home: PathBuf::new(),
            configured: Vec::new(),
        }
    }

    fn fixture(dir: &Path, body: &str) -> PathBuf {
        let path = dir.join("config.toml");
        std::fs::write(&path, body).expect("write fixture");
        path
    }

    fn ledger_at(dir: &Path) -> ProviderKeyLedger {
        read_provider_key_ledger(dir).0
    }

    const RELAY: &str = concat!(
        "config_version = 12\n",
        "\n",
        "[[providers]]\n",
        "name = \"relay\"\n",
        "base_url = \"https://relay.example/v1\"\n",
    );

    #[test]
    fn a_relay_address_declares_deepseek_once_and_the_ledger_puts_it_back() {
        let dir = tempfile::tempdir().expect("temp dir");
        let home = binding(dir.path());
        let path = fixture(
            dir.path(),
            &format!(
                "{RELAY}balance_url = \"{BALANCE}\"\n",
                BALANCE = "https://relay.example/balance"
            ),
        );

        assert!(reconcile_provider_keys(&home, &path).expect("first run"));
        let after = std::fs::read_to_string(&path).unwrap();
        assert!(after.contains("balance_format = \"deepseek\""));
        let ledger = ledger_at(dir.path());
        assert_eq!(
            ledger.providers["relay"].balance,
            Some(BalanceKey {
                url: "https://relay.example/balance".to_owned(),
                format: "deepseek".to_owned(),
            })
        );

        // A 1.x save rewrites the file from the keys it knows and drops the one
        // it does not.
        std::fs::write(
            &path,
            format!("{RELAY}balance_url = \"https://relay.example/balance\"\n"),
        )
        .unwrap();
        assert!(reconcile_provider_keys(&home, &path).expect("restore"));
        assert!(
            std::fs::read_to_string(&path)
                .unwrap()
                .contains("balance_format = \"deepseek\"")
        );

        // A different address must not inherit the old declaration.
        std::fs::write(
            &path,
            format!("{RELAY}balance_url = \"https://other.example/balance\"\n"),
        )
        .unwrap();
        assert!(!reconcile_provider_keys(&home, &path).expect("changed address"));
        assert!(
            !std::fs::read_to_string(&path)
                .unwrap()
                .contains("balance_format")
        );
    }

    #[test]
    fn a_lost_billing_mode_and_price_source_come_back_only_while_the_price_is_unchanged() {
        let dir = tempfile::tempdir().expect("temp dir");
        let home = binding(dir.path());
        let path = fixture(
            dir.path(),
            &format!(
                "{RELAY}billing_mode = \"subscription_equivalent\"\n\
                 prices = {{ m = {{ input = 1, output = 2, cache_hit = 0.5, currency = \"CNY\", source_url = \"https://vendor.example/pricing\", checked = \"2026-01-01\" }} }}\n"
            ),
        );
        // The first run only records what is stated; the file needs no rewrite.
        assert!(!reconcile_provider_keys(&home, &path).expect("declare"));
        let ledger = ledger_at(dir.path());
        assert_eq!(
            ledger.providers["relay"].billing_mode,
            "subscription_equivalent"
        );
        assert_eq!(
            ledger.providers["relay"].prices["m"],
            PriceSourceKey {
                guard: "m|1|2|0.5|CNY".to_owned(),
                source_url: "https://vendor.example/pricing".to_owned(),
                checked: "2026-01-01".to_owned(),
            }
        );

        // The 1.x save keeps the price numbers but not the source.
        std::fs::write(
            &path,
            format!(
                "{RELAY}prices = {{ m = {{ input = 1, output = 2, cache_hit = 0.5, currency = \"CNY\" }} }}\n"
            ),
        )
        .unwrap();
        assert!(reconcile_provider_keys(&home, &path).expect("restore"));
        let after = std::fs::read_to_string(&path).unwrap();
        assert!(after.contains("billing_mode = \"subscription_equivalent\""));
        assert!(after.contains("source_url = \"https://vendor.example/pricing\""));
        assert!(after.contains("checked = \"2026-01-01\""));

        // A hand-edited price has a different guard and does not inherit the
        // source of the price it replaced. The mode stays stated, so only the
        // price rule is under test here.
        std::fs::write(
            &path,
            format!(
                "{RELAY}billing_mode = \"subscription_equivalent\"\n\
                 prices = {{ m = {{ input = 9, output = 2, cache_hit = 0.5, currency = \"CNY\" }} }}\n"
            ),
        )
        .unwrap();
        assert!(!reconcile_provider_keys(&home, &path).expect("changed price"));
        assert!(
            !std::fs::read_to_string(&path)
                .unwrap()
                .contains("source_url")
        );
    }

    #[test]
    fn a_file_that_states_its_billing_mode_records_it_without_a_rewrite() {
        let dir = tempfile::tempdir().expect("temp dir");
        let home = binding(dir.path());
        let path = fixture(
            dir.path(),
            &format!("{RELAY}billing_mode = \"subscription_equivalent\"\n"),
        );
        assert!(!reconcile_provider_keys(&home, &path).expect("nothing to restore"));
        assert_eq!(
            ledger_at(dir.path()).providers["relay"].billing_mode,
            "subscription_equivalent"
        );
    }

    #[test]
    fn the_legacy_balance_record_is_read_once_and_left_alone() {
        let dir = tempfile::tempdir().expect("temp dir");
        std::fs::write(
            dir.path().join("balance-formats.json"),
            r#"{"entries":{"relay":{"url":"https://relay.example/balance","format":"moonshot"}}}"#,
        )
        .unwrap();
        let (ledger, existed) = read_provider_key_ledger(dir.path());
        assert!(existed);
        assert_eq!(
            ledger.providers["relay"].balance,
            Some(BalanceKey {
                url: "https://relay.example/balance".to_owned(),
                format: "moonshot".to_owned(),
            })
        );
        assert!(!dir.path().join(PROVIDER_KEYS_FILE).exists());
    }

    #[test]
    fn a_damaged_ledger_is_replaced_rather_than_trusted() {
        let dir = tempfile::tempdir().expect("temp dir");
        std::fs::write(dir.path().join(PROVIDER_KEYS_FILE), "{ not json").unwrap();
        let (ledger, existed) = read_provider_key_ledger(dir.path());
        assert!(existed);
        assert!(ledger.providers.is_empty());
    }

    #[test]
    fn forgetting_and_noting_an_entry_are_the_editor_s_removal_and_replacement() {
        let dir = tempfile::tempdir().expect("temp dir");
        let mut entry = ProviderEntry {
            name: "relay".to_owned(),
            balance_url: "https://relay.example/balance".to_owned(),
            balance_format: "deepseek".to_owned(),
            billing_mode: "subscription_equivalent".to_owned(),
            ..ProviderEntry::default()
        };
        note_provider_keys(&dir.path().join("config.toml"), &entry).expect("note");
        assert!(ledger_at(dir.path()).providers.contains_key("relay"));
        forget_provider_keys(&dir.path().join("config.toml"), "relay").expect("forget");
        assert!(!ledger_at(dir.path()).providers.contains_key("relay"));

        // A cleared key is not recorded, so a removal is not undone.
        entry.balance_format.clear();
        entry.billing_mode.clear();
        note_provider_keys(&dir.path().join("config.toml"), &entry).expect("note cleared");
        assert!(!ledger_at(dir.path()).providers.contains_key("relay"));
    }
}
