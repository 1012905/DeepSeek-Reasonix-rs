//! The edit-load chain: the normalization lists the reference runs once a
//! config file decodes, and the single-file loaders a settings surface seeds
//! from (load.go `LoadForEdit` / `LoadForEditReadOnlyStrict`, bringforward.go
//! `bringConfigForward`).
//!
//! The ported members run in the reference order. The legacy normalizers the
//! chain still waits on are listed inline with their Go anchors; each one
//! lands with its own row, and this seam does not stand in for it.
//!
//! This seam decodes one file onto built-in defaults. The production
//! `LoadForRoot` assembly (user/project layering, MCP and plugin re-merge,
//! credential resolution), dotenv/credential loading, last-known-good
//! recovery, and the on-disk edit lock ride later wiring slices.

use std::io;
use std::path::{Path, PathBuf};

use reasonix_core::fileencoding::read_file_utf8;

use crate::ConfigError;
use crate::delta::LayerDelta;
use crate::legacy_providers::{
    normalize_legacy_mimo_custom_providers, normalize_legacy_provider_models,
};
use crate::model::Config;
use crate::network::normalize_network_resolver;
use crate::plugin::{normalize_legacy_mcp_tiers, normalize_plugin_command_line};
use crate::preset_upgrade::upgrade_shipped_presets;
use crate::pricing::{
    backfill_deep_seek_official_prices, freeze_provider_billing_currencies,
    migrate_billing_display_currency, normalize_provider_price_currencies,
    normalize_retired_auto_plan,
};
use crate::provider::normalize_legacy_responses_mode;
use crate::system_one::migrate_system_one_to_decision_role;
use crate::unparsed::{RECOVERED_DEFAULTS, UnparsedFile, as_unparsed_file};

/// Startup normalization (bringforward.go `bringConfigForward`:7-21). Applies
/// every in-memory upgrade a loaded config gets, in the reference order.
///
/// The v1-era custom providers are filled before the by-name model backfill
/// (`normalizeLegacyMimoCustomProviders` at load.go:1196 and
/// `normalizeLegacyProviderModels` at load.go:1181): the catalog is the richer
/// statement of the old file's intent, and the single-model backfill only
/// speaks for an entry the catalog did not answer.
///
/// Members still waiting, in their reference positions:
/// `normalizeLegacyStepFunBaseURLs` (load.go:1019, a no-op in the reference),
/// the remaining `normalizeLegacyProviderFields` folds (legacy_providers.go:11;
/// the `responses_stateful` → `responses_mode` fold is ported),
/// `normalizeDesktopOfficialProviderAccess` (load.go:1324),
/// `normalizeOfficialDeepSeekModels` (deepseek_catalog.go:59),
/// `normalizeEffortConfig` (effort.go:310), `backfillDeepSeekPro` (load.go:308).
pub fn bring_config_forward(cfg: &mut Config) {
    normalize_network_resolver(cfg);
    normalize_legacy_mcp_tiers(&mut cfg.plugins);
    migrate_system_one_to_decision_role(cfg);
    upgrade_shipped_presets(cfg);
    normalize_legacy_mimo_custom_providers(cfg);
    normalize_legacy_provider_models(cfg);
    normalize_legacy_responses_mode(cfg);
    migrate_billing_display_currency(cfg);
    freeze_provider_billing_currencies(cfg);
    normalize_provider_price_currencies(cfg);
    cfg.apply_official_default_pricing();
    backfill_deep_seek_official_prices(cfg);
}

/// Edit normalization (load.go `normalizeConfigForEdit`:699-719). Returns
/// whether any member changed the file, the signal a load-for-edit persists.
///
/// Members still waiting, in their reference positions: `normalizeLegacyEffort`
/// (load.go:392), `normalizeLegacyAgentStepLimits` (load.go:839),
/// `normalizeRetiredMultiThresholdCompaction` (load.go:724),
/// `normalizeLegacyStepFunBaseURLs` (load.go:1019, a no-op in the reference),
/// the remaining `normalizeLegacyProviderFields` folds (legacy_providers.go:11;
/// the `responses_stateful` → `responses_mode` fold is ported),
/// `normalizeDesktopOfficialProviderAccess` (load.go:1324),
/// `normalizeOfficialDeepSeekModels` (deepseek_catalog.go:59),
/// `normalizeEffortConfig` (effort.go:310).
pub fn normalize_config_for_edit(cfg: &mut Config) -> bool {
    normalize_plugin_command_lines(cfg);
    normalize_legacy_effort(cfg);
    let mut changed = normalize_retired_auto_plan(cfg);
    changed = normalize_retired_multi_threshold_compaction(cfg) || changed;
    normalize_legacy_mcp_tiers(&mut cfg.plugins);
    changed = migrate_system_one_to_decision_role(cfg) || changed;
    changed = upgrade_shipped_presets(cfg) || changed;
    changed = !normalize_legacy_mimo_custom_providers(cfg).is_empty() || changed;
    changed = !normalize_legacy_provider_models(cfg).is_empty() || changed;
    changed = normalize_legacy_responses_mode(cfg) || changed;
    migrate_billing_display_currency(cfg);
    freeze_provider_billing_currencies(cfg);
    normalize_provider_price_currencies(cfg);
    cfg.apply_official_default_pricing();
    backfill_deep_seek_official_prices(cfg);
    changed
}

/// Migrates the retired DeepSeek `effort = "off"` (the old `/thinking off`)
/// to the provider default, so a config written by an older version keeps
/// loading instead of erroring on a value the provider no longer accepts
/// (load.go:392 `normalizeLegacyEffort`).
pub fn normalize_legacy_effort(cfg: &mut Config) {
    for entry in &mut cfg.providers {
        if entry.effort.trim().eq_ignore_ascii_case("off") {
            entry.effort.clear();
        }
    }
}

/// Fills the retired multi-threshold compaction key with the built-in ratio
/// when it is absent or non-positive (load.go:724
/// `normalizeRetiredMultiThresholdCompaction`). A stale zero must not divide
/// by zero in the compaction policy.
pub fn normalize_retired_multi_threshold_compaction(cfg: &mut Config) -> bool {
    if cfg.agent.compact_ratio > 0.0 {
        return false;
    }
    cfg.agent.compact_ratio = Config::builtin_defaults().agent.compact_ratio;
    true
}

pub(crate) fn normalize_plugin_command_lines(cfg: &mut Config) {
    for entry in &mut cfg.plugins {
        let (normalized, _) = normalize_plugin_command_line(entry);
        *entry = normalized;
    }
}

/// Why a single-file edit decode did not land. A parse failure carries the
/// parser error so the recovered config can name it; every other failure
/// travels on as a plain load error.
enum DecodeFailure {
    Parse {
        path: PathBuf,
        error: Box<toml::de::Error>,
    },
    Other(ConfigError),
}

impl Config {
    /// `LoadForEdit` (load.go:601): built-in defaults with the file at `path`
    /// decoded on top, then the edit normalization list. A file that will not
    /// parse recovers to defaults carrying the parse identity; nothing is
    /// written.
    pub fn load_for_edit<P: AsRef<Path>>(path: P) -> Config {
        let path = path.as_ref();
        let mut cfg = Config::builtin_defaults();
        match decode_one(&mut cfg, path) {
            Ok(()) => {}
            Err(failure) => {
                // recoveredForEdit (unparsed.go:61): defaults plus the edit
                // normalization, with the parse identity attached. The
                // last-known-good snapshot recovery for a user path is not
                // ported yet, so the recovered posture is always defaults.
                normalize_config_for_edit(&mut cfg);
                cfg.edit_load_error = match failure {
                    DecodeFailure::Parse { error, .. } => {
                        Some(as_unparsed_file(path, &error, RECOVERED_DEFAULTS))
                    }
                    DecodeFailure::Other(_) => None,
                };
                return cfg;
            }
        }
        normalize_config_for_edit(&mut cfg);
        cfg
    }

    /// `LoadForEditReadOnlyStrict` (load.go:608): the commit-time variant. It
    /// refuses rather than falling back to defaults when another writer left
    /// malformed TOML, because saving that fallback would overwrite a file the
    /// user could still recover. An absent file is the defaults, not an error.
    pub fn load_for_edit_strict<P: AsRef<Path>>(path: P) -> Result<Config, ConfigError> {
        let path = path.as_ref();
        if is_blank_path(path) {
            return Err(ConfigError::EmptyPath);
        }
        let mut cfg = Config::builtin_defaults();
        match decode_one(&mut cfg, path) {
            Ok(()) => {
                normalize_config_for_edit(&mut cfg);
                Ok(cfg)
            }
            Err(DecodeFailure::Parse { path, error }) => Err(ConfigError::InvalidLayer {
                path: path.display().to_string(),
                reason: error.to_string(),
            }),
            Err(DecodeFailure::Other(error)) => Err(error),
        }
    }

    /// The file this config could not be read from, when it holds recovered
    /// values instead of the file's own (unparsed.go `Config.Unparsed`).
    pub fn unparsed(&self) -> Option<&UnparsedFile> {
        self.edit_load_error.as_ref()
    }
}

fn decode_one(cfg: &mut Config, path: &Path) -> Result<(), DecodeFailure> {
    let text = match read_edit_file(path) {
        Ok(Some(text)) => text,
        Ok(None) => return Ok(()),
        Err(error) => return Err(DecodeFailure::Other(error)),
    };
    let delta: LayerDelta = toml::from_str(&text).map_err(|error| DecodeFailure::Parse {
        path: path.to_path_buf(),
        error: Box::new(error),
    })?;
    // The edit path decodes one file onto defaults; the project-layer hold is
    // the startup layered loader's concern, not this one (load.go mergeFile).
    delta.apply(cfg, false);
    // Array-of-tables decode replaces the list wholesale, as the reference
    // decoder does onto the live struct; the cross-source name merge belongs to
    // the startup layered loader.
    if let Some(providers) = delta.providers {
        cfg.providers = providers;
    }
    if let Some(plugins) = delta.plugins {
        cfg.plugins = plugins;
    }
    Ok(())
}

fn read_edit_file(path: &Path) -> Result<Option<String>, ConfigError> {
    let bytes = match read_file_utf8(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => {
            return Err(ConfigError::InvalidLayer {
                path: path.display().to_string(),
                reason: error.to_string(),
            });
        }
    };
    String::from_utf8(bytes)
        .map(Some)
        .map_err(|error| ConfigError::InvalidLayer {
            path: path.display().to_string(),
            reason: error.to_string(),
        })
}

fn is_blank_path(path: &Path) -> bool {
    match path.as_os_str().to_str() {
        Some(text) => text.trim().is_empty(),
        None => path.as_os_str().is_empty(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::serve::ServeSection;
    use tempfile::TempDir;

    fn write(dir: &Path, name: &str, content: &str) -> PathBuf {
        let path = dir.join(name);
        std::fs::write(&path, content).expect("test fixture write");
        path
    }

    #[test]
    fn a_missing_file_loads_the_defaults_in_both_variants() {
        let dir = TempDir::new().expect("tempdir");
        let missing = dir.path().join("never-written.toml");

        let strict = Config::load_for_edit_strict(&missing).expect("absent file is valid");
        assert_eq!(strict, Config::builtin_defaults());
        assert!(strict.unparsed().is_none());

        let tolerant = Config::load_for_edit(&missing);
        assert_eq!(tolerant, Config::builtin_defaults());
        assert!(tolerant.unparsed().is_none());
    }

    #[test]
    fn a_blank_path_is_refused_before_touching_the_disk() {
        assert_eq!(
            Config::load_for_edit_strict(Path::new("  ")).err(),
            Some(ConfigError::EmptyPath)
        );
    }

    #[test]
    fn the_edit_list_clears_a_retired_auto_plan() {
        // load.go normalizeRetiredAutoPlan: the v5 gate forces `off` and drops
        // the classifier whatever the file said.
        let dir = TempDir::new().expect("tempdir");
        let path = write(
            dir.path(),
            "user.toml",
            "[agent]\nauto_plan = \"on\"\nauto_plan_classifier = \"old\"\n",
        );
        let loaded = Config::load_for_edit_strict(&path).expect("well-formed layer");
        assert_eq!(loaded.agent.auto_plan, "off");
        assert!(loaded.agent.auto_plan_classifier.is_empty());
        assert!(loaded.unparsed().is_none());
    }

    #[test]
    fn the_edit_list_clears_the_retired_deepseek_effort_and_compaction_floor() {
        // load.go normalizeLegacyEffort: the retired `/thinking off` value is
        // the provider default, so a config written by an older version loads.
        // load.go normalizeRetiredMultiThresholdCompaction: a zero ratio is
        // filled with the built-in ratio rather than left to divide by zero.
        let dir = TempDir::new().expect("tempdir");
        let path = write(
            dir.path(),
            "user.toml",
            concat!(
                "[agent]\n",
                "compact_ratio = 0.0\n",
                "[[providers]]\n",
                "name = \"deepseek\"\n",
                "base_url = \"https://api.deepseek.com\"\n",
                "model = \"deepseek-flash\"\n",
                "effort = \"off\"\n",
            ),
        );
        let loaded = Config::load_for_edit_strict(&path).expect("well-formed layer");
        assert_eq!(loaded.providers[0].effort, "");
        assert_eq!(loaded.agent.compact_ratio, 0.90);
    }

    #[test]
    fn a_strict_load_refuses_a_file_it_cannot_parse() {
        let dir = TempDir::new().expect("tempdir");
        let corrupt = write(dir.path(), "corrupt.toml", "[desktop\nbroken");
        let error = Config::load_for_edit_strict(&corrupt).expect_err("corrupt layer refused");
        assert!(
            matches!(error, ConfigError::InvalidLayer { .. }),
            "identity = {error:?}"
        );
    }

    #[test]
    fn the_tolerant_load_recovers_to_defaults_carrying_the_parse_identity() {
        // recoveredForEdit (unparsed.go:61): the surface gets defaults, but the
        // held config still names the file it could not read, so every write is
        // refused until the file is fixed. The line/column are best-effort from
        // the parser's span; an error without a span keeps them at zero.
        let dir = TempDir::new().expect("tempdir");
        let corrupt = write(dir.path(), "corrupt.toml", "language = [not closed\n");
        let recovered = Config::load_for_edit(&corrupt);

        assert_eq!(recovered.language, "");
        assert_eq!(recovered.serve, ServeSection::default());
        let unparsed = recovered
            .unparsed()
            .expect("a parse failure carries the unparsed identity");
        assert!(unparsed.path.ends_with("corrupt.toml"));
        assert_eq!(unparsed.recovered, RECOVERED_DEFAULTS);
        assert!(!unparsed.message.is_empty(), "parser report: {unparsed:?}");
    }

    #[test]
    fn plugin_command_lines_are_normalized_through_the_edit_chain() {
        // normalizeConfigForEdit runs normalizePluginCommandLines first
        // (load.go:700).
        let dir = TempDir::new().expect("tempdir");
        let path = write(
            dir.path(),
            "project.toml",
            "[[plugins]]\nname = \"memory\"\ncommand = \"npx -y memory\"\n",
        );
        let loaded = Config::load_for_edit(&path);
        let entry = &loaded.plugins[0];
        assert_eq!(entry.command, "npx");
        assert_eq!(entry.args, vec!["-y", "memory"]);
    }
}
