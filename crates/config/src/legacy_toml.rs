//! The v1-era TOML import: one legacy `config.toml` read into the current
//! model (migrate.go `migrateLegacyTOMLIfNeeded` / `mergeFile`, §10.27).
//!
//! The two shapes this import must read are the v0.x JSON (`~/.reasonix/
//! config.json`) and the v1-era TOML. The TOML is the *same* file this build
//! keeps, written by an older line: its declared keys decode through the usual
//! layer delta, the two array sections are taken wholesale (an array-of-tables
//! replaces, never appends), and the normalizers the old line relied on run
//! once more so the destination holds the normalized state rather than a
//! byte-for-byte copy of an older schema.
//!
//! Fields this build does not model are dropped — the renderer would drop them
//! anyway — but never silently: every one becomes a note on the import, because
//! a user whose gateway used a key this build does not know has to learn that
//! before the first request, not from a 400 later.

use std::path::Path;

use reasonix_core::fileencoding::read_file_utf8;

use crate::delta::LayerDelta;
use crate::edit_load::bring_config_forward;
use crate::merge::{DeclaredLists, EntrySource};
use crate::migration::MigrationError;
use crate::model::{Config, FRESH_CONFIG_VERSION};

/// One legacy TOML read into the current model, with the notes the import
/// carries into the boot notice.
#[derive(Debug, Clone, PartialEq)]
pub struct LegacyTomlImport {
    pub config: Config,
    /// Fields that were dropped, and fills the import could not leave implicit.
    pub warnings: Vec<String>,
}

/// Reads one v1-era TOML file. A malformed document is `Parse`; a file that
/// declares a schema version newer than this build is `UnknownVersion` — data a
/// newer line wrote is never imported into an older model.
pub fn read_legacy_toml(path: &Path) -> Result<LegacyTomlImport, MigrationError> {
    let display = path.to_string_lossy().into_owned();
    let body = read_file_utf8(path).map_err(|error| MigrationError::Parse {
        path: display.clone(),
        message: error.to_string(),
    })?;
    let text = String::from_utf8_lossy(&body).into_owned();
    import_legacy_toml_text(&text, &display)
}

/// The text entry point, so tests (and the `/migrate` rescue) can import a
/// document without a file on disk.
pub fn import_legacy_toml_text(
    text: &str,
    display: &str,
) -> Result<LegacyTomlImport, MigrationError> {
    let mut value: toml::Value = toml::from_str(text).map_err(|error| MigrationError::Parse {
        path: display.to_owned(),
        message: error.to_string(),
    })?;
    let version = legacy_config_version(&value, display)?;
    if !(0..=FRESH_CONFIG_VERSION).contains(&version) {
        return Err(MigrationError::UnknownVersion {
            path: display.to_owned(),
            found: version,
            supported: FRESH_CONFIG_VERSION,
        });
    }
    // A quoted marker validated above is rewritten as the integer the layer
    // decoder expects; the tolerance lives at the edge, not in the schema.
    if let Some(table) = value.as_table_mut()
        && let Some(toml::Value::String(raw)) = table.get("config_version")
        && let Ok(version) = raw.trim().parse::<i64>()
    {
        table.insert("config_version".to_owned(), toml::Value::Integer(version));
    }

    let mut warnings = Vec::new();
    fold_tolerant_aliases(&mut value, &mut warnings);
    warnings.extend(unsupported_field_notes(&value));
    warnings.extend(retired_tier_notes(&value));

    let delta: LayerDelta =
        value
            .try_into()
            .map_err(|error: toml::de::Error| MigrationError::Parse {
                path: display.to_owned(),
                message: error.to_string(),
            })?;
    let declared = DeclaredLists::from_delta(&delta);
    let mut config = Config::builtin_defaults();
    delta.apply(&mut config, false);
    // A single file's array sections replace the accumulated ones
    // (decode.go isolateDecodedProviders + mergeTOMLPlugins): the same call a
    // user-scope load makes, so the imported lists carry the same provenance
    // and command-line normalization a load would give them.
    crate::load::apply_merged_lists(&mut config, &[(EntrySource::User, declared)]);
    config.config_version = FRESH_CONFIG_VERSION;

    // The close-behavior fallback (paths.md §5.1): v1-era files wrote the
    // window behavior under [ui]; the desktop table owns it now, and the ui
    // spelling is retired with the value, because the renderer no longer writes
    // it and a leftover would be lost on the first save anyway.
    if config.desktop.close_behavior.trim().is_empty()
        && !config.ui.close_behavior.trim().is_empty()
    {
        config.desktop.close_behavior = config.desktop_close_behavior().to_owned();
        config.ui.close_behavior.clear();
    }

    // The legacy normalizers the old line ran on every load, so the destination
    // is the normalized state and a later load has nothing left to do.
    bring_config_forward(&mut config);
    // `[billing].display_currency` owns the choice; the pre-v6 `[desktop]`
    // spelling is the only place a v1-era file kept it, and it is not written
    // back, so a fold that left it would be dropped on save.
    if !config.billing.display_currency.is_empty() {
        config.desktop.currency.clear();
    }
    warnings.append(&mut config.load_warnings);
    Ok(LegacyTomlImport { config, warnings })
}

/// The config marker the document carries. An absent marker reads as the
/// oldest line (0); a non-numeric one is malformed, not a version this build
/// could compare.
fn legacy_config_version(value: &toml::Value, display: &str) -> Result<i64, MigrationError> {
    let table = value.as_table().ok_or_else(|| MigrationError::Parse {
        path: display.to_owned(),
        message: "the document is not a TOML table".to_owned(),
    })?;
    match table.get("config_version") {
        None => Ok(0),
        Some(toml::Value::Integer(version)) => Ok(*version),
        // A hand-edited file may quote the number; the reference decoder
        // refuses it, the import tolerates the quotes but not the nonsense.
        Some(toml::Value::String(raw)) => {
            raw.trim()
                .parse::<i64>()
                .map_err(|_| MigrationError::Parse {
                    path: display.to_owned(),
                    message: format!("config_version {raw:?} is not an integer"),
                })
        }
        Some(other) => Err(MigrationError::Parse {
            path: display.to_owned(),
            message: format!("config_version {other} is not an integer"),
        }),
    }
}

/// The tolerant spellings an older line or a hand edit may use, folded onto the
/// canonical key before decoding. A canonical key that is already present wins;
/// the alias is dropped and named in the notes.
const PROVIDER_ALIASES: &[(&str, &str)] = &[
    ("api_base", "base_url"),
    ("chat_base_url", "chat_url"),
    ("key_env", "api_key_env"),
    ("model_list", "models"),
    ("default_model", "default"),
];

const PLUGIN_ALIASES: &[(&str, &str)] = &[
    ("transport", "type"),
    ("disabledTools", "disabled_tools"),
    ("autoStart", "auto_start"),
    ("startupTimeoutSeconds", "startup_timeout_seconds"),
    ("callTimeoutSeconds", "call_timeout_seconds"),
    ("toolTimeoutSeconds", "tool_timeout_seconds"),
];

const NETWORK_ALIASES: &[(&str, &str)] = &[("doh_url", "doh"), ("nameservers", "dns")];

fn fold_tolerant_aliases(value: &mut toml::Value, warnings: &mut Vec<String>) {
    let Some(root) = value.as_table_mut() else {
        return;
    };
    fold_alias_table(root, PROVIDER_ALIASES, "providers", warnings);
    fold_alias_table(root, PLUGIN_ALIASES, "plugins", warnings);
    if let Some(toml::Value::Table(network)) = root.get_mut("network") {
        fold_aliases_in_table(network, NETWORK_ALIASES, "network", None, warnings);
    }
}

fn fold_alias_table(
    root: &mut toml::Table,
    aliases: &[(&str, &str)],
    section: &str,
    warnings: &mut Vec<String>,
) {
    let Some(toml::Value::Array(entries)) = root.get_mut(section) else {
        return;
    };
    for (index, entry) in entries.iter_mut().enumerate() {
        let Some(table) = entry.as_table_mut() else {
            continue;
        };
        let label = table
            .get("name")
            .and_then(|name| name.as_str())
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| index.to_string());
        fold_aliases_in_table(table, aliases, section, Some(&label), warnings);
    }
}

fn fold_aliases_in_table(
    table: &mut toml::Table,
    aliases: &[(&str, &str)],
    section: &str,
    label: Option<&str>,
    warnings: &mut Vec<String>,
) {
    for (alias, canonical) in aliases {
        let Some(old) = table.remove(*alias) else {
            continue;
        };
        if table.contains_key(*canonical) {
            warnings.push(format!(
                "legacy field {}.{alias} duplicates {canonical}; the duplicate was dropped",
                field_path(section, label)
            ));
            continue;
        }
        table.insert((*canonical).to_owned(), old);
    }
}

fn field_path(section: &str, label: Option<&str>) -> String {
    match label {
        Some(label) => format!("{section}[{label}]"),
        None => section.to_owned(),
    }
}

/// Every key this build does not decode, named before it is dropped. The
/// registry in `known_keys` is the one schema spelling, so a key that lands in
/// the model tomorrow stops being reported here the same day.
fn unsupported_field_notes(value: &toml::Value) -> Vec<String> {
    let Some(root) = value.as_table() else {
        return Vec::new();
    };
    let mut notes = Vec::new();
    for key in root.keys() {
        if !crate::known_keys::TOP_LEVEL_KEYS.contains(&key.as_str()) {
            notes.push(format!("unsupported legacy table [{key}] was dropped"));
        }
    }
    if let Some(toml::Value::Array(entries)) = root.get("providers") {
        for (index, entry) in entries.iter().enumerate() {
            let Some(table) = entry.as_table() else {
                continue;
            };
            let label = table
                .get("name")
                .and_then(|name| name.as_str())
                .map(str::trim)
                .filter(|name| !name.is_empty())
                .map(str::to_owned)
                .unwrap_or_else(|| index.to_string());
            let path = format!("providers[{label}]");
            note_unknown_keys(table, crate::known_keys::provider_keys(), &path, &mut notes);
            if let Some(toml::Value::Table(price)) = table.get("price") {
                note_unknown_keys(
                    price,
                    crate::known_keys::pricing_keys(),
                    &format!("{path}.price"),
                    &mut notes,
                );
            }
            if let Some(toml::Value::Table(prices)) = table.get("prices") {
                for (model, price) in prices {
                    if let Some(price) = price.as_table() {
                        note_unknown_keys(
                            price,
                            crate::known_keys::pricing_keys(),
                            &format!("{path}.prices.{model}"),
                            &mut notes,
                        );
                    }
                }
            }
        }
    }
    if let Some(toml::Value::Array(entries)) = root.get("plugins") {
        for (index, entry) in entries.iter().enumerate() {
            let Some(table) = entry.as_table() else {
                continue;
            };
            let label = table
                .get("name")
                .and_then(|name| name.as_str())
                .map(str::trim)
                .filter(|name| !name.is_empty())
                .map(str::to_owned)
                .unwrap_or_else(|| index.to_string());
            note_unknown_keys(
                table,
                crate::known_keys::plugin_keys(),
                &format!("plugins[{label}]"),
                &mut notes,
            );
        }
    }
    if let Some(toml::Value::Table(network)) = root.get("network") {
        note_unknown_keys(
            network,
            crate::known_keys::network_keys(),
            "network",
            &mut notes,
        );
    }
    notes
}

fn note_unknown_keys(table: &toml::Table, known: &[&str], path: &str, notes: &mut Vec<String>) {
    for key in table.keys() {
        if !known.contains(&key.as_str()) {
            notes.push(format!("unsupported legacy field {path}.{key} was dropped"));
        }
    }
}

/// The retired startup tier the old MCP settings page wrote (`tier = "always"`).
/// `bring_config_forward` clears it; the import names the drop first so the
/// user knows the server now starts on demand.
fn retired_tier_notes(value: &toml::Value) -> Vec<String> {
    let mut notes = Vec::new();
    let Some(toml::Value::Array(entries)) = value.get("plugins") else {
        return notes;
    };
    for entry in entries {
        let Some(table) = entry.as_table() else {
            continue;
        };
        let tier = table
            .get("tier")
            .and_then(|tier| tier.as_str())
            .map(str::trim)
            .unwrap_or_default();
        if tier.is_empty() {
            continue;
        }
        let name = table
            .get("name")
            .and_then(|name| name.as_str())
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .unwrap_or("(unnamed)");
        notes.push(format!(
            "dropped the retired startup tier {tier:?} on MCP server {name}"
        ));
    }
    notes
}

#[cfg(test)]
mod tests {
    use super::*;

    fn import(text: &str) -> LegacyTomlImport {
        import_legacy_toml_text(text, "/tmp/legacy/reasonix.toml").expect("legacy document reads")
    }

    #[test]
    fn a_v1_era_document_keeps_its_providers_and_plugins() {
        let imported = import(
            r#"
config_version = 5
default_model = "gw/gpt-5"

[[providers]]
name = "gw"
kind = "openai"
base_url = "https://gw.example/v1"
models = ["gpt-5"]
api_key_env = "GW_KEY"

[[plugins]]
name = "search"
command = "npx search"
tier = "always"
"#,
        );
        assert_eq!(
            imported.config.providers.len(),
            1,
            "the provider survives decode"
        );
        assert_eq!(imported.config.providers[0].name, "gw");
        assert_eq!(
            imported.config.providers[0].models,
            vec!["gpt-5".to_owned()]
        );
        assert_eq!(imported.config.provider_sources.len(), 1);
        assert_eq!(
            imported.config.plugins.len(),
            1,
            "the plugin survives decode"
        );
        assert_eq!(
            imported.config.plugins[0].source,
            crate::plugin::PluginSource::UserConfig
        );
        assert!(imported.config.plugins[0].tier.is_empty());
        assert!(
            imported
                .warnings
                .iter()
                .any(|note| note.contains("retired startup tier \"always\"")),
            "the tier drop is named: {:?}",
            imported.warnings
        );
    }

    #[test]
    fn an_unknown_provider_key_is_named_before_it_is_dropped() {
        let imported = import(
            r#"
[[providers]]
name = "relay"
base_url = "https://relay.example/v1"
chat_endpoint = "https://relay.example/chat"
"#,
        );
        assert!(
            imported
                .warnings
                .iter()
                .any(|note| note.contains("providers[relay].chat_endpoint")),
            "warnings = {:?}",
            imported.warnings
        );
        assert_eq!(imported.config.providers[0].name, "relay");
    }

    #[test]
    fn a_future_config_version_is_refused_as_an_unknown_version() {
        let error = import_legacy_toml_text("config_version = 13\n", "/tmp/next.toml").unwrap_err();
        assert!(
            matches!(error, MigrationError::UnknownVersion { found: 13, .. }),
            "{error:?}"
        );
    }

    #[test]
    fn a_quoted_or_absent_version_still_reads() {
        let imported = import("config_version = \"5\"\nlanguage = \"zh\"\n");
        assert_eq!(imported.config.language, "zh");
        assert_eq!(imported.config.config_version, FRESH_CONFIG_VERSION);
        let absent = import("language = \"en\"\n");
        assert_eq!(absent.config.config_version, FRESH_CONFIG_VERSION);
    }

    #[test]
    fn the_tolerant_alias_folds_onto_the_canonical_provider_field() {
        let imported = import(
            r#"
[[providers]]
name = "relay"
api_base = "https://relay.example/v1"
key_env = "RELAY_KEY"
default_model = "gpt-5"
models = ["gpt-5"]
"#,
        );
        let provider = &imported.config.providers[0];
        assert_eq!(provider.base_url, "https://relay.example/v1");
        assert_eq!(provider.api_key_env, "RELAY_KEY");
        assert_eq!(provider.default, "gpt-5");
    }

    #[test]
    fn an_alias_that_duplicates_a_canonical_key_is_reported_and_the_canonical_wins() {
        let imported = import(
            r#"
[[providers]]
name = "relay"
base_url = "https://canonical.example/v1"
api_base = "https://alias.example/v1"
"#,
        );
        assert_eq!(
            imported.config.providers[0].base_url,
            "https://canonical.example/v1"
        );
        assert!(
            imported
                .warnings
                .iter()
                .any(|note| note.contains("api_base") && note.contains("duplicates")),
            "warnings = {:?}",
            imported.warnings
        );
    }

    #[test]
    fn a_cleartext_doh_endpoint_is_dropped_by_the_network_normalizer() {
        let imported = import(
            r#"
[network]
dns = ["1.1.1.1"]
doh = "http://1.1.1.1/dns-query"
"#,
        );
        assert_eq!(imported.config.network.dns, vec!["1.1.1.1".to_owned()]);
        assert!(imported.config.network.doh.is_empty());
        assert!(
            imported
                .warnings
                .iter()
                .any(|note| note.contains("ignored") && note.contains("https")),
            "warnings = {:?}",
            imported.warnings
        );
    }

    #[test]
    fn the_import_runs_the_custom_provider_and_price_normalizers() {
        let imported = import(
            r#"
[[providers]]
name = "mimo-pro"
"#,
        );
        let provider = &imported.config.providers[0];
        assert_eq!(provider.base_url, "https://api.xiaomimimo.com/v1");
        assert_eq!(provider.api_key_env, "MIMO_API_KEY");
        assert_eq!(provider.default, "mimo-v2.5-pro");
        assert!(provider.prices.contains_key("mimo-v2.5-pro"));
    }

    #[test]
    fn an_unknown_table_is_reported_once() {
        let imported = import("[future]\nflag = true\n");
        assert_eq!(
            imported.warnings,
            vec!["unsupported legacy table [future] was dropped".to_owned()]
        );
    }

    #[test]
    fn the_normalized_state_is_stable_when_reimported() {
        let text = r#"
config_version = 5

[[providers]]
name = "mimo"
model = "mimo-v2.5-pro"

[[plugins]]
name = "srv"
command = "npx srv"
tier = "always"
"#;
        let first = import(text);
        // The imported config written out and read back again is its own
        // normalized state: the second import has no tier and no fill left.
        let second = import(&crate::render_scope::render_toml_for_scope(
            &first.config,
            crate::render_scope::RenderScope::User,
            "/tmp/config.toml",
        ));
        assert_eq!(second.config, first.config);
        assert!(second.warnings.is_empty(), "{}", second.warnings.join("\n"));
    }
}
