//! The schema's declared keys, as a keyed table registry.
//!
//! The save-by-patch path needs to tell a key the config schema knows from one
//! only the user's file holds (`preserve.go knownKeysAt`). The reference reads
//! it off the Go type with reflection; here the same information is the field
//! list of the typed sections `LayerDelta` decodes. The registry is deliberately
//! explicit: `layer_delta` derives its names from these structs, and
//! `known_keys::tests` fails when the render writes a key a table named here
//! does not declare. The render is the oracle because it authors that file.
//!
//! A table not named here answers `None`, and the patch falls back to the
//! rendered tree for that path, so an unported section never turns a known
//! key into an "unknown" one by accident.

use crate::toml_doc::TomlPath;

/// The top-level keys `config.go:21-88` declares (docs/contracts/config.md §1).
pub const TOP_LEVEL_KEYS: &[&str] = &[
    "config_version",
    "default_model",
    "language",
    "credentials_store",
    "ui",
    "cli",
    "desktop",
    "billing",
    "telemetry",
    "notifications",
    "progress_watch",
    "auto_archive",
    "agent",
    "providers",
    "tools",
    "permissions",
    "sandbox",
    "network",
    "environment",
    "plugins",
    "skills",
    "memory",
    "statusline",
    "lsp",
    "browser",
    "bot",
    "serve",
    "attachments",
    "secrets",
    "remote",
    "auto_submit",
    "peers",
    "observability",
    "mods",
    "storage",
];

const UI_KEYS: &[&str] = &[
    "theme",
    "theme_style",
    "shortcut_layout",
    "close_behavior",
    "show_reasoning",
    "show_turn_usage",
    "show_changed_files",
    "feedback_level_notices",
    "fold_turn_work",
    "show_receipt",
    "cursor_shape",
    "commandmode",
];

const CLI_KEYS: &[&str] = &["update_channel", "diff_formatter", "diff_fences"];

const DESKTOP_KEYS: &[&str] = &[
    "telemetry",
    "metrics",
    "tray",
    "language",
    "currency",
    "theme",
    "theme_style",
    "theme_pack",
    "terminal_theme",
    "close_behavior",
    "display_mode",
    "conversation_width",
    "status_bar_style",
    "status_bar_items",
    "default_tool_approval_mode",
    "check_updates",
    "update_channel",
    "update_mode",
    "provider_access",
    "pinned_version",
    "welcomed",
    "expand_thinking",
    "reasoning_display_mode",
    "provider_health_checks",
    "session_ref_tokens",
    "surface_slots",
    "external_opener",
    "editor",
    "appearance",
];

const APPEARANCE_KEYS: &[&str] = &[
    "width_percent",
    "zoom",
    "read_size",
    "text_size",
    "font_ui",
    "font_mono",
    "wallpaper",
];

const WALLPAPER_KEYS: &[&str] = &[
    "file",
    "kind",
    "title",
    "audio",
    "audios",
    "audio_volumes",
    "audio_loops",
    "layers",
    "scene_width",
    "scene_height",
    "parallax",
    "muted",
    "volume",
    "opacity",
    "dim",
    "focus_x",
    "focus_y",
];

const WALLPAPER_LAYER_KEYS: &[&str] = &["file", "x", "y", "w", "h", "alpha", "effects"];

const TELEMETRY_KEYS: &[&str] = &["cli_metrics"];

const BILLING_KEYS: &[&str] = &["display_currency"];

const NOTIFICATIONS_KEYS: &[&str] = &[
    "enabled",
    "turn_done",
    "approval_request",
    "ask_request",
    "feedback_reply",
    "disk_low",
    "sound",
    "phone",
];

const PHONE_KEYS: &[&str] = &["enabled", "approval", "input", "error"];

const PROGRESS_WATCH_KEYS: &[&str] =
    &["pause", "rounds", "token_multiple", "perseveration_retries"];

const AUTO_ARCHIVE_KEYS: &[&str] = &["enabled", "days"];

const AGENT_KEYS: &[&str] = &[
    "system_prompt",
    "system_prompt_file",
    "max_steps",
    "planner_max_steps",
    "temperature",
    "planner_model",
    "title_model",
    "guardian_model",
    "guardian_temperature",
    "recovery_model",
    "subagent_model",
    "subagent_models",
    "vision_model",
    "web_search_model",
    "triage_model",
    "decision_model",
    "advisor_model",
    "screen_external_content",
    "subagent_effort",
    "subagent_efforts",
    "max_subagent_depth",
    "max_side_sessions",
    "max_queued_inputs",
    "max_provider_retries",
    "goal_token_budget",
    "max_subagent_concurrency",
    "max_parallel_writers",
    "subagent_claims",
    "write_lease",
    "plan_approval",
    "default_mode",
    "goal_auto_retry",
    "write_lease_max_wait_minutes",
    "output_style",
    "auto_plan",
    "reasoning_language",
    "turn_narration",
    "auto_plan_classifier",
    "compact_ratio",
    "checkpoint_ceiling_ratio",
    "embedded_diff_detection",
    "plan_mode_read_only_commands",
    "persona",
    "ask_timeout_seconds",
];

const PERSONA_KEYS: &[&str] = &["prefix", "suffix", "include_runtime_context"];

const TOOLS_KEYS: &[&str] = &[
    "enabled",
    "disabled",
    "bash_timeout_seconds",
    "mcp_startup_timeout_seconds",
    "mcp_call_timeout_seconds",
    "protect_changed_files",
    "browser_tools",
    "setting_tool",
    "mcp_resources",
    "present_files",
    "video_url_passthrough",
    "mcp_load",
    "shell",
    "system_one",
    "background_jobs",
    "web_search_backends",
    "searxng_url",
    "web_search_paid_allowed",
    "web_fetch_backends",
    "web_fetch_paid_allowed",
];

const SHELL_KEYS: &[&str] = &["prefer", "path", "args", "env"];

const PERMISSIONS_KEYS: &[&str] = &[
    "mode",
    "allow",
    "ask",
    "deny",
    "allow_dynamic_bash",
    "ask_on_external_origin",
];

const SANDBOX_KEYS: &[&str] = &[
    "workspace_root",
    "allow_write",
    "forbid_read",
    "bash",
    "windows_integrity",
    "network",
    "host_authorities",
    "allow_devices",
    "allowed_domains",
    "denied_domains",
    "egress_unlisted",
];

const SERVE_KEYS: &[&str] = &[
    "auth_mode",
    "token",
    "password_hash",
    "behind_proxy",
    "share_port",
    "remember_paired_devices",
];

const SECRETS_KEYS: &[&str] = &["filter_subprocess_env", "protect_sensitive_files"];

const MEMORY_KEYS: &[&str] = &[
    "pinned_budget_chars",
    "recall_limit",
    "recall_max_chars",
    "proactive",
];

const LSP_KEYS: &[&str] = &["enabled", "servers"];

const LSP_SERVER_KEYS: &[&str] = &[
    "command",
    "args",
    "env",
    "language_id",
    "extensions",
    "install_hint",
];

const BROWSER_KEYS: &[&str] = &["enabled", "executable", "headless"];

const ATTACHMENTS_KEYS: &[&str] = &["max_stream_bytes"];

const ENVIRONMENT_KEYS: &[&str] = &["enabled", "offline", "tools"];

const REMOTE_KEYS: &[&str] = &["import_ssh_config", "hosts"];

const REMOTE_HOST_KEYS: &[&str] = &[
    "name",
    "kind",
    "distro",
    "host",
    "port",
    "user",
    "identity_file",
    "passphrase_env",
    "password_env",
    "proxy_jump",
    "workspace",
    "workspaces",
    "serve_install",
    "provider",
    "use_ssh_config",
    "forwards",
    "disabled",
];

const REMOTE_FORWARD_KEYS: &[&str] = &["type", "bind", "target"];

const PEERS_KEYS: &[&str] = &[
    "enabled",
    "dispatch",
    "release_projects",
    "max_dispatch_depth",
    "max_dispatched_sessions",
    "open_nested",
];

const OBSERVABILITY_KEYS: &[&str] = &["otlp"];

const OTLP_KEYS: &[&str] = &[
    "enabled",
    "endpoint",
    "header_name",
    "header_env",
    "service_name",
];

const MODS_KEYS: &[&str] = &[
    "enabled",
    "hook_budget_ms",
    "context_bytes",
    "context_blocks",
    "messages_max",
    "submit_per_turn",
    "submit_bytes",
];

const NETWORK_KEYS: &[&str] = &["dns", "doh", "proxy_mode", "proxy_url", "no_proxy", "proxy"];

const NETWORK_PROXY_KEYS: &[&str] = &["type", "server", "port", "username", "password"];

/// The declared `[network]` keys, for an import that has to name a field it
/// drops. The registry stays the one place the schema is spelled.
pub(crate) fn network_keys() -> &'static [&'static str] {
    NETWORK_KEYS
}

/// The declared `[[plugins]]` keys, for the v1-era import.
pub(crate) fn plugin_keys() -> &'static [&'static str] {
    PLUGIN_KEYS
}

/// The declared `[[providers]]` keys, for the v1-era import.
pub(crate) fn provider_keys() -> &'static [&'static str] {
    PROVIDER_KEYS
}

/// The declared `[providers.price]` / `[providers.prices.<model>]` keys.
pub(crate) fn pricing_keys() -> &'static [&'static str] {
    PRICING_KEYS
}

const SKILLS_KEYS: &[&str] = &[
    "paths",
    "excluded_paths",
    "disabled_skills",
    "disable_implicit_invocation",
    "suppress_warnings",
    "max_depth",
];

const STATUSLINE_KEYS: &[&str] = &["command"];

const PROVIDER_KEYS: &[&str] = &[
    "name",
    "display_name",
    "kind",
    "base_url",
    "chat_url",
    "request_url",
    "model",
    "models",
    "model_aliases",
    "hide_model_prefix",
    "models_url",
    "default",
    "api_key_env",
    "preset_id",
    "preset_version",
    "headers",
    "extra_body",
    "auth_header",
    "responses_mode",
    "responses_stateful",
    "balance_format",
    "balance_url",
    "context_window",
    "max_output_tokens",
    "perseveration_retries",
    "price",
    "prices",
    "billing_currency",
    "billing_mode",
    "thinking",
    "effort",
    "vision",
    "vision_models",
    "video_models",
    "video_protocol",
    "vision_detail",
    "web_search",
    "reasoning_protocol",
    "supported_efforts",
    "default_effort",
    "model_overrides",
    "no_proxy",
    "cache_ttl_minutes",
    "idle_timeout_seconds",
];

const PRICING_KEYS: &[&str] = &[
    "cache_hit",
    "input",
    "output",
    "currency",
    "source_url",
    "checked",
];

const PROVIDER_MODEL_OVERRIDE_KEYS: &[&str] = &[
    "reasoning_protocol",
    "supported_efforts",
    "default_effort",
    "vision",
    "context_window",
    "max_output_tokens",
];

const PLUGIN_KEYS: &[&str] = &[
    "name",
    "type",
    "command",
    "args",
    "env",
    "url",
    "headers",
    "disabled_tools",
    "startup_timeout_seconds",
    "call_timeout_seconds",
    "tool_timeout_seconds",
    "oauth_allow_missing_pkce_metadata",
    "concurrency",
    "auto_start",
    "load",
    "tier",
];

/// A sentinel list: every key under this table is user data, not schema.
pub const ANY_KEYS: &[&str] = &["*"];

fn segment_matches(segments: &[&str], pattern: &[&str]) -> bool {
    segments.len() == pattern.len()
        && segments
            .iter()
            .zip(pattern.iter())
            .all(|(left, right)| left == right)
}

/// Addresses whose declared keys nobody enumerates: any name is accepted.
const OPEN_TABLES: &[&[&str]] = &[
    &["storage"],
    &["bot"],
    &["providers", "prices"],
    &["providers", "extra_body"],
    &["providers", "headers"],
    &["providers", "model_aliases"],
    &["plugins", "env"],
    &["plugins", "headers"],
    &["plugins", "tool_timeout_seconds"],
    &["tools", "mcp_load"],
    &["environment", "tools"],
    &["desktop", "surface_slots"],
    &["agent", "subagent_models"],
    &["agent", "subagent_efforts"],
];

/// Each typed table address and the key set it declares. Order is free: no two
/// rows address the same path.
const TYPED_TABLES: &[(&[&str], &[&str])] = &[
    (&["ui"], UI_KEYS),
    (&["cli"], CLI_KEYS),
    (&["desktop"], DESKTOP_KEYS),
    (&["desktop", "appearance"], APPEARANCE_KEYS),
    (&["desktop", "appearance", "wallpaper"], WALLPAPER_KEYS),
    (&["telemetry"], TELEMETRY_KEYS),
    (&["billing"], BILLING_KEYS),
    (&["notifications"], NOTIFICATIONS_KEYS),
    (&["notifications", "phone"], PHONE_KEYS),
    (&["progress_watch"], PROGRESS_WATCH_KEYS),
    (&["auto_archive"], AUTO_ARCHIVE_KEYS),
    (&["agent"], AGENT_KEYS),
    (&["agent", "persona"], PERSONA_KEYS),
    (&["providers"], PROVIDER_KEYS),
    (&["providers", "price"], PRICING_KEYS),
    (&["tools"], TOOLS_KEYS),
    (&["tools", "shell"], SHELL_KEYS),
    (&["permissions"], PERMISSIONS_KEYS),
    (&["sandbox"], SANDBOX_KEYS),
    (&["network"], NETWORK_KEYS),
    (&["network", "proxy"], NETWORK_PROXY_KEYS),
    (&["environment"], ENVIRONMENT_KEYS),
    (&["plugins"], PLUGIN_KEYS),
    (&["skills"], SKILLS_KEYS),
    (&["memory"], MEMORY_KEYS),
    (&["statusline"], STATUSLINE_KEYS),
    (&["lsp"], LSP_KEYS),
    (&["lsp", "servers"], LSP_SERVER_KEYS),
    (&["browser"], BROWSER_KEYS),
    (&["serve"], SERVE_KEYS),
    (&["attachments"], ATTACHMENTS_KEYS),
    (&["secrets"], SECRETS_KEYS),
    (&["remote"], REMOTE_KEYS),
    (&["remote", "hosts"], REMOTE_HOST_KEYS),
    (&["remote", "hosts", "forwards"], REMOTE_FORWARD_KEYS),
    (&["peers"], PEERS_KEYS),
    (&["observability"], OBSERVABILITY_KEYS),
    (&["observability", "otlp"], OTLP_KEYS),
    (&["mods"], MODS_KEYS),
];

/// The declared keys of the table `path` addresses, `None` when the table is
/// outside the typed surface (the caller then falls back to its render tree).
pub fn known_keys_at(path: &TomlPath) -> Option<&'static [&'static str]> {
    let segments = path.segment_keys();
    let in_element = !path.last_elem().is_empty();
    if segments.is_empty() {
        return Some(TOP_LEVEL_KEYS);
    }
    if in_element {
        return match segments.as_slice() {
            ["providers"] => Some(PROVIDER_KEYS),
            ["plugins"] => Some(PLUGIN_KEYS),
            ["lsp", "servers"] => Some(LSP_SERVER_KEYS),
            ["remote", "hosts"] => Some(REMOTE_HOST_KEYS),
            ["remote", "hosts", "forwards"] => Some(REMOTE_FORWARD_KEYS),
            ["providers", "model_overrides"] => Some(PROVIDER_MODEL_OVERRIDE_KEYS),
            ["desktop", "appearance", "wallpaper", "layers"] => Some(WALLPAPER_LAYER_KEYS),
            _ => None,
        };
    }
    let keys = segments.as_slice();
    if OPEN_TABLES.iter().any(|table| segment_matches(keys, table)) {
        return Some(ANY_KEYS);
    }
    TYPED_TABLES
        .iter()
        .find(|table| segment_matches(keys, table.0))
        .map(|table| table.1)
}

/// Whether `key` is declared at `path`; `None` means the table is unported.
pub fn key_is_known(path: &TomlPath, key: &str) -> Option<bool> {
    known_keys_at(path).map(|keys| keys == ANY_KEYS || keys.contains(&key))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::RenderScope;
    use crate::render_scope::render_toml_for_scope;

    #[test]
    fn the_top_level_registry_is_the_frozen_inventory() {
        assert_eq!(TOP_LEVEL_KEYS.len(), 35, "config.go:21-88 declares 35 keys");
        assert!(TOP_LEVEL_KEYS.contains(&"bot"));
    }

    #[test]
    fn provider_and_plugin_registries_are_the_reference_entry_surfaces() {
        // §8.24 audits provider_entry.go:28-135 as 44 keys; plugin kinds have
        // their own 16-key surface. A registry that drifts from the typed
        // entry would silently turn an unknown field into a known one.
        assert_eq!(PROVIDER_KEYS.len(), 44);
        assert_eq!(PLUGIN_KEYS.len(), 16);
        assert_eq!(PRICING_KEYS.len(), 6);
    }

    #[test]
    fn array_entries_are_recognised_by_element_identity() {
        let root = TomlPath::default();
        let providers = root.child("providers");
        assert_eq!(known_keys_at(&providers), Some(PROVIDER_KEYS));
        let element = providers.element("name=p1");
        assert_eq!(known_keys_at(&element), Some(PROVIDER_KEYS));
        assert_eq!(key_is_known(&element, "price"), Some(true));
        assert_eq!(key_is_known(&element, "future_key"), Some(false));
        let price = element.child("price");
        assert_eq!(known_keys_at(&price), Some(PRICING_KEYS));
    }

    #[test]
    fn storage_and_bot_admit_any_key() {
        let root = TomlPath::default();
        assert_eq!(key_is_known(&root.child("storage"), "home"), Some(true));
        assert_eq!(key_is_known(&root.child("bot"), "enabled"), Some(true));
        assert_eq!(key_is_known(&root.child("ui"), "future"), Some(false));
        assert_eq!(key_is_known(&root.child("unported"), "x"), None);
    }

    #[test]
    fn the_forwards_table_declares_the_kind_line_the_renderer_writes() {
        let element = TomlPath::default()
            .child("remote")
            .child("hosts")
            .child("forwards")
            .element("#0");
        for key in ["type", "bind", "target"] {
            assert_eq!(key_is_known(&element, key), Some(true), "{key}");
        }
        assert_eq!(key_is_known(&element, "future_key"), Some(false));
    }

    #[test]
    fn a_forward_kind_line_is_schema_known_at_the_scope_that_renders_none() {
        // A project file never renders `[remote]`, so the render tree cannot
        // vouch for a key there; only the registry can, and it answers for
        // every scope because the patch consults it before the render.
        let config = remote_fixture();
        let element = TomlPath::default()
            .child("remote")
            .child("hosts")
            .child("forwards")
            .element("#0");
        assert_eq!(key_is_known(&element, "type"), Some(true));
        let user = render_toml_for_scope(&config, RenderScope::User, "");
        let project = render_toml_for_scope(&config, RenderScope::Project, "");
        assert!(user.contains("[[remote.hosts.forwards]]"));
        assert!(!project.contains("[[remote.hosts.forwards]]"));
    }

    /// A book entry carrying every field the `[remote]` renderer writes, so the
    /// render under it is the field list the registry has to match.
    fn remote_fixture() -> crate::Config {
        let mut config = crate::Config::default();
        config
            .remote
            .upsert(crate::remote::RemoteHostEntry {
                name: "prod".to_owned(),
                kind: crate::remote::REMOTE_KIND_SSH.to_owned(),
                host: "example.com".to_owned(),
                port: 2222,
                user: "deploy".to_owned(),
                identity_file: "/home/me/.ssh/id_ed25519".to_owned(),
                passphrase_env: "PROD_PASSPHRASE".to_owned(),
                password_env: "PROD_PASSWORD".to_owned(),
                proxy_jump: "bastion".to_owned(),
                workspace: "/srv/api".to_owned(),
                workspaces: vec!["/srv/worker".to_owned()],
                serve_install: "npm".to_owned(),
                provider: crate::remote::REMOTE_PROVIDER_REMOTE.to_owned(),
                use_ssh_config: true,
                forwards: vec![
                    crate::remote::RemoteForwardEntry {
                        r#type: "local".to_owned(),
                        bind: "127.0.0.1:1080".to_owned(),
                        target: "localhost:80".to_owned(),
                    },
                    crate::remote::RemoteForwardEntry {
                        r#type: "remote".to_owned(),
                        bind: "1081".to_owned(),
                        target: "localhost:81".to_owned(),
                    },
                ],
                disabled: true,
                ..crate::remote::RemoteHostEntry::default()
            })
            .expect("fixture entry validates");
        config
    }

    #[test]
    fn every_key_the_renderer_writes_is_declared_by_the_registry() {
        let offenders = render_keys_outside_registry(&remote_fixture());
        assert!(
            offenders.is_empty(),
            "renderer keys the registry omits: {}",
            offenders.join(", ")
        );
    }

    #[test]
    fn the_documented_example_renders_only_declared_keys() {
        // The example is the crate's widest documented surface, so its render
        // checks the other named tables the way the fixture checks `[remote]`.
        let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../../reasonix.example.toml");
        let config = crate::Config::load(&[path]).expect("example document loads");
        let offenders = render_keys_outside_registry(&config);
        assert!(
            offenders.is_empty(),
            "renderer keys the registry omits: {}",
            offenders.join(", ")
        );
    }

    /// Keys the render writes under a table the registry names that the registry
    /// does not declare — the drift direction a copied field list loses.
    fn render_keys_outside_registry(config: &crate::Config) -> Vec<String> {
        let text = render_toml_for_scope(config, RenderScope::User, "");
        let doc = crate::toml_doc::parse_toml_doc(&text).expect("render parses as a document");
        let mut offenders = Vec::new();
        for block in &doc.blocks {
            let elem = block.path.last_elem();
            let table = if elem.is_empty() {
                block.path.header()
            } else {
                format!("{}[{elem}]", block.path.header())
            };
            for key in &block.keys {
                if key_is_known(&block.path, &key.key) == Some(false) {
                    offenders.push(format!("{table} = {}", key.key));
                }
            }
        }
        offenders
    }
}
