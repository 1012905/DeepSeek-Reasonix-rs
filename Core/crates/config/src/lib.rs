//! TOML configuration: the schema, built-in defaults, layering, and the path
//! roots every other crate resolves through.
//!
//! Parity target: `internal/contract/config` plus `reasonix.example.toml` —
//! every key, default, precedence rule, and unknown-key behavior matches the
//! reference. The frozen inventory is `docs/contracts/config.md`.
//!
//! Scope of this slice: the config surface the host reads to build a runtime —
//! the section schema with its built-in defaults and normalization matrices
//! (CONFIG-003/004), layered user → project loading with the user-globals rule
//! (CONFIG-001/002/008), provider and plugin merge by name with positional
//! decode isolation (CONFIG-007), model resolution and validation (CONFIG-005),
//! atomic config writes with the symlink policy, and the storage roots with
//! their env pins and relocation (CONFIG-022).
//!
//! Vendor rates are never restated here: the price book lives in
//! `reasonix_contract::pricing`, and this crate reads it through the
//! current-rate and superseded-rate accessors (CONFIG-017).

#![forbid(unsafe_code)]

pub mod agent;
pub mod apikey_env;
pub mod attachments;
pub mod auto_archive;
pub mod background_jobs;
pub mod backup;
pub mod browser;
pub mod capability_activation;
pub mod ccswitch;
pub mod chat_model;
pub mod claude_json;
pub mod cli;
pub mod credential_env;
pub mod credential_resolve;
pub mod credential_source;
pub mod credentials;
pub mod delta;
pub mod desktop;
pub mod dotenv;
pub mod edit_load;
pub mod edit_lock;
pub mod effort;
pub mod environment;
pub mod flags;
pub mod guard;
pub mod import;
pub mod known_keys;
pub mod language;
pub mod legacy;
pub mod legacy_keyring;
pub mod legacy_providers;
pub mod legacy_toml;
pub mod lkg;
pub mod load;
pub mod lsp;
pub mod mcp;
pub mod memory;
pub mod merge;
pub mod migration;
pub mod model;
pub mod model_mode;
pub mod mods;
pub mod mutator;
pub mod network;
pub mod notifications;
pub mod observability;
pub mod paths;
pub mod peers;
pub mod plugin;
pub mod plugin_install;
pub mod plugin_packages;
pub mod posture;
pub mod preserve;
pub mod preset_upgrade;
pub mod pricing;
pub mod program_store;
pub mod programs;
pub mod progress_watch;
pub mod project_grants;
pub mod provider;
pub mod provider_kept_keys;
pub mod provider_presets;
pub mod provider_write;
pub mod remote;
pub mod render_scope;
pub mod rescue;
pub mod resolve;
pub mod retired;
pub mod roles;
pub mod root_load;
pub mod roots;
pub mod sandbox;
pub mod save;
pub mod secrets;
pub mod serve;
pub mod skills;
pub mod statusline;
pub mod storage;
pub mod support;
pub mod surgery;
pub mod system_one;
pub mod toml_doc;
pub mod toml_lex;
pub mod tools;
pub mod ui;
pub mod unparsed;
pub mod urlparts;
pub mod wallet_format;
pub mod web_access;
pub mod workspace_grants;
pub mod workspace_roots;
pub mod write;

pub use agent::{
    AgentSection, DEFAULT_SYSTEM_PROMPT, TURN_NARRATION_BRIEF, TURN_NARRATION_DETAILED,
    default_plan_mode, default_system_prompt, normalize_reasoning_language,
    normalize_turn_narration,
};
pub use apikey_env::{
    CredentialSlotError, PRIVATE_SLOT_PREFIX, PRIVATE_SLOT_SUFFIX, api_key_env_for,
    free_api_key_env_for, is_private_credential_slot,
};
pub use attachments::AttachmentsSection;
pub use auto_archive::AutoArchiveSection;
pub use background_jobs::BackgroundJobsSection;
pub use browser::BrowserSection;
pub use chat_model::is_likely_chat_model;
pub use claude_json::{CLAUDE_JSON_FILE, ClaudeMcpError, load_claude_mcp, load_claude_mcp_strict};
pub use cli::CliSection;
pub use credential_env::credential_env_names_from_config;
pub use credential_resolve::{
    CredentialResolver, resolve_provider_credentials, resolve_root_provider_credentials,
};
pub use credential_source::{
    CredentialResolution, CredentialSource, CredentialSourceKind, credential_source_candidates,
    env_file_value, infer_credential_source, same_credential_source, shadowed_credential_sources,
};
pub use credentials::{
    CREDENTIAL_CLEARED_PREFIX, CredentialError, CredentialStoreMode, credential_cleared_line_key,
    credential_line_key, credential_store_revision, env_file_has_cleared_key, env_file_has_value,
    format_credential_line, is_credential_key, normalize_credential_store_mode,
    parse_credential_lines, read_credential_file_lines, remove_credential_from_file,
    set_credential, store_credentials_in_file, write_credential_file_lines,
};
pub use desktop::{
    AppearanceSection, DesktopSection, TEXT_SIZE_MAX, TEXT_SIZE_MIN, TelemetrySection,
    WIDTH_PERCENT_DEFAULT, WIDTH_PERCENT_MAX, WIDTH_PERCENT_MIN, WallpaperSection,
    WallpaperSectionLayer, ZOOM_MAX, ZOOM_MIN, ZOOM_STEP, default_status_bar_items,
    normalize_cli_update_channel, normalize_desktop_update_channel, normalize_tool_approval_mode,
};
pub use dotenv::{
    DotEnvError, DotEnvFile, ExistingDotEnvKey, LoadedDotEnv, RootDotEnv, detect_duplicate_keys,
    is_project_dot_env_control_key, load_dot_env_file_as, load_dot_env_for_root, marshal_dot_env,
    parse_dot_env, project_dot_env_for_expansion, project_dot_env_values, read_dot_env_file,
};
pub use edit_load::{bring_config_forward, normalize_config_for_edit};
pub use edit_lock::{
    CONFIG_EDIT_LOCK_TIMEOUT, ConfigEditLocks, ConfigEditTarget, EditLockError,
    acquire_config_edit_lock, config_edit_lock_identity, config_edit_lock_path,
    config_edit_lock_registry_dir, config_edit_lock_registry_dir_for, config_edit_path_key,
    lock_config_files_edits,
};
pub use environment::EnvironmentSection;
pub use flags::FlagOverrides;
pub use guard::{
    BackupEntryRecord, BackupRecord, CoexistenceReport, GuardError, GuardState, ProbeEntry,
    ProbeReport, ReadOnlyReason, SchemaVerdict, assert_root_writable, assess_schema,
    backup_before_migration, coexistence_notice_pending, mark_coexistence_notice_shown,
    probe_coexistence, probe_root, restore_backup,
};
pub use import::{
    Category, ImportError, ImportOptions, ImportReport, ItemOutcome, PlanItem, detected_sources,
    detected_sources_in, plan_import, run_import,
};
pub use language::normalize_language;
pub use legacy::{
    LegacyConfig, LegacyMcpServer, anonymous_mcp_name, is_official_deepseek_openai_endpoint,
    legacy_plugins, migrate_legacy_base_url, normalize_transport, parse_legacy_config,
    parse_legacy_mcp_spec, read_legacy_config,
};
pub use legacy_providers::{
    normalize_legacy_mimo_custom_providers, normalize_legacy_provider_models,
};
pub use legacy_toml::{LegacyTomlImport, import_legacy_toml_text, read_legacy_toml};
pub use lkg::{
    LkgError, LkgRecovery, LkgSource, load_last_known_good_user_config, recover_user_config,
};
pub use load::ConfigError;
pub use lsp::{LspSection, LspServer};
pub use mcp::{
    MCP_JSON_FILE, McpJsonError, apply_entry_to_server, merge_mcp_json, parse_mcp_servers_json,
    read_mcp_json_raw, remove_mcp_json_server, upsert_mcp_json_server, validate_plugin,
};
pub use memory::{MemoryConfigError, MemorySection, load_memory_proactive, save_memory_proactive};
pub use merge::{
    DeclaredLists, EntrySource, MergedProviders, decode_declared_lists, isolate_providers,
    merge_plugins, merge_providers,
};
pub use migration::{McpGlobalMigrationResult, MigrationResult};
pub use model::{BillingSection, Config, FRESH_CONFIG_VERSION, SystemPromptFileSource};
pub use mods::ModsSection;
pub use mutator::MutatorError;
pub use network::{
    NetworkConfigError, NetworkProxySection, NetworkSection, NetworkSettings, NoProxyTable,
    ProxyMode, ProxyRoute, ProxyScheme, ProxySpec, ProxyTarget, ProxyUrl, parse_proxy_url,
    redact_proxy_url,
};
pub use notifications::{NotificationsSection, PhoneNotificationsSection};
pub use observability::{ObservabilitySection, OtlpSection};
pub use paths::{
    auto_workspace_dir, cache_dir, delivery_worktree_dir, expand_vars, locks_dir, memory_lock_dir,
    reasonix_home_dir, reasonix_state_dir, remote_known_hosts_path, remote_state_dir,
    repair_mutation_lock_dir, user_config_path, user_credentials_path, workspace_lease_dir,
};
pub use peers::PeersSection;
pub use plugin::{PluginEntry, PluginSource, normalize_plugin_command_line};
pub use plugin_install::{
    InstallStateError, InstalledPackageSet, InstalledPluginEntry, InstalledState,
    load_installed_packages, load_installed_state, overlay_installed_packages_for_root,
};
pub use plugin_packages::{
    InstalledPackage, PackageMcpServer, PackageOverlay, merge_installed_packages,
};
pub use posture::{
    DESKTOP_POSTURE_RELEASED_FILE, PostureError, desktop_posture_marker_body,
    desktop_posture_marker_path, desktop_posture_released, mark_desktop_posture_released,
    release_shipped_desktop_posture,
};
pub use preset_upgrade::upgrade_shipped_presets;
pub use pricing::{
    BILLING_SPLIT_CONFIG_VERSION, DEEPSEEK_FLASH_MODEL, DEEPSEEK_PRICING_RESET_CONFIG_VERSION,
    DEEPSEEK_PRO_MODEL, LAST_UPGRADE_CONFIG_VERSION, RETIRED_AUTO_PLAN_CONFIG_VERSION,
    UpgradeError, WINDOWS_BASH_SANDBOX_DEFAULT_CONFIG_VERSION,
    apply_user_config_upgrades_on_startup, apply_versioned_gates, apply_versioned_upgrades,
    backfill_deep_seek_official_prices, deep_seek_official_prices_for_currency,
    freeze_provider_billing_currencies, is_known_official_pricing,
    is_standard_deep_seek_provider_template, mark_persisted_deep_seek_official_pricing,
    migrate_billing_display_currency, normalize_deep_seek_pricing_currency,
    normalize_display_currency, normalize_retired_auto_plan,
    reset_official_provider_pricing_defaults, reset_windows_bash_sandbox_default_on_upgrade,
    same_pricing, should_mark_windows_bash_sandbox_default_upgrade,
};
pub use program_store::{ProgramApprovalStore, ProgramStoreError};
pub use programs::{
    KIND_BROWSER, KIND_HOOKS, KIND_LAYA_PYTHON, KIND_LSP, KIND_RG_PATH, KIND_SHELL_PATH,
    ProgramApproval, ProgramError, ProgramFile, ProgramStore, ProjectProgram, current_digest,
    declaration_body, env_summary, named_words,
};
pub use progress_watch::ProgressWatchSection;
pub use provider::{ProviderEntry, ProviderModelOverride, is_valid_credential_key};
pub use provider_write::{
    ExtraBodyError, extra_body_from_json, remove_provider_table, render_provider_entry,
    upsert_provider_table,
};
pub use remote::{RemoteBook, RemoteForwardEntry, RemoteHostEntry};
pub use render_scope::RenderScope;
pub use resolve::{ModelError, ResolvedModel, unconfigured_entry, unconfigured_ref};
pub use retired::{
    RETIRED_KEY_SETS, RetiredKeySet, RetiredMigration, strip_all_retired_keys, strip_toml_key_lines,
};
pub use roles::{
    Answers, OverrideDeclaration, OverrideScope, Role, RoleOverride, RolesError, answers_for_kind,
    clear_subagent_override, clear_subagent_override_file, resolve_subagent_model, role_models,
    role_overrides, set_role_model, subagent_model_keys, subagent_override,
};
pub use root_load::{load_for_root_read_only, merge_root_mcp_sources};
pub use roots::{
    LOCK_DIRS, ROOT_TABLE, RootEnv, RootId, STATE_ROOT_ENTRIES, StorageError, StorageRoot,
    same_path, state_root_entries_early_moves_left,
};
pub use sandbox::{PermissionLists, PermissionsSection, SandboxSection};
pub use save::SaveError;
pub use secrets::SecretsSection;
pub use serve::{AuthMode, ServeSection, host_serve_section};
pub use skills::SkillsSection;
pub use statusline::StatuslineSection;
pub use support::{SUPPORT_ITEMS, migrate_support_data};
pub use system_one::{LayaSection, SystemOneSection};
pub use toml_doc::parse_toml_doc;
pub use tools::{ShellSection, ToolsSection};
pub use ui::UiSection;
pub use unparsed::{
    RECOVERED_DEFAULTS, RECOVERED_SNAPSHOT, RepairError, UnparsedFile, as_unparsed_file,
    as_unparsed_json, last_key_at, line_at, line_of_offset, position_at, read_config_text,
    repair_escapes, repair_unparsed_config,
};
pub use workspace_grants::{
    GrantError, GrantStore, ProjectGrant, Rule, WorkspaceTrust, append_missing, parse_rule,
    validate_allow_rules,
};
pub use workspace_roots::{
    USER_SKILLS_DIR_NAME, VettedExtraRoots, WorkspaceRootError, WorkspaceRootRefusal,
    folder_grant_refusal, forbid_read_roots_for_root, forbidden_roots_for_root,
    session_allow_write_roots, session_write_roots, vet_extra_root, vet_readable_root,
    vetted_extra_roots, write_roots_before_extras,
};
pub use write::{
    WriteError, config_file_perm, resolve_config_read_path, resolve_config_write_path,
    write_config_file,
};
