//! The typed configuration surface and its built-in defaults.
//!
//! Keys outside this slice — at the top level and inside every table — decode
//! through untouched: the reference decoder ignores unknown keys the same way
//! (docs/contracts/config.md §1, §2).

use std::collections::BTreeMap;
use std::sync::Arc;

use serde::Deserialize;

use crate::agent::AgentSection;
use crate::attachments::AttachmentsSection;
use crate::auto_archive::AutoArchiveSection;
use crate::browser::BrowserSection;
use crate::cli::CliSection;
use crate::desktop::{DesktopSection, TelemetrySection};
use crate::environment::EnvironmentSection;
use crate::lsp::LspSection;
use crate::memory::MemorySection;
use crate::merge::EntrySource;
use crate::mods::ModsSection;
use crate::network::NetworkSection;
use crate::notifications::NotificationsSection;
use crate::observability::ObservabilitySection;
use crate::peers::PeersSection;
use crate::plugin::PluginEntry;
use crate::progress_watch::ProgressWatchSection;
use crate::provider::ProviderEntry;
use crate::remote::RemoteBook;
use crate::sandbox::{PermissionsSection, SandboxSection};
use crate::secrets::SecretsSection;
use crate::serve::ServeSection;
use crate::skills::SkillsSection;
use crate::statusline::StatuslineSection;
use crate::tools::ToolsSection;
use crate::ui::UiSection;
use crate::unparsed::UnparsedFile;

/// The config schema marker a fresh file carries (pricing.go freshConfigVersion).
pub const FRESH_CONFIG_VERSION: i64 = 12;

/// The model a fresh install answers with (config.go Default).
pub const DEFAULT_DEFAULT_MODEL: &str = "deepseek-flash";

/// The credentials store a fresh install uses (credentials.go
/// CredentialsStoreAuto).
pub const CREDENTIALS_STORE_AUTO: &str = "auto";

/// Where `[agent].system_prompt_file` came from (load.go `systemPromptFileSource`).
/// Runtime provenance only: never decoded from a config file.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum SystemPromptFileSource {
    /// No layer declared the file, and no backfill ran.
    #[default]
    Unknown,
    /// The user config declared the file (or a recovered snapshot carries one).
    User,
}

/// [billing]: the display currency. A provider's frozen list-price currency is
/// independent of this, so switching display never rewrites a rate.
#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
#[serde(default)]
pub struct BillingSection {
    /// Empty follows the desktop/CLI language.
    pub display_currency: String,
}

/// The runtime configuration. Every table is `#[serde(default)]` so an absent
/// table keeps its built-in default.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default)]
pub struct Config {
    pub config_version: i64,
    /// Provider name (→ its default model) or "provider/model".
    pub default_model: String,
    /// Top-level `language`: raw ui/model language tag; empty = auto-detect.
    pub language: String,
    pub credentials_store: String,
    /// CLI ask: commit a multi-question batch once its last question is answered.
    /// User/global only (project_scope.go:204-206).
    pub auto_submit: bool,
    pub ui: UiSection,
    pub cli: CliSection,
    pub desktop: DesktopSection,
    /// User-global: a project file never opts a user into reporting.
    pub telemetry: TelemetrySection,
    pub agent: AgentSection,
    pub providers: Vec<ProviderEntry>,
    pub tools: ToolsSection,
    pub permissions: PermissionsSection,
    pub sandbox: SandboxSection,
    pub plugins: Vec<PluginEntry>,
    pub billing: BillingSection,
    pub serve: ServeSection,
    /// [secrets]: the credential-protection toggles the read tools and the
    /// child environment answer to. User-global — a workspace file never arms.
    pub secrets: SecretsSection,
    pub memory: MemorySection,
    pub lsp: LspSection,
    pub browser: BrowserSection,
    pub attachments: AttachmentsSection,
    pub environment: EnvironmentSection,
    pub remote: RemoteBook,
    pub peers: PeersSection,
    pub observability: ObservabilitySection,
    pub mods: ModsSection,
    pub progress_watch: ProgressWatchSection,
    pub auto_archive: AutoArchiveSection,
    pub network: NetworkSection,
    pub notifications: NotificationsSection,
    pub skills: SkillsSection,
    /// [statusline]: custom status-line command. User/global only.
    pub statusline: StatuslineSection,
    /// `[bot]`: the 1.x IM gateway's settings (config.go Bot). This build
    /// decodes the table but does not act on it; it is carried so a whole-file
    /// rewrite by 0.x does not switch the gateway off and erase its
    /// allowlists (passthrough.go renderPassthroughTable).
    pub bot: BTreeMap<String, toml::Value>,
    /// [storage]: relocation targets keyed by root id. User-global — a
    /// workspace file never gets to set it (load_project.go userGlobals).
    pub storage: BTreeMap<String, String>,
    /// Problems recorded while layers were applied. A malformed file is
    /// skipped with a warning, never fatal (load.go: bad TOML never fails the
    /// load). Not part of the TOML surface.
    #[serde(skip)]
    pub load_warnings: Vec<String>,
    /// The file this edit-load recovered from, when the held values are
    /// defaults rather than the file's own (unparsed.go Config.Unparsed). Not
    /// part of the TOML surface.
    #[serde(skip)]
    pub edit_load_error: Option<UnparsedFile>,
    /// Expansion-only workspace `.env` values mounted at root load
    /// (load.go `setExpansionEnv`). Never decoded from a config file.
    #[serde(skip)]
    pub expansion_env: Arc<BTreeMap<String, String>>,
    /// Winning source per merged provider name (load.go `mergeTOMLProviders`
    /// `providerSources`). Runtime provenance only.
    #[serde(skip)]
    pub provider_sources: BTreeMap<String, EntrySource>,
    /// Project entries a same-named user entry displaced
    /// (load.go `shadowedProjectProviders`). Runtime provenance only.
    #[serde(skip)]
    pub shadowed_project_providers: Vec<ProviderEntry>,
    /// Stale project `default_model` held aside when it resolves to no provider
    /// but the user default does (load.go `restoreUnresolvableProjectDefaultModel`).
    /// In-memory only; the project file is untouched.
    #[serde(skip)]
    pub ignored_project_default_model: String,
    /// Where `[agent].system_prompt_file` came from (load.go `systemPromptFileSource`).
    #[serde(skip)]
    pub system_prompt_file_source: SystemPromptFileSource,
    /// Whether a retired `max_steps` / `planner_max_steps` was present and
    /// stripped by the load normalizer (load.go `normalizeLegacyAgentStepLimits`).
    #[serde(skip)]
    pub ignored_legacy_step_limits: bool,
    /// The `--effort` flag layer (CONFIG-001), applied when a model resolves.
    /// Never decoded from TOML.
    #[serde(skip)]
    pub effort_override: Option<String>,
}

impl Default for Config {
    fn default() -> Self {
        Self::builtin_defaults()
    }
}

impl Config {
    /// The built-in defaults (config.go Default): the fresh-install identity
    /// and the presentation defaults. Every layer merges over this.
    pub fn builtin_defaults() -> Self {
        Self {
            config_version: FRESH_CONFIG_VERSION,
            default_model: DEFAULT_DEFAULT_MODEL.to_owned(),
            language: String::new(),
            credentials_store: CREDENTIALS_STORE_AUTO.to_owned(),
            auto_submit: false,
            ui: UiSection::default(),
            cli: CliSection::default(),
            desktop: DesktopSection::default(),
            telemetry: TelemetrySection::default(),
            agent: AgentSection::default(),
            providers: Vec::new(),
            tools: ToolsSection::default(),
            permissions: PermissionsSection::default(),
            sandbox: SandboxSection::default(),
            plugins: Vec::new(),
            billing: BillingSection::default(),
            serve: ServeSection::default(),
            secrets: SecretsSection::default(),
            memory: MemorySection::default(),
            lsp: LspSection::default(),
            browser: BrowserSection::default(),
            attachments: AttachmentsSection::default(),
            environment: EnvironmentSection::default(),
            remote: RemoteBook::default(),
            peers: PeersSection::default(),
            observability: ObservabilitySection::default(),
            mods: ModsSection::default(),
            progress_watch: ProgressWatchSection::default(),
            auto_archive: AutoArchiveSection::default(),
            network: NetworkSection::default(),
            notifications: NotificationsSection::default(),
            skills: SkillsSection::default(),
            statusline: StatuslineSection::default(),
            bot: BTreeMap::new(),
            storage: BTreeMap::new(),
            load_warnings: Vec::new(),
            edit_load_error: None,
            expansion_env: Arc::new(BTreeMap::new()),
            provider_sources: BTreeMap::new(),
            shadowed_project_providers: Vec::new(),
            ignored_project_default_model: String::new(),
            system_prompt_file_source: SystemPromptFileSource::Unknown,
            ignored_legacy_step_limits: false,
            effort_override: None,
        }
    }

    pub fn memory_proactive(&self) -> &'static str {
        match self.memory.proactive.trim().to_ascii_lowercase().as_str() {
            "auto" => "auto",
            "off" => "off",
            _ => "ask",
        }
    }

    /// Mounts the workspace `.env` expansion map onto this config and shares it
    /// with every plugin entry (load.go `setExpansionEnv:234`). An absent map
    /// clears the carrier. The expansion values are never folded into a plugin's
    /// declared `env` map; they resolve `${VAR}` references at launch only.
    pub fn set_expansion_env(&mut self, env: Option<&BTreeMap<String, String>>) {
        let map = env.cloned().unwrap_or_default();
        if map.is_empty() {
            self.expansion_env = Arc::new(BTreeMap::new());
            for plugin in &mut self.plugins {
                plugin.expansion_env = None;
            }
        } else {
            let arc = Arc::new(map);
            self.expansion_env = arc.clone();
            for plugin in &mut self.plugins {
                plugin.expansion_env = Some(arc.clone());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{CREDENTIALS_STORE_AUTO, Config, DEFAULT_DEFAULT_MODEL, FRESH_CONFIG_VERSION};
    use crate::agent::DEFAULT_SYSTEM_PROMPT;
    use crate::serve::AuthMode;
    use serde::Deserialize;

    #[test]
    fn builtin_defaults_match_the_frozen_surface() {
        // config.md §2, value for value.
        let defaults = Config::builtin_defaults();
        assert_eq!(defaults.config_version, FRESH_CONFIG_VERSION);
        assert_eq!(defaults.config_version, 12);
        assert_eq!(defaults.default_model, DEFAULT_DEFAULT_MODEL);
        assert_eq!(defaults.default_model, "deepseek-flash");
        assert_eq!(defaults.credentials_store, CREDENTIALS_STORE_AUTO);
        assert_eq!(defaults.credentials_store, "auto");
        assert_eq!(defaults.language, "");
        assert_eq!(defaults.ui.theme, "auto");
        assert!(defaults.ui.show_turn_usage);
        assert!(defaults.ui.show_changed_files);
        // config.go:1318 Default(): Desktop{ConversationWidth: "standard"}.
        assert_eq!(defaults.desktop.conversation_width, "standard");
        assert_eq!(defaults.agent.system_prompt, DEFAULT_SYSTEM_PROMPT);
        assert_eq!(defaults.agent.max_steps, 0);
        assert_eq!(defaults.agent.planner_max_steps, 0);
        assert_eq!(defaults.agent.auto_plan, "off");
        assert_eq!(defaults.agent.compact_ratio, 0.90);
        assert_eq!(defaults.agent.max_subagent_depth, 8);
        assert_eq!(defaults.agent.max_provider_retries, 10);
        assert_eq!(defaults.agent.max_subagent_concurrency, 0);
        assert_eq!(defaults.agent.max_parallel_writers, 0);
        assert_eq!(defaults.agent.subagent_claims, "optimistic");
        assert_eq!(defaults.agent.write_lease, "optimistic");
        assert_eq!(defaults.agent.plan_approval, "ask");
        assert_eq!(defaults.agent.default_mode, "normal");
        assert_eq!(defaults.permissions.mode, "ask");
        assert!(defaults.sandbox.network);
        assert_eq!(defaults.sandbox.host_authorities, vec!["ssh_agent"]);
        assert!(defaults.tools.present_files);
        assert_eq!(defaults.serve.auth_mode, AuthMode::None);
        assert!(defaults.storage.is_empty());
        assert!(defaults.load_warnings.is_empty());
        assert!(defaults.providers.is_empty());
        assert!(defaults.plugins.is_empty());
        assert!(defaults.billing.display_currency.is_empty());
        assert_eq!(defaults.memory.pinned_budget_chars, 0);
        assert_eq!(defaults.memory.recall_limit, 0);
        assert_eq!(defaults.memory.recall_max_chars, 0);
        assert_eq!(defaults.memory_proactive(), "ask");
    }

    /// CONFIG-002: the passthrough table decodes untouched and a whole-file
    /// render writes it back, so a 0.x rewrite cannot switch off a 1.x gateway
    /// that shares this file.
    #[test]
    fn the_bot_passthrough_table_decodes_and_renders_back() {
        let text = r#"
[bot]
enabled = true
app_id = "cli_1"
app_secret_env = "FEISHU_APP_SECRET"

[bot.allow]
chats = ["oc_1"]
"#;
        let config: Config = toml::from_str(text).expect("bot table decodes");
        assert_eq!(
            config.bot.get("enabled").and_then(toml::Value::as_bool),
            Some(true)
        );
        assert_eq!(
            config
                .bot
                .get("app_secret_env")
                .and_then(toml::Value::as_str),
            Some("FEISHU_APP_SECRET")
        );
        let rendered = crate::render_scope::render_toml_for_scope(
            &config,
            crate::render_scope::RenderScope::User,
            "/u/config.toml",
        );
        assert!(
            rendered.contains("[bot]\n"),
            "render drops [bot]:\n{rendered}"
        );
        assert!(rendered.contains("app_secret_env = \"FEISHU_APP_SECRET\""));
        let round_trip: Config = toml::from_str(&rendered).expect("render stays parseable");
        assert_eq!(round_trip.bot, config.bot);
    }

    #[test]
    fn serde_default_matches_builtin_defaults() {
        // An empty document decodes to the same defaults, so a load from empty
        // files behaves like a load from no files (default_test.go covers the
        // same claim one field at a time).
        assert_eq!(
            Config::deserialize(toml::Value::Table(toml::Table::new())).ok(),
            Some(Config::builtin_defaults())
        );
    }

    #[test]
    fn the_shipped_sections_decode_from_their_tables() {
        let config: Config = toml::from_str(
            r#"
config_version = 12
default_model = "gateway/my-model"
language = "zh"
credentials_store = "auto"

[ui]
theme = "dark"
cursor_shape = "block"

[desktop]
theme = "light"
conversation_width = "full"

[telemetry]
cli_metrics = "on"

[agent]
system_prompt = "be terse"
compact_ratio = 0.85

[tools]
bash_timeout_seconds = 30
present_files = false

[permissions]
mode = "deny"
deny = ["Bash(rm -rf *)"]

[sandbox]
network = false
host_authorities = ["ssh_agent", "docker"]

[billing]
display_currency = "USD"

[secrets]
protect_sensitive_files = true

[memory]
pinned_budget_chars = 1200
recall_limit = 6
recall_max_chars = 3000
proactive = "auto"
"#,
        )
        .expect("document decodes");
        assert_eq!(config.default_model, "gateway/my-model");
        assert_eq!(config.ui.theme, "dark");
        assert_eq!(config.ui.cursor_shape(), "block");
        assert_eq!(config.desktop_theme(), "light");
        assert_eq!(config.desktop.conversation_width(), "full");
        assert_eq!(config.telemetry.mode(), "on");
        assert_eq!(config.agent.system_prompt, "be terse");
        assert_eq!(config.agent.compact_ratio, 0.85);
        assert_eq!(config.tools.bash_timeout_seconds(), 30);
        assert!(!config.tools.present_files);
        assert_eq!(config.permissions.mode(), "deny");
        assert_eq!(config.permissions.deny, vec!["Bash(rm -rf *)"]);
        assert!(!config.sandbox.network);
        assert_eq!(config.sandbox.host_authorities.len(), 2);
        assert_eq!(config.billing.display_currency, "USD");
        assert!(config.secrets.protect_sensitive_files);
        assert_eq!(config.memory.pinned_budget_chars, 1200);
        assert_eq!(config.memory.recall_limit, 6);
        assert_eq!(config.memory.recall_max_chars, 3000);
        assert_eq!(config.memory_proactive(), "auto");
    }

    #[test]
    fn memory_proactive_normalizes_unknown_values_to_ask() {
        for (raw, expected) in [
            ("", "ask"),
            (" ASK ", "ask"),
            ("Auto", "auto"),
            ("off", "off"),
            ("unknown", "ask"),
        ] {
            let config: Config = toml::from_str(&format!("[memory]\nproactive = {raw:?}\n"))
                .expect("memory document decodes");
            assert_eq!(config.memory_proactive(), expected);
        }
    }

    #[test]
    fn a_secrets_section_decodes_from_toml() {
        // config.md §8: each carried key decodes on its own and leaves the
        // other untouched; a key this slice does not model passes through
        // without disturbing either.
        let config: Config = toml::from_str("[secrets]\nprotect_sensitive_files = true\n")
            .expect("secrets document decodes");
        assert!(config.secrets.protect_sensitive_files);
        assert!(!config.secrets.filter_subprocess_env);
        let config: Config = toml::from_str("[secrets]\nfilter_subprocess_env = true\n")
            .expect("secrets document decodes");
        assert!(config.secrets.filter_subprocess_env);
        assert!(!config.secrets.protect_sensitive_files);
        let config: Config = toml::from_str("[secrets]\nprotect_credential_files = false\n")
            .expect("unknown secrets key decodes");
        assert!(!config.secrets.protect_sensitive_files);
        assert!(!config.secrets.filter_subprocess_env);
    }

    #[test]
    fn a_table_where_an_array_of_tables_belongs_is_a_type_error() {
        // The reference surfaces the same refusal: `providers` is a slice, so
        // a table cannot decode onto it.
        let config: Result<Config, _> = toml::from_str("[providers]\nname = \"x\"\n");
        assert!(config.is_err());
    }

    #[test]
    fn unknown_keys_pass_through_silently() {
        // config.md §1: an unknown key is ignored, never a warning.
        let config: Config = toml::from_str(
            r#"
totally_unknown = "x"
[serve]
also_unknown = 3
[agent]
unknown_agent_key = true
[desktop.appearance]
future_zoom = 1.2
"#,
        )
        .expect("unknown keys decode");
        assert!(config.load_warnings.is_empty());
        assert_eq!(config.agent.compact_ratio, 0.90);
        assert_eq!(
            config.desktop.appearance,
            crate::desktop::AppearanceSection::default()
        );
    }
}
