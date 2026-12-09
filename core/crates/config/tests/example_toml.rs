//! CONFIG-034: documented schema parity for `reasonix.example.toml`.
//!
//! The shipped example document is decoded as a user layer, checked for layer
//! invalidation, and then re-rendered through the crate's two render surfaces
//! (`render_toml_for_scope` full template and `render_toml_project_delta`).
//! Unknown-key passthrough (CONFIG-002) means a plain decode cannot detect a
//! stale documented key on its own, so the typed absorption and the renderer
//! round-trip are asserted together.
//!
//! The `auto_submit` flag, `[notifications]`, `[skills]` and `[statusline]`
//! sections now decode into the typed schema. Of these, `auto_submit` and
//! `[statusline] command` are user/global only: a project layer cannot set
//! them. `[notifications]` and `[skills]` may be declared in a project file.
//! Their renderer emission and the skills resolver clamp live in other slices.

use std::fs;
use std::path::PathBuf;

use reasonix_config::render_scope::{render_toml_for_scope, render_toml_project_delta};
use reasonix_config::serve::AuthMode;
use reasonix_config::{Config, ProviderEntry, RenderScope};

/// The shipped example document at the repository root.
fn example_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../reasonix.example.toml")
}

/// Temp dirs live under target/ because the system temp path is denied in some
/// environments (same approach as the load suite).
fn temp_dir() -> tempfile::TempDir {
    let base = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../target/test-tmp");
    fs::create_dir_all(&base).expect("create test-tmp base");
    tempfile::Builder::new()
        .prefix(".tmpconfig")
        .tempdir_in(&base)
        .expect("create config test temp dir")
}

fn write(dir: &tempfile::TempDir, name: &str, content: &str) -> PathBuf {
    let path = dir.path().join(name);
    fs::write(&path, content).expect("test fixture write");
    path
}

#[test]
fn example_toml_decodes_without_layer_invalidation() {
    // The example is a valid user-layer document: no layer is dropped and no
    // load warning is recorded, even for the sections the schema still carries
    // only through unknown-key passthrough.
    let path = example_path();
    let loaded = Config::load(&[path]).expect("example document loads");
    assert!(
        loaded.load_warnings.is_empty(),
        "example produced load warnings: {:?}",
        loaded.load_warnings
    );
}

#[test]
fn example_active_values_are_absorbed_by_the_typed_schema() {
    let loaded = Config::load(&[example_path()]).expect("example document loads");

    assert_eq!(loaded.default_model, "deepseek");
    assert_eq!(loaded.ui.theme, "auto");
    assert!(loaded.ui.show_turn_usage);

    assert_eq!(loaded.agent.temperature, 0.0);
    // Frozen divergence (CONFIG-035): the example samples 0.85; the built-in
    // stays 0.90. Neither side is "fixed" here.
    assert_eq!(loaded.agent.compact_ratio, 0.85);

    assert_eq!(loaded.environment.enabled, Some(true));
    assert!(!loaded.environment.offline);

    assert!(loaded.tools.enabled.is_empty());
    assert_eq!(loaded.tools.bash_timeout_seconds(), 120);
    assert_eq!(loaded.tools.protect_changed_files, Some(true));
    assert_eq!(loaded.tools.browser_tools, Some(true));
    assert_eq!(loaded.tools.mcp_startup_timeout_seconds(), 30);
    assert_eq!(loaded.tools.mcp_call_timeout_seconds(), 300);
    assert_eq!(
        loaded.tools.background_jobs.stalled_warning_seconds,
        Some(900)
    );

    let providers: Vec<_> = loaded.providers.iter().collect();
    assert_eq!(providers.len(), 2, "example declares two provider entries");

    let deepseek = providers
        .iter()
        .find(|entry| entry.name == "deepseek")
        .expect("deepseek entry");
    assert_eq!(deepseek.kind, "openai");
    assert_eq!(deepseek.base_url, "https://api.deepseek.com");
    assert_eq!(
        deepseek.models,
        vec!["deepseek-flash".to_owned(), "deepseek-v4-pro".to_owned()]
    );
    assert_eq!(deepseek.default, "deepseek-flash");
    assert_eq!(deepseek.vision_models, vec!["deepseek-flash".to_owned()]);
    assert_eq!(deepseek.api_key_env, "DEEPSEEK_API_KEY");
    assert_eq!(deepseek.context_window, 1_000_000);
    assert_eq!(deepseek.effort, "high");

    let claude = providers
        .iter()
        .find(|entry| entry.name == "claude")
        .expect("claude entry");
    assert_eq!(claude.kind, "anthropic");
    assert_eq!(claude.model, "claude-opus-4-8");
    assert_eq!(claude.api_key_env, "ANTHROPIC_API_KEY");
    assert_eq!(claude.context_window, 1_000_000);
    assert_eq!(claude.thinking, "adaptive");
    assert_eq!(claude.effort, "high");
    let price = claude.price.as_ref().expect("claude entry carries a price");
    assert_eq!(price.input, 5.0);
    assert_eq!(price.output, 25.0);
    assert_eq!(price.currency, "$");
}

#[test]
fn example_config_round_trips_through_the_shipped_renderers() {
    let loaded = Config::load(&[example_path()]).expect("example document loads");

    let full = render_toml_for_scope(&loaded, RenderScope::Full, "reasonix.toml");
    let delta = render_toml_project_delta(&loaded);
    let rendered = format!("{full}\n{delta}");

    // Keys the shipped renderer owns must survive the decode -> render round
    // trip: a documented key that only reaches the example and nothing else is
    // the defect this row exists to catch.
    assert!(rendered.contains("default_model = \"deepseek\""));
    assert!(rendered.contains("[ui]"));
    assert!(rendered.contains("theme = \"auto\""));

    assert!(rendered.contains("[[providers]]"));
    assert!(rendered.contains("name = \"deepseek\""));
    assert!(rendered.contains("name = \"claude\""));
    assert!(rendered.contains("kind = \"openai\""));
    assert!(rendered.contains("kind = \"anthropic\""));
    assert!(rendered.contains("base_url = \"https://api.deepseek.com\""));
    assert!(rendered.contains("models = [\"deepseek-flash\", \"deepseek-v4-pro\"]"));
    assert!(rendered.contains("api_key_env = \"DEEPSEEK_API_KEY\""));
    assert!(rendered.contains("model = \"claude-opus-4-8\""));

    assert!(rendered.contains("compact_ratio = 0.85"));
    assert!(rendered.contains("bash_timeout_seconds = 120"));
    assert!(rendered.contains("mcp_startup_timeout_seconds = 30"));
    assert!(rendered.contains("mcp_call_timeout_seconds = 300"));
    assert!(rendered.contains("protect_changed_files = true"));
    assert!(rendered.contains("browser_tools = true"));
}

#[test]
fn documented_built_in_defaults_match_the_shipped_schema() {
    let defaults = Config::builtin_defaults();

    // config.go:1177-1179, 1180: the tool-cap built-ins the example §6 lists.
    assert_eq!(defaults.tools.bash_timeout_seconds(), 120);
    assert_eq!(defaults.tools.mcp_startup_timeout_seconds(), 30);
    assert_eq!(defaults.tools.mcp_call_timeout_seconds(), 300);

    // Frozen divergences (CONFIG-035): the built-in surface keeps 0.90 and the
    // empty auth mode; the example sample and gate normalization are unchanged.
    assert_eq!(defaults.agent.compact_ratio, 0.90);
    assert_eq!(defaults.serve.auth_mode, AuthMode::None);
    assert!(defaults.tools.present_files);

    // The stalled-warning threshold stores the raw Option; the 900s effective
    // default is the Go accessor (config.go:1180), whose Rust consumer port is
    // another slice. The schema here carries the key, not the accessor.
    assert!(
        defaults
            .tools
            .background_jobs
            .stalled_warning_seconds
            .is_none()
    );
}

#[test]
fn provider_idle_timeout_keeps_the_one_to_32767_range() {
    // provider/streaminterrupt.go:33-34: 0 keeps the transport default; an
    // explicit value must sit in 1..=32767.
    use reasonix_config::mutator::provider::validate_provider;

    let mut entry = ProviderEntry::default();
    entry.name = "gw".to_owned();
    entry.kind = "openai".to_owned();
    entry.base_url = "https://example.com/v1".to_owned();
    entry.model = "m".to_owned();
    entry.api_key_env = "GW_API_KEY".to_owned();

    for idle in [0, 1, 32_767] {
        entry.idle_timeout_seconds = idle;
        assert!(
            validate_provider(&entry).is_ok(),
            "idle_timeout_seconds = {idle} should validate"
        );
    }
    for idle in [32_768, 99_999] {
        entry.idle_timeout_seconds = idle;
        assert!(
            validate_provider(&entry).is_err(),
            "idle_timeout_seconds = {idle} should be rejected"
        );
    }
}

#[test]
fn project_layer_cannot_override_the_user_global_sections() {
    // load_project.go userGlobals / project_scope.go: the [cli],
    // [progress_watch], [auto_archive] sections and tools.mcp_resources /
    // tools.present_files stay the user's; a checked-in file cannot move them.
    let dir = temp_dir();
    let user = write(
        &dir,
        "user.toml",
        r#"
[cli]
diff_fences = true
[progress_watch]
pause = true
rounds = 20
[auto_archive]
enabled = true
days = 30
[tools]
mcp_resources = true
present_files = false
"#,
    );
    let project = write(
        &dir,
        "project.toml",
        r#"
[cli]
diff_fences = false
[progress_watch]
pause = false
rounds = 1
[auto_archive]
enabled = false
days = 1
[tools]
mcp_resources = false
present_files = true
"#,
    );

    let loaded = Config::load(&[user, project]).expect("layered load");
    assert!(loaded.load_warnings.is_empty());

    assert!(loaded.cli.diff_fences);
    assert!(loaded.progress_watch.pause);
    assert_eq!(loaded.progress_watch.rounds, 20);
    assert!(loaded.auto_archive.enabled);
    assert_eq!(loaded.auto_archive.days, 30);
    assert!(loaded.tools.mcp_resources);
    assert!(!loaded.tools.present_files);
}

#[test]
fn example_binds_the_formerly_boundary_sections_to_the_typed_schema() {
    let loaded = Config::load(&[example_path()]).expect("example document loads");

    // [notifications] active block: the channel is off; the four listed events
    // are on. feedback_reply/disk_low keep their Go built-in true, while sound
    // and the phone channel stay off.
    assert!(!loaded.notifications.enabled);
    assert!(loaded.notifications.turn_done);
    assert!(loaded.notifications.approval_request);
    assert!(loaded.notifications.ask_request);
    assert!(loaded.notifications.feedback_reply);
    assert!(loaded.notifications.disk_low);
    assert!(!loaded.notifications.sound);
    assert!(!loaded.notifications.phone.enabled);
    assert!(!loaded.notifications.phone.approval);
    assert!(!loaded.notifications.phone.input);
    assert!(!loaded.notifications.phone.error);

    // [skills], `auto_submit` and [statusline] are commented samples in the
    // example, so the typed schema carries their built-in zero values.
    assert!(loaded.skills.paths.is_empty());
    assert!(loaded.skills.excluded_paths.is_empty());
    assert!(loaded.skills.disabled_skills.is_empty());
    assert!(!loaded.skills.disable_implicit_invocation);
    assert!(!loaded.skills.suppress_warnings);
    assert_eq!(loaded.skills.max_depth, 0);

    assert!(!loaded.auto_submit);
    assert_eq!(loaded.statusline.command, "");
}

#[test]
fn project_layer_cannot_set_auto_submit_or_statusline() {
    // project_scope.go:204-206 holds auto_submit; load_project.go:19,30,41
    // holds [statusline]. A checked-in file can move neither.
    let dir = temp_dir();
    let user = write(
        &dir,
        "user.toml",
        r#"
auto_submit = true

[statusline]
command = "user-line.sh"
"#,
    );
    let project = write(
        &dir,
        "project.toml",
        r#"
auto_submit = false

[statusline]
command = "./repo-script.sh"
"#,
    );

    let loaded = Config::load(&[user, project]).expect("layered load");
    assert!(loaded.load_warnings.is_empty());

    assert!(loaded.auto_submit);
    assert_eq!(loaded.statusline.command, "user-line.sh");
}
