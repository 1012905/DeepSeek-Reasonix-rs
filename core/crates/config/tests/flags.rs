//! CONFIG-001: the flag layer outranks every file layer.
//!
//! The reference resolves flags above the project `reasonix.toml`, which is
//! above the user `config.toml`, which is above built-in defaults. These cases
//! pin the top edge: a present flag replaces what all files resolved, and an
//! absent (or blank) flag adds no layer.

use std::fs;
use std::path::PathBuf;

use reasonix_config::{Config, FlagOverrides};
use tempfile::TempDir;

fn temp_dir() -> TempDir {
    let base = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../target/test-tmp");
    fs::create_dir_all(&base).expect("create test-tmp base");
    tempfile::Builder::new()
        .prefix(".tmpflags")
        .tempdir_in(&base)
        .expect("create flag test temp dir")
}

fn write(dir: &TempDir, name: &str, content: &str) -> PathBuf {
    let path = dir.path().join(name);
    fs::write(&path, content).expect("fixture write");
    path
}

const LAYERS: &str = r#"
default_model = "project-model"
[[providers]]
name = "flag-gw"
kind = "openai"
base_url = "https://flag.example/v1"
models = ["m"]
effort = "low"
"#;

#[test]
fn the_flag_model_outranks_project_user_and_defaults() {
    let dir = temp_dir();
    let user = write(
        &dir,
        "user.toml",
        r#"default_model = "user-model"
"#,
    );
    let project = write(&dir, "project.toml", LAYERS);
    let flags = FlagOverrides {
        model: Some("flag-model".to_owned()),
        ..FlagOverrides::default()
    };

    let loaded = Config::load_with_flags(&[user, project], &flags).expect("layered load");

    assert_eq!(loaded.default_model, "flag-model");
}

#[test]
fn without_a_flag_the_project_layer_still_wins() {
    let dir = temp_dir();
    let user = write(
        &dir,
        "user.toml",
        r#"default_model = "user-model"
"#,
    );
    let project = write(&dir, "project.toml", LAYERS);

    let loaded =
        Config::load_with_flags(&[user, project], &FlagOverrides::default()).expect("layered load");

    assert_eq!(loaded.default_model, "project-model");
}

#[test]
fn a_blank_flag_value_is_not_a_layer() {
    let dir = temp_dir();
    let project = write(&dir, "project.toml", LAYERS);
    let flags = FlagOverrides {
        model: Some("   ".to_owned()),
        ..FlagOverrides::default()
    };

    let loaded = Config::load_with_flags(&[project], &flags).expect("layered load");

    assert_eq!(loaded.default_model, "project-model");
}

#[test]
fn the_flag_effort_reaches_the_resolved_entry() {
    let dir = temp_dir();
    let project = write(&dir, "project.toml", LAYERS);
    let flags = FlagOverrides {
        effort: Some("high".to_owned()),
        ..FlagOverrides::default()
    };

    let loaded =
        Config::load_with_flags(std::slice::from_ref(&project), &flags).expect("layered load");
    let entry = loaded
        .resolve_model("flag-gw/m")
        .expect("the project provider resolves");
    assert_eq!(entry.effort, "high");

    // Without the flag the file's own effort is the effective one.
    let plain = Config::load(&[project]).expect("layered load");
    let entry = plain
        .resolve_model("flag-gw/m")
        .expect("the project provider resolves");
    assert_eq!(entry.effort, "low");
}

#[test]
fn an_anthropic_entry_gains_adaptive_thinking_when_the_flag_sets_effort() {
    let dir = temp_dir();
    let project = write(
        &dir,
        "project.toml",
        r#"[[providers]]
name = "claude-gw"
kind = "anthropic"
base_url = "https://claude.example/v1"
models = ["m"]
"#,
    );
    let flags = FlagOverrides {
        effort: Some("high".to_owned()),
        ..FlagOverrides::default()
    };

    let loaded = Config::load_with_flags(&[project], &flags).expect("layered load");
    let entry = loaded
        .resolve_model("claude-gw/m")
        .expect("the project provider resolves");
    assert_eq!(entry.effort, "high");
    assert_eq!(entry.thinking, "adaptive");
}

#[test]
fn a_flag_model_clears_the_unresolvable_project_fallback_notice() {
    let dir = temp_dir();
    let user = write(
        &dir,
        "user.toml",
        r#"default_model = "user-gw/m"
[[providers]]
name = "user-gw"
kind = "openai"
base_url = "https://user.example/v1"
models = ["m"]
"#,
    );
    let project = write(
        &dir,
        "project.toml",
        r#"default_model = "missing/m"
"#,
    );
    let flags = FlagOverrides {
        model: Some("flag-model".to_owned()),
        ..FlagOverrides::default()
    };

    let loaded = Config::load_with_flags(&[user, project], &flags).expect("layered load");

    assert_eq!(loaded.default_model, "flag-model");
    assert!(
        loaded.ignored_project_default_model.is_empty(),
        "a flag model leaves no stale project-fallback notice"
    );
}

#[test]
fn a_blank_layer_path_still_fails_before_the_flag_layer() {
    let flags = FlagOverrides {
        model: Some("flag-model".to_owned()),
        ..FlagOverrides::default()
    };
    let paths = [PathBuf::from("  ")];
    let error = Config::load_with_flags(&paths, &flags).expect_err("blank path is refused");
    assert_eq!(error, reasonix_config::ConfigError::EmptyPath);
}

#[test]
fn the_flag_layer_is_empty_only_when_every_value_is_blank() {
    assert!(FlagOverrides::default().is_empty());
    assert!(
        !FlagOverrides {
            model: Some("m".to_owned()),
            ..FlagOverrides::default()
        }
        .is_empty()
    );
    assert!(
        FlagOverrides {
            model: Some(" ".to_owned()),
            effort: Some("\t".to_owned()),
        }
        .is_empty()
    );
}
