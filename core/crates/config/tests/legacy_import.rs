//! The CONFIG-016 acceptance fixtures: one real v0.x JSON and one real v1-era
//! TOML, imported through the production entry (`migrate_legacy_if_needed_for_root`),
//! with the normalized state read back through the ordinary loader.
//!
//! The two files are deliberate trees: the TOML carries a retired MCP tier, an
//! alias spelling, a provider-wide currency, a cleartext DoH endpoint and keys
//! this build does not model, so every legacy normalizer has real input; the
//! JSON carries a snake_case hand edit over the camelCase line plus both MCP
//! shapes. `sessions/`, `skills/` and `settings.json` sit beside the config so
//! the support-data move runs on the same fixture.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use reasonix_config::ConfigError;
use reasonix_config::legacy_keyring::FnProbe;
use reasonix_config::legacy_keyring::{ProbeOutcome, ProbeStatus};
use reasonix_config::migration::{MigrationError, migrate_legacy_if_needed_for_root};
use reasonix_config::{Config, RootEnv, paths::DirEnv, read_legacy_toml};
use tempfile::TempDir;

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join("legacy")
        .join(name)
}

/// A temp-root binding with home, config (APPDATA) and state all inside one
/// disposable tree, and no deliberate home pin, so migration runs.
fn scratch() -> (RootEnv, TempDir, PathBuf, PathBuf) {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let config = tmp.path().join("config");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(&config).unwrap();
    let mut vars = BTreeMap::new();
    #[cfg(windows)]
    {
        vars.insert(
            "USERPROFILE".to_owned(),
            home.to_string_lossy().into_owned(),
        );
        vars.insert("APPDATA".to_owned(), config.to_string_lossy().into_owned());
        vars.insert(
            "LOCALAPPDATA".to_owned(),
            config.join("cache").to_string_lossy().into_owned(),
        );
        vars.insert(
            "REASONIX_RS_STATE_HOME".to_owned(),
            tmp.path().join("state").to_string_lossy().into_owned(),
        );
    }
    #[cfg(not(windows))]
    {
        vars.insert("HOME".to_owned(), home.to_string_lossy().into_owned());
        vars.insert(
            "XDG_CONFIG_HOME".to_owned(),
            config.to_string_lossy().into_owned(),
        );
        vars.insert(
            "XDG_CACHE_HOME".to_owned(),
            config.join("cache").to_string_lossy().into_owned(),
        );
        vars.insert(
            "REASONIX_RS_STATE_HOME".to_owned(),
            tmp.path().join("state").to_string_lossy().into_owned(),
        );
    }
    let binding = RootEnv {
        env: DirEnv::with_vars(vars, home.clone()),
        stated_home: PathBuf::new(),
        configured: Vec::new(),
    };
    (binding, tmp, home, config)
}

fn absent_probe() -> FnProbe<impl Fn(&str) -> ProbeOutcome + Send + Sync> {
    FnProbe(|_: &str| ProbeOutcome {
        status: ProbeStatus::Absent,
        value: String::new(),
    })
}

/// The v0.x line's own support directory: `<home>/.reasonix`.
fn legacy_home(home: &Path) -> PathBuf {
    home.join(".reasonix")
}

fn run(
    binding: &RootEnv,
) -> Result<Option<reasonix_config::migration::MigrationResult>, MigrationError> {
    migrate_legacy_if_needed_for_root(binding, &absent_probe())
}

fn load(path: &Path) -> Result<Config, ConfigError> {
    Config::load(&[path])
}

#[test]
fn the_v1_era_toml_imports_to_the_normalized_state_and_carries_its_notes() {
    let (binding, _tmp, home, _config) = scratch();
    let legacy = legacy_home(&home);
    std::fs::create_dir_all(&legacy).unwrap();
    let source = legacy.join("reasonix.toml");
    std::fs::copy(fixture("v1-era-config.toml"), &source).unwrap();
    // Support data the old install kept beside its config.
    std::fs::create_dir_all(legacy.join("sessions").join("2026")).unwrap();
    std::fs::write(legacy.join("sessions/2026/rollout.json"), br#"{"turns":2}"#).unwrap();
    std::fs::write(legacy.join("settings.json"), br#"{"hooks":{}}"#).unwrap();
    std::fs::create_dir_all(legacy.join("skills").join("triage")).unwrap();
    std::fs::write(legacy.join("skills/triage/SKILL.md"), b"# triage\n").unwrap();

    let result = run(&binding).unwrap().expect("the legacy TOML imports");
    let dest = binding.user_config_path();

    assert!(result.from.ends_with("reasonix.toml"), "{}", result.from);
    assert_eq!(result.to, dest.to_string_lossy());
    assert_eq!(result.plugins, 1, "the plugin array survives the decode");

    // Everything dropped is named, and everything kept is kept.
    assert!(
        result
            .warnings
            .iter()
            .any(|line| line.contains("retired startup tier \"always\"")),
        "{}",
        result.warnings.join("\n")
    );
    assert!(
        result
            .warnings
            .iter()
            .any(|line| line.contains("providers[gateway].chat_endpoint")),
        "{}",
        result.warnings.join("\n")
    );
    assert!(
        result
            .warnings
            .iter()
            .any(|line| line.contains("unsupported legacy table [future]")),
        "{}",
        result.warnings.join("\n")
    );
    assert!(
        result
            .warnings
            .iter()
            .any(|line| line.contains("doh") && line.contains("https")),
        "{}",
        result.warnings.join("\n")
    );

    // The written file is the normalized state: read through the same importer
    // it equals what the source produced, with the aliases folded, the tier
    // gone, the prices kept and the DoH endpoint removed. The ordinary loader
    // then renders the very same bytes back, so the file is a fixed point.
    let written = load(&dest).unwrap();
    let imported = read_legacy_toml(&source).unwrap().config;
    let reimported = read_legacy_toml(&dest).unwrap().config;
    assert_eq!(reimported, imported, "import(src) == import(render(src))");
    assert_eq!(
        reasonix_config::render_scope::render_toml_for_scope(
            &written,
            reasonix_config::render_scope::RenderScope::User,
            &dest.to_string_lossy(),
        ),
        std::fs::read_to_string(&dest).unwrap(),
        "render(load(dest)) == the file on disk"
    );

    let gateway = written
        .providers
        .iter()
        .find(|provider| provider.name == "gateway")
        .expect("the aliased provider survives");
    assert_eq!(gateway.base_url, "https://gw.example/v1");
    assert_eq!(gateway.api_key_env, "GW_KEY");
    let mimo = written
        .providers
        .iter()
        .find(|provider| provider.name == "mimo-pro")
        .expect("the curated provider survives");
    assert_eq!(
        mimo.base_url, "https://relay.example/v1",
        "user intent wins"
    );
    assert_eq!(
        mimo.price.as_ref().map(|price| price.currency.as_str()),
        Some("¥"),
        "the price reaches the file in its display form"
    );
    assert_eq!(
        imported
            .providers
            .iter()
            .find(|provider| provider.name == "mimo-pro")
            .and_then(|provider| provider.price.as_ref())
            .map(|price| price.currency.as_str()),
        Some("CNY"),
        "the in-memory table speaks the ISO code"
    );
    assert_eq!(
        written.desktop_close_behavior(),
        "background",
        "[ui] tray folds into the desktop table's normalized value"
    );
    assert!(
        written.ui.close_behavior.is_empty(),
        "the retired [ui] spelling is moved, not duplicated"
    );
    assert_eq!(written.default_model, "gw/gpt-5");
    assert_eq!(written.config_version, 12);
    assert!(written.network.doh.is_empty());

    // Support data moved into the current home, the source is untouched, and
    // the resume marker recorded it under the state root.
    let new_dir = dest.parent().unwrap();
    assert_eq!(
        std::fs::read_to_string(new_dir.join("sessions/2026/rollout.json")).unwrap(),
        r#"{"turns":2}"#
    );
    assert!(new_dir.join("settings.json").exists());
    assert!(new_dir.join("skills/triage/SKILL.md").exists());
    assert!(legacy.join("sessions/2026/rollout.json").exists());
    assert!(legacy.join("settings.json").exists());
    let marker = binding
        .dir(reasonix_config::roots::RootId::State)
        .join(reasonix_config::support::SUPPORT_MARKER_FILE);
    assert!(
        marker.exists(),
        "the move is recorded at {}",
        marker.display()
    );
}

#[test]
fn a_second_start_is_a_no_op_and_does_not_copy_support_data_twice() {
    let (binding, _tmp, home, _config) = scratch();
    let legacy = legacy_home(&home);
    std::fs::create_dir_all(&legacy).unwrap();
    std::fs::copy(fixture("v1-era-config.toml"), legacy.join("reasonix.toml")).unwrap();
    std::fs::create_dir_all(legacy.join("sessions")).unwrap();
    std::fs::write(legacy.join("sessions/one.json"), b"one").unwrap();

    assert!(run(&binding).unwrap().is_some());
    let dest = binding.user_config_path();
    let first_bytes = std::fs::read_to_string(&dest).unwrap();

    assert!(
        run(&binding).unwrap().is_none(),
        "an existing current config settles the import"
    );
    assert_eq!(
        std::fs::read_to_string(&dest).unwrap(),
        first_bytes,
        "a second start never rewrites the imported file"
    );
    assert_eq!(
        std::fs::read_to_string(dest.parent().unwrap().join("sessions/one.json")).unwrap(),
        "one"
    );
}

#[test]
fn the_v0x_json_reads_through_its_snake_case_spelling() {
    let (binding, _tmp, home, _config) = scratch();
    let legacy = legacy_home(&home);
    std::fs::create_dir_all(&legacy).unwrap();
    std::fs::copy(fixture("v0x-config.json"), legacy.join("config.json")).unwrap();

    let result = run(&binding).unwrap().expect("the legacy JSON imports");
    let dest = binding.user_config_path();
    let written = load(&dest).unwrap();

    assert_eq!(written.language, "zh", "lang is carried");
    assert_eq!(dest.to_string_lossy(), result.to);
    assert!(result.key_to_env, "the JSON carried an api_key");
    // The API key moved into the credential file, not the config.
    let env = std::fs::read_to_string(binding.user_credentials_path()).unwrap_or_default();
    assert!(
        env.contains("DEEPSEEK_API_KEY=sk-legacy"),
        "the key lands in the credential file: {env:?}"
    );
    assert!(
        !std::fs::read_to_string(&dest)
            .unwrap()
            .contains("sk-legacy")
    );

    // Both MCP shapes survive, the disabled server is honoured, and the
    // server entry keeps the env it declared plus what mcp_env added.
    let search = written
        .plugins
        .iter()
        .find(|plugin| plugin.name == "search")
        .expect("mcpServers survives");
    assert_eq!(search.command, "npx");
    assert_eq!(search.args, vec!["-y".to_owned(), "search-mcp".to_owned()]);
    assert!(
        search.kind.is_empty(),
        "stdio is the default kind, so the legacy transport folds away: {:?}",
        search.kind
    );
    assert_eq!(
        search.env.get("TOKEN").map(String::as_str),
        Some("from-server")
    );
    assert_eq!(
        search.env.get("MORE").map(String::as_str),
        Some("from-mcp-env")
    );
    assert!(
        written.plugins.iter().any(|plugin| plugin.name != "search"
            && plugin.name != "disabled-one"
            && plugin.command == "npx"),
        "the --mcp-format server survives as an anonymous name: {:?}",
        written.plugins
    );
    assert!(
        written
            .plugins
            .iter()
            .all(|plugin| plugin.name != "disabled-one"),
        "a disabled server is not imported runnable"
    );

    // base_url was applied to the built-in DeepSeek providers and the model
    // resolved against them, not left dangling.
    assert!(
        written.default_model.starts_with("deepseek"),
        "the legacy model resolved: {}",
        written.default_model
    );
    assert!(
        result.warnings.iter().any(|line| line.contains("base_url")),
        "a non-DeepSeek endpoint is called out: {:?}",
        result.warnings
    );
}

#[test]
fn a_document_from_a_newer_line_is_refused_with_a_typed_error() {
    let (binding, _tmp, home, _config) = scratch();
    let legacy = legacy_home(&home);
    std::fs::create_dir_all(&legacy).unwrap();
    let source = legacy.join("reasonix.toml");
    std::fs::write(&source, "config_version = 13\n").unwrap();

    let error = run(&binding).unwrap_err();
    assert!(
        matches!(
            error,
            MigrationError::UnknownVersion {
                found: 13,
                supported: 12,
                ..
            }
        ),
        "{error:?}"
    );
    assert!(!binding.user_config_path().exists(), "nothing is written");
    assert!(source.exists(), "the newer file is left alone");
}

#[test]
fn a_malformed_document_is_a_typed_parse_error_and_skips_the_json() {
    let (binding, _tmp, home, _config) = scratch();
    let legacy = legacy_home(&home);
    std::fs::create_dir_all(&legacy).unwrap();
    std::fs::write(legacy.join("reasonix.toml"), "default_model = [").unwrap();
    std::fs::copy(fixture("v0x-config.json"), legacy.join("config.json")).unwrap();

    let error = run(&binding).unwrap_err();
    assert!(
        matches!(error, MigrationError::Parse { .. }),
        "a broken v1-era file is not silently skipped for the JSON: {error:?}"
    );
    assert!(!binding.user_config_path().exists());
}
