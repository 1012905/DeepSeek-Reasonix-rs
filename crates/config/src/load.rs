//! Layered loading: built-in defaults, then the given files lowest priority
//! first (docs/contracts/config.md §0), with the reference's per-layer
//! tolerance — missing files are skipped and a file that cannot be read or
//! parsed is skipped with a load warning instead of failing the load.
//!
//! After the layers apply, the two list sections are re-merged by name across
//! every source (load.go mergeTOMLPlugins / mergeTOMLProviders): TOML decoding
//! replaces an array of tables wholesale, so without that merge a project file
//! would drop the global config's MCP servers and providers. The per-file
//! decode is isolated first (decode.go isolateDecodedProviders), because
//! array-of-tables decoding is positional.

use std::io;
use std::path::Path;

use reasonix_core::fileencoding::read_file_utf8;

use crate::merge::{DeclaredLists, EntrySource, merge_plugins, merge_providers};
use crate::model::Config;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum ConfigError {
    /// A caller-supplied layer path is empty or whitespace-only. The
    /// reference refuses such a path before any file access
    /// (path_access.go: "config path is empty").
    #[error("config path is empty")]
    EmptyPath,
    /// A layer cannot be read or does not parse. The tolerant loader records it
    /// as a warning; the strict one refuses, because falling back to defaults
    /// and saving them back would overwrite a file the user can still recover
    /// (load.go loadForEditStrict).
    #[error("config layer {path} is invalid: {reason}")]
    InvalidLayer { path: String, reason: String },
}

impl Config {
    /// Loads layered configuration files, lowest priority first: built-in
    /// defaults, then each file's declared keys over what came before. The
    /// first path is the user layer; later paths are project layers, which
    /// the user-globals rule keeps away from [serve], [storage], [secrets],
    /// [telemetry], and the delegation limits (load_project.go).
    ///
    /// Missing files are skipped; a file that fails to read or parse is
    /// skipped with a load warning — like the reference, bad TOML never fails
    /// the load.
    pub fn load<P: AsRef<Path>>(layered_paths: &[P]) -> Result<Config, ConfigError> {
        Self::load_with(layered_paths, false)
    }

    /// Loads the same layers and refuses rather than skipping a layer that
    /// cannot be read or parsed. One path, not two: the tolerant loader keeps
    /// going because startup must not fail on a typo, and this one stops
    /// because a consent read answers for the file it could not parse.
    pub fn load_strict<P: AsRef<Path>>(layered_paths: &[P]) -> Result<Config, ConfigError> {
        Self::load_with(layered_paths, true)
    }

    fn load_with<P: AsRef<Path>>(layered_paths: &[P], strict: bool) -> Result<Config, ConfigError> {
        for path in layered_paths {
            if is_blank_path(path.as_ref()) {
                return Err(ConfigError::EmptyPath);
            }
        }
        let mut config = Config::builtin_defaults();
        let mut sources: Vec<(EntrySource, DeclaredLists)> = Vec::new();
        for (index, path) in layered_paths.iter().enumerate() {
            let path = path.as_ref();
            let text = match decode_layer(path) {
                LayerOutcome::Missing => continue,
                LayerOutcome::Invalid(error) => {
                    if strict {
                        return Err(ConfigError::InvalidLayer {
                            path: path.display().to_string(),
                            reason: error,
                        });
                    }
                    config
                        .load_warnings
                        .push(invalid_layer_warning(index, path, &error));
                    continue;
                }
                LayerOutcome::Decoded(text) => text,
            };
            // One parse per file. The delta carries the two list sections as
            // options, so "declared empty" stays distinct from "not declared"
            // and nothing is decoded onto an accumulated list — which is what
            // keeps array-of-tables decoding from inheriting by position.
            match toml::from_str::<crate::delta::LayerDelta>(&text) {
                Ok(delta) => {
                    delta.apply(&mut config, index > 0);
                    sources.push((
                        EntrySource::for_layer(index),
                        DeclaredLists::from_delta(&delta),
                    ));
                }
                Err(error) => {
                    if strict {
                        return Err(ConfigError::InvalidLayer {
                            path: path.display().to_string(),
                            reason: error.to_string(),
                        });
                    }
                    config.load_warnings.push(invalid_layer_warning(
                        index,
                        path,
                        &error.to_string(),
                    ));
                }
            }
        }
        apply_merged_lists(&mut config, &sources);
        Ok(config)
    }
}

/// Re-merges the list sections across sources by name (load.go).
fn apply_merged_lists(config: &mut Config, sources: &[(EntrySource, DeclaredLists)]) {
    let provider_sources: Vec<(EntrySource, Vec<crate::provider::ProviderEntry>)> = sources
        .iter()
        .filter(|(_, declared)| declared.providers_defined)
        .map(|(source, declared)| (*source, declared.providers.clone()))
        .collect();
    if !provider_sources.is_empty() {
        config.providers = merge_providers(&provider_sources).providers;
    }
    let plugin_sources: Vec<(EntrySource, Vec<crate::plugin::PluginEntry>)> = sources
        .iter()
        .map(|(source, declared)| (*source, declared.plugins.clone()))
        .collect();
    config.plugins = merge_plugins(&plugin_sources);
}

fn is_blank_path(path: &Path) -> bool {
    match path.as_os_str().to_str() {
        Some(text) => text.trim().is_empty(),
        None => path.as_os_str().is_empty(),
    }
}

enum LayerOutcome {
    Missing,
    Invalid(String),
    Decoded(String),
}

fn decode_layer(path: &Path) -> LayerOutcome {
    // statConfigPath: a missing file contributes nothing, silently.
    let bytes = match read_file_utf8(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return LayerOutcome::Missing,
        Err(error) => return LayerOutcome::Invalid(error.to_string()),
    };
    match String::from_utf8(bytes) {
        Ok(text) => LayerOutcome::Decoded(text),
        Err(error) => LayerOutcome::Invalid(error.to_string()),
    }
}

fn invalid_layer_warning(index: usize, path: &Path, error: &str) -> String {
    // load.go warning texts: a broken user layer falls back to defaults; a
    // later layer is a project file and is dropped for this workspace.
    if index == 0 {
        format!(
            "user config {} is invalid ({}); using built-in defaults in memory without modifying the original file",
            path.display(),
            error
        )
    } else {
        format!(
            "project config {} is invalid ({}); ignored for this workspace",
            path.display(),
            error
        )
    }
}

#[cfg(test)]
mod tests {
    use super::{Config, ConfigError, invalid_layer_warning};
    use crate::desktop::DesktopSection;
    use crate::serve::{AuthMode, ServeSection, host_serve_section};
    use std::collections::BTreeMap;
    use std::fs;
    use std::path::{Path, PathBuf};
    use tempfile::TempDir;

    /// Temp dirs live under target/ because the system temp path is denied in
    /// some environments (same approach as the session/serve test support).
    fn temp_dir() -> TempDir {
        let base = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/test-tmp");
        std::fs::create_dir_all(&base).expect("create test-tmp base");
        tempfile::Builder::new()
            .prefix(".tmpconfig")
            .tempdir_in(&base)
            .expect("create config test temp dir")
    }

    fn write(dir: &TempDir, name: &str, content: &str) -> PathBuf {
        let path = dir.path().join(name);
        fs::write(&path, content).expect("test fixture write");
        path
    }

    fn no_paths() -> Vec<PathBuf> {
        Vec::new()
    }

    #[test]
    fn empty_layer_list_yields_defaults() {
        // config.md §0: built-in defaults are the bottom layer.
        let loaded = Config::load(&no_paths()).expect("empty load");
        assert_eq!(loaded, Config::builtin_defaults());
    }

    #[test]
    fn missing_files_are_silent_defaults() {
        // statConfigPath: absence is not an error and not a warning.
        let dir = temp_dir();
        let absent_user = dir.path().join("absent-user.toml");
        let absent_project = dir.path().join("absent-project.toml");
        let loaded = Config::load(&[absent_user, absent_project]).expect("missing files load");
        assert_eq!(loaded, Config::builtin_defaults());
        assert!(loaded.load_warnings.is_empty());
    }

    #[test]
    fn unknown_keys_pass_through_silently() {
        // config.md §1 / CONFIG-002: unknown fields are ignored without
        // warning or refusal, at the top level and inside every table.
        let dir = temp_dir();
        let user = write(
            &dir,
            "user.toml",
            r#"totally_unknown = "x"
language = "zh"
[serve]
auth_mode = "token"
also_unknown = 3
[desktop]
telemetry = false
[agent]
compact_ratio = 0.85
"#,
        );
        let loaded = Config::load(&[user]).expect("unknown keys load");
        assert!(loaded.load_warnings.is_empty());
        assert_eq!(loaded.language, "zh");
        assert_eq!(loaded.serve.auth_mode, AuthMode::Token);
        assert!(!loaded.desktop_telemetry());
        assert_eq!(loaded.agent.compact_ratio, 0.85);
    }

    #[test]
    fn project_layer_overrides_user_layer() {
        // config.md §0: project reasonix.toml outranks the user config.
        let dir = temp_dir();
        let user = write(
            &dir,
            "user.toml",
            r#"language = "zh"
[desktop]
tray = "off"
metrics = false
"#,
        );
        let project = write(
            &dir,
            "project.toml",
            r#"language = "en"
[desktop]
metrics = true
"#,
        );
        let loaded = Config::load(&[user, project]).expect("layered load");
        assert!(loaded.load_warnings.is_empty());
        assert_eq!(loaded.language, "en");
        assert_eq!(loaded.desktop.tray, "off");
        assert!(loaded.desktop_metrics());
    }

    #[test]
    fn explicit_default_equal_value_still_overrides() {
        // Decoding onto the live config: a later layer that explicitly sets
        // an empty value wins over an earlier non-empty one.
        let dir = temp_dir();
        let user = write(&dir, "user.toml", "language = \"zh\"\n");
        let project = write(&dir, "project.toml", "language = \"\"\n");
        let loaded = Config::load(&[user, project]).expect("layered load");
        assert_eq!(loaded.language, "");
    }

    #[test]
    fn project_layer_cannot_set_serve_or_storage() {
        // load_project.go userGlobals: serve authentication and relocation
        // stay the user's, whatever a checked-in file claims.
        let dir = temp_dir();
        let user = write(
            &dir,
            "user.toml",
            r#"
[serve]
auth_mode = "token"
token = "user-token"
share_port = 8090
[storage]
state = "C:/state"
"#,
        );
        let project = write(
            &dir,
            "project.toml",
            r#"
[serve]
auth_mode = "none"
token = "project-token"
behind_proxy = true
[storage]
state = "D:/elsewhere"
"#,
        );
        let loaded = Config::load(&[user, project]).expect("layered load");
        assert!(loaded.load_warnings.is_empty());
        assert_eq!(loaded.serve.auth_mode, AuthMode::Token);
        assert_eq!(loaded.serve.token, "user-token");
        assert!(!loaded.serve.behind_proxy);
        assert_eq!(loaded.serve.share_port, 8090);
        assert_eq!(
            loaded.storage.get("state").map(String::as_str),
            Some("C:/state")
        );
    }

    #[test]
    fn the_user_layer_arms_secrets_and_the_project_layer_cannot() {
        // load_project.go userGlobals: SecretsConfig is the user's — a
        // cloned repository neither arms nor disarms the denylists.
        let dir = temp_dir();
        let user = write(
            &dir,
            "user.toml",
            "[secrets]
protect_sensitive_files = true
",
        );
        let loaded = Config::load(&[&user]).expect("user secrets load");
        assert!(loaded.secrets.protect_sensitive_files);
        let project = write(
            &dir,
            "project.toml",
            "[secrets]
protect_sensitive_files = false
",
        );
        let loaded = Config::load(&[&user, &project]).expect("layered secrets load");
        assert!(loaded.secrets.protect_sensitive_files);
        let absent_user = dir.path().join("absent-user.toml");
        let project_only = write(
            &dir,
            "project-only.toml",
            "[secrets]
protect_sensitive_files = true
",
        );
        let loaded = Config::load(&[absent_user, project_only]).expect("project-only load");
        assert!(!loaded.secrets.protect_sensitive_files);
    }

    #[test]
    fn project_serve_alone_yields_defaults() {
        // With no user layer, a project file's [serve] still cannot set it:
        // the held value is the built-in default.
        let dir = temp_dir();
        let absent_user = dir.path().join("absent-user.toml");
        let project = write(
            &dir,
            "project.toml",
            r#"
[serve]
auth_mode = "password"
password_hash = "hash"
"#,
        );
        let loaded = Config::load(&[absent_user, project]).expect("project-only load");
        assert_eq!(loaded.serve, ServeSection::default());
        assert!(loaded.storage.is_empty());
    }

    #[test]
    fn project_layer_may_set_desktop_keys() {
        // desktop telemetry/metrics/tray are not user-globals in the
        // reference (load_project.go userGlobals does not hold them).
        let dir = temp_dir();
        let project = write(
            &dir,
            "project.toml",
            r#"
[desktop]
telemetry = false
tray = "off"
"#,
        );
        let loaded = Config::load(&[project]).expect("project-only load");
        assert!(!loaded.desktop_telemetry());
        assert!(loaded.desktop_metrics());
        assert_eq!(loaded.desktop_tray(), "off");
    }

    #[test]
    fn auth_mode_normalizes_through_the_toml_layer() {
        let dir = temp_dir();
        let user = write(
            &dir,
            "user.toml",
            r#"
[serve]
auth_mode = "  PASSWORD  "
token = "  padded  "
"#,
        );
        let loaded = Config::load(&[user]).expect("auth load");
        assert_eq!(loaded.serve.auth_mode, AuthMode::Password);
        // The token is kept raw; the gate trims it.
        assert_eq!(loaded.serve.token, "  padded  ");
    }

    #[test]
    fn wrong_typed_known_key_invalidates_its_layer() {
        // The reference decodes transactionally: one mistyped value drops
        // the whole file, and earlier valid keys in it do not survive either.
        let dir = temp_dir();
        let user = write(
            &dir,
            "user.toml",
            "language = \"zh\"\n[serve]\nauth_mode = 5\n",
        );
        let project = write(&dir, "project.toml", "language = \"en\"\n");
        let loaded = Config::load(&[user, project]).expect("layered load");
        assert_eq!(loaded.language, "en");
        assert_eq!(loaded.serve.auth_mode, AuthMode::None);
        assert_eq!(loaded.load_warnings.len(), 1);
        assert!(
            loaded.load_warnings[0].starts_with("user config"),
            "warning = {}",
            loaded.load_warnings[0]
        );
    }

    #[test]
    fn mistyped_key_drops_its_layer_even_without_a_later_override() {
        // Nothing later overrides the fault, so the layer is dropped whole:
        // the delta decode of one file is transactional on its own.
        let dir = temp_dir();
        let user = write(
            &dir,
            "user.toml",
            "language = \"zh\"\n[serve]\nbehind_proxy = \"yes\"\n",
        );
        let loaded = Config::load(&[user]).expect("isolated load");
        assert_eq!(loaded.language, "");
        assert_eq!(loaded.serve, ServeSection::default());
        assert_eq!(loaded.load_warnings.len(), 1);
    }

    #[test]
    fn malformed_user_layer_falls_back_to_defaults() {
        let dir = temp_dir();
        let user = write(&dir, "user.toml", "language = [not closed\n");
        let loaded = Config::load(&[user]).expect("malformed load");
        assert_eq!(loaded.language, "");
        assert_eq!(loaded.serve, ServeSection::default());
        assert_eq!(loaded.desktop, DesktopSection::default());
        assert!(loaded.storage.is_empty());
        assert_eq!(loaded.load_warnings.len(), 1);
        assert!(
            loaded.load_warnings[0].starts_with("user config")
                && loaded.load_warnings[0].contains("invalid"),
            "warning = {}",
            loaded.load_warnings[0]
        );
    }

    #[test]
    fn malformed_project_layer_is_ignored_for_this_workspace() {
        // load.go: the project file's warning leaves the user values in force.
        let dir = temp_dir();
        let user = write(&dir, "user.toml", "language = \"zh\"\n");
        let project = write(&dir, "project.toml", "[desktop\nbroken");
        let loaded = Config::load(&[user, project]).expect("layered load");
        assert_eq!(loaded.language, "zh");
        assert_eq!(loaded.load_warnings.len(), 1);
        assert!(
            loaded.load_warnings[0].starts_with("project config"),
            "warning = {}",
            loaded.load_warnings[0]
        );
    }

    #[test]
    fn a_strict_load_keeps_a_missing_file_at_the_defaults() {
        // load.go loadForEditStrict: absence is not an error, it is the
        // documented default the user has never spoken against.
        let dir = temp_dir();
        let missing = dir.path().join("never-written.toml");
        let loaded = Config::load_strict(&[missing]).expect("absent layer loads defaults");
        assert!(loaded.desktop_telemetry());
        assert!(loaded.load_warnings.is_empty());
    }

    #[test]
    fn a_strict_load_refuses_a_layer_it_cannot_parse() {
        // The tolerant loader skips this file and keeps the earlier layers; the
        // strict one answers that the file it read said nothing it could use.
        let dir = temp_dir();
        let corrupt = write(&dir, "user.toml", "[desktop\nbroken");
        let error = Config::load_strict(&[corrupt]).expect_err("corrupt layer is refused");
        assert!(
            matches!(error, ConfigError::InvalidLayer { .. }),
            "identity = {error:?}"
        );

        let mistyped = write(&dir, "typed.toml", "[desktop]\ntelemetry = \"yes\"\n");
        let error = Config::load_strict(&[mistyped]).expect_err("wrong-typed key is refused");
        assert!(
            matches!(error, ConfigError::InvalidLayer { .. }),
            "identity = {error:?}"
        );
    }

    #[test]
    fn a_strict_load_applies_the_layer_it_reads() {
        let dir = temp_dir();
        let user = write(&dir, "user.toml", "[desktop]\ntelemetry = false\n");
        let loaded = Config::load_strict(&[user]).expect("well-formed layer");
        assert!(!loaded.desktop_telemetry());
        assert!(loaded.load_warnings.is_empty());
    }

    #[test]
    fn a_strict_load_refuses_a_blank_path_before_touching_the_disk() {
        let error = Config::load_strict(&[""]).expect_err("blank path");
        assert_eq!(error, ConfigError::EmptyPath);
    }

    #[test]
    fn warning_texts_match_the_reference_shape() {
        let warning = invalid_layer_warning(0, Path::new("u.toml"), "boom");
        assert_eq!(
            warning,
            "user config u.toml is invalid (boom); using built-in defaults in memory without modifying the original file"
        );
        let warning = invalid_layer_warning(1, Path::new("p.toml"), "boom");
        assert_eq!(
            warning,
            "project config p.toml is invalid (boom); ignored for this workspace"
        );
    }

    #[test]
    fn blank_layer_path_is_refused() {
        // path_access.go: "config path is empty".
        assert_eq!(
            Config::load(&[Path::new("")]).err(),
            Some(ConfigError::EmptyPath)
        );
        assert_eq!(
            Config::load(&[Path::new("  ")]).err(),
            Some(ConfigError::EmptyPath)
        );
    }

    #[test]
    fn host_serve_view_over_a_layered_load() {
        // The host flow: layered load, then the credential-free serve view.
        let dir = temp_dir();
        let user = write(
            &dir,
            "user.toml",
            r#"
[serve]
auth_mode = "token"
token = "secret"
behind_proxy = true
share_port = 8090
"#,
        );
        let project = write(&dir, "project.toml", "language = \"en\"\n");
        let loaded = Config::load(&[user, project]).expect("layered load");
        let serve = host_serve_section(&loaded);
        assert_eq!(serve.auth_mode, AuthMode::None);
        assert_eq!(serve.token, "");
        assert_eq!(serve.password_hash, "");
        assert!(!serve.behind_proxy);
        assert_eq!(serve.share_port, 8090);
        assert_eq!(loaded.language, "en");
    }

    #[test]
    fn storage_roundtrip_shapes() {
        // [storage] decodes as a plain string map keyed by root id.
        let dir = temp_dir();
        let user = write(
            &dir,
            "user.toml",
            r#"
[storage]
state = "~/state"
cache = "C:/cache"
"#,
        );
        let loaded = Config::load(&[user]).expect("storage load");
        let mut expected = BTreeMap::new();
        expected.insert("state".to_owned(), "~/state".to_owned());
        expected.insert("cache".to_owned(), "C:/cache".to_owned());
        assert_eq!(loaded.storage, expected);
    }

    #[test]
    fn providers_merge_by_name_across_the_layers() {
        // The merge exists because a TOML array-of-tables replaces the list:
        // without it, the project file would drop the user's providers.
        let dir = temp_dir();
        let user = write(
            &dir,
            "user.toml",
            r#"
[[providers]]
name = "gateway"
kind = "openai"
base_url = "https://user.example.com/v1"
models = ["m"]
api_key_env = "GATEWAY_API_KEY"

[[providers]]
name = "second"
kind = "openai"
base_url = "https://second.example.com/v1"
models = ["s"]
"#,
        );
        let project = write(
            &dir,
            "project.toml",
            r#"
[[providers]]
name = "gateway"
kind = "openai"
base_url = "https://project.example.com/v1"
models = ["p"]

[[providers]]
name = "workspace"
kind = "openai"
base_url = "https://workspace.example.com/v1"
models = ["w"]
"#,
        );
        let loaded = Config::load(&[user, project]).expect("layered providers");
        assert!(loaded.load_warnings.is_empty());
        assert_eq!(
            loaded
                .providers
                .iter()
                .map(|entry| entry.name.as_str())
                .collect::<Vec<_>>(),
            vec!["gateway", "second", "workspace"]
        );
        // The user entry wins the name collision.
        assert_eq!(
            loaded
                .provider("gateway")
                .map(|entry| entry.base_url.as_str()),
            Some("https://user.example.com/v1")
        );
        assert_eq!(
            loaded
                .provider("workspace")
                .map(|entry| entry.base_url.as_str()),
            Some("https://workspace.example.com/v1")
        );
    }

    #[test]
    fn a_declared_provider_list_is_isolated_from_the_seeded_one() {
        // provider_isolation_test.go: no field of a previously accumulated
        // entry may survive onto a declared one.
        let dir = temp_dir();
        let user = write(
            &dir,
            "user.toml",
            r#"
[[providers]]
name = "gateway"
kind = "openai"
base_url = "http://localhost:8021/v1"
models = ["my-model"]
api_key_env = "GATEWAY_API_KEY"
"#,
        );
        let loaded = Config::load(&[user]).expect("provider load");
        assert_eq!(loaded.providers.len(), 1);
        let entry = &loaded.providers[0];
        assert_eq!(entry.name, "gateway");
        assert!(entry.balance_url.is_empty());
        assert_eq!(entry.context_window, 0);
        assert!(entry.price.is_none());
        assert_eq!(entry.model, "");
    }

    #[test]
    fn plugins_merge_by_name_across_the_layers() {
        let dir = temp_dir();
        let user = write(
            &dir,
            "user.toml",
            r#"
[[plugins]]
name = "memory"
command = "npx -y memory"
disabled_tools = ["a"]
"#,
        );
        let project = write(
            &dir,
            "project.toml",
            r#"
[[plugins]]
name = "memory"
command = "uvx memory"
disabled_tools = ["b"]

[[plugins]]
name = "extra"
command = "npx extra"
"#,
        );
        let loaded = Config::load(&[user, project]).expect("layered plugins");
        assert_eq!(
            loaded
                .plugins
                .iter()
                .map(|plugin| plugin.name.as_str())
                .collect::<Vec<_>>(),
            vec!["memory", "extra"]
        );
        assert_eq!(loaded.plugins[0].command, "uvx");
        assert_eq!(
            loaded.plugins[0].disabled_tools,
            vec!["a".to_owned(), "b".to_owned()]
        );
    }

    #[test]
    fn the_deepseek_default_providers_are_not_restated_here() {
        // The reference ships them with their rates; the rates live in
        // reasonix_contract::pricing, so this crate ships no rate table and
        // therefore no built-in provider of its own.
        assert!(Config::builtin_defaults().providers.is_empty());
    }
}
