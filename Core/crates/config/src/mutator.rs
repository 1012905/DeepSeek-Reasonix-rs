//! In-memory mutator face (CONFIG-026, config.md §15.1–§15.2; `edit.go` and the
//! per-domain small mutator files).
//!
//! Every mutator changes only the in-memory [`Config`]; disk writes, source
//! resolution and locking stay wip (CONFIG-027/029/031). Errors are typed: the
//! variant carries a stable `ident` mirroring the Go `Err*` sentinel, and the
//! Display string is the reference message verbatim, with `%q`/`%v`/`%d`
//! filled in.

pub mod desktop;
pub mod provider;

use thiserror::Error;

use crate::agent::PersonaSection;
use crate::model::Config;
use crate::network::NetworkConfigError;
use crate::notifications::NotificationsSection;
use crate::urlparts;

/// Typed mutator error. `ident` is the stable sentinel/kind for callers that
/// match on the Go `Err*` names; the Display message is the frozen wording.
#[derive(Debug, Error)]
pub enum MutatorError {
    #[error(transparent)]
    Network(#[from] NetworkConfigError),

    #[error("set default: empty name")]
    EmptyDefaultName,

    #[error("set default: no such model {name:?} (configured: {configured})")]
    NoSuchModel { name: String, configured: String },

    #[error("automatic plan mode has been retired; use Plan Mode explicitly")]
    AutoPlanRetired,

    #[error("default_mode {mode:?}: want normal or plan")]
    DefaultModeInvalid { mode: String },

    #[error("permission mode {mode:?}: must be ask|allow|deny")]
    PermissionModeInvalid { mode: String },

    #[error("unknown permission list {list:?} (want allow|ask|deny)")]
    UnknownPermissionList { list: String },

    #[error("invalid permission rule {rule:?} (want \"ToolName\" or \"ToolName(glob)\")")]
    InvalidPermissionRule { rule: String },

    #[error("skill path: empty path")]
    SkillPathEmpty,

    #[error(
        "skill name {name:?}: use Unicode letters or numbers and '_', '-', '.', 1-64 characters, starting alphanumeric"
    )]
    SkillNameInvalid { name: String },

    #[error("reasoning language {lang:?}: must be auto|zh|en")]
    ReasoningLanguageInvalid { lang: String },

    #[error("language {lang:?}: must be auto|en|zh")]
    LanguageInvalid { lang: String },

    #[error("desktop language {lang:?}: must be auto|en|zh")]
    DesktopLanguageInvalid { lang: String },

    #[error(
        "compact ratio outside the open window fraction range: {value} must be above {lo} and below {hi}"
    )]
    CompactRatioRange { value: f64, lo: f64, hi: f64 },

    #[error("share port out of range: use 0 or a port between {lo} and {hi}")]
    SharePortOutOfRange { lo: i64, hi: i64 },

    #[error(
        "session reference limit out of range: tokens must be 0 (default) or between {lo} and {hi}, not {n}"
    )]
    SessionRefTokensOutOfRange { lo: i64, hi: i64, n: i64 },

    #[error(
        "ask timeout out of range: {raw:?} is not a whole number of seconds (0 or {lo} to {hi})"
    )]
    AskTimeoutNotWhole { raw: String, lo: i64, hi: i64 },

    #[error("ask timeout out of range: seconds must be 0 (off) or between {lo} and {hi}, not {n}")]
    AskTimeoutOutOfRange { lo: i64, hi: i64, n: i64 },

    #[error("memory.proactive {mode:?}: must be ask|auto|off")]
    MemoryProactiveInvalid { mode: String },

    #[error("shell prefer {prefer:?}: must be auto|bash|powershell|pwsh")]
    ShellPreferInvalid { prefer: String },

    #[error("mcp load: server name is required")]
    MCPLoadNameRequired,

    #[error("mcp load {name:?}: want {always:?} or {deferred:?}")]
    MCPLoadInvalid {
        name: String,
        always: String,
        deferred: String,
    },

    #[error("plan_mode_read_only_commands: command entries must be non-empty")]
    PlanModeReadOnlyCommandEmpty,

    #[error("subagent_models: entry {entry:?} must be non-empty")]
    SubagentModelsEmpty { entry: String },

    #[error("subagent_efforts: entry {entry:?} must be non-empty")]
    SubagentEffortsEmpty { entry: String },

    #[error("auto archive setting out of range: days must be between 1 and {max}")]
    AutoArchiveOutOfRange { max: i64 },

    #[error("progress watch setting out of range: rounds must be between 1 and {max}")]
    ProgressWatchRoundsOutOfRange { max: i64 },

    #[error("progress watch setting out of range: token_multiple must be between 1 and {max}")]
    ProgressWatchMultipleOutOfRange { max: i64 },

    #[error("persona is too large: prefix and suffix must each be at most 32 KiB")]
    PersonaTooLarge,

    #[error("otlp endpoint must be an http or https URL with a host")]
    OtlpEndpointInvalid,

    #[error("otlp endpoint must not carry credentials, a query or a fragment")]
    OtlpEndpointCredentials,

    #[error("otlp header name is not a plain HTTP header name")]
    OtlpHeaderInvalid,

    #[error("otlp header_env must be an OTEL_* or REASONIX_OTEL_* variable")]
    OtlpHeaderEnvInvalid,

    #[error("unknown web backend {name:?}")]
    WebBackendUnknown { name: String },

    #[error(
        "searxng_url must be an http(s) address with a host, without credentials, query or fragment"
    )]
    BadSearxngUrl,

    #[error("{0}")]
    Provider(provider::ProviderError),

    #[error("{0}")]
    Plugin(provider::PluginError),

    #[error("{0}")]
    Desktop(desktop::DesktopError),
}

impl From<provider::ProviderError> for MutatorError {
    fn from(value: provider::ProviderError) -> Self {
        Self::Provider(value)
    }
}

impl From<provider::PluginError> for MutatorError {
    fn from(value: provider::PluginError) -> Self {
        Self::Plugin(value)
    }
}

impl From<desktop::DesktopError> for MutatorError {
    fn from(value: desktop::DesktopError) -> Self {
        Self::Desktop(value)
    }
}

impl MutatorError {
    /// Stable Go sentinel/kind identifier for matching and reports.
    pub fn ident(&self) -> &'static str {
        match self {
            Self::EmptyDefaultName => "EmptyDefaultName",
            Self::NoSuchModel { .. } => "NoSuchModel",
            Self::AutoPlanRetired => "AutoPlanRetired",
            Self::DefaultModeInvalid { .. } => "DefaultModeInvalid",
            Self::PermissionModeInvalid { .. } => "PermissionModeInvalid",
            Self::UnknownPermissionList { .. } => "UnknownPermissionList",
            Self::InvalidPermissionRule { .. } => "InvalidPermissionRule",
            Self::SkillPathEmpty => "SkillPathEmpty",
            Self::SkillNameInvalid { .. } => "SkillNameInvalid",
            Self::ReasoningLanguageInvalid { .. } => "ReasoningLanguageInvalid",
            Self::LanguageInvalid { .. } => "LanguageInvalid",
            Self::DesktopLanguageInvalid { .. } => "DesktopLanguageInvalid",
            Self::MemoryProactiveInvalid { .. } => "MemoryProactiveInvalid",
            Self::ShellPreferInvalid { .. } => "ShellPreferInvalid",
            Self::MCPLoadNameRequired => "MCPLoadNameRequired",
            Self::MCPLoadInvalid { .. } => "MCPLoadInvalid",
            Self::PlanModeReadOnlyCommandEmpty => "PlanModeReadOnlyCommandEmpty",
            Self::SubagentModelsEmpty { .. } => "SubagentModelsEmpty",
            Self::SubagentEffortsEmpty { .. } => "SubagentEffortsEmpty",
            Self::CompactRatioRange { .. }
            | Self::SharePortOutOfRange { .. }
            | Self::SessionRefTokensOutOfRange { .. }
            | Self::AskTimeoutNotWhole { .. }
            | Self::AskTimeoutOutOfRange { .. }
            | Self::AutoArchiveOutOfRange { .. }
            | Self::ProgressWatchRoundsOutOfRange { .. }
            | Self::ProgressWatchMultipleOutOfRange { .. }
            | Self::PersonaTooLarge
            | Self::OtlpEndpointInvalid
            | Self::OtlpEndpointCredentials
            | Self::OtlpHeaderInvalid
            | Self::OtlpHeaderEnvInvalid
            | Self::WebBackendUnknown { .. }
            | Self::BadSearxngUrl
            | Self::Provider(_)
            | Self::Plugin(_)
            | Self::Desktop(_)
            | Self::Network(_) => self.sentinel_ident(),
        }
    }

    /// The half of the `ident` table whose name is not the variant's own kind:
    /// the Go `Err*`/`Unknown*` sentinel variables and the errors whose ident
    /// belongs to the wrapped value. Both matches list the whole enum, so a new
    /// variant is a compile error until it is placed in one half.
    fn sentinel_ident(&self) -> &'static str {
        match self {
            Self::CompactRatioRange { .. } => "ErrCompactRatioRange",
            Self::SharePortOutOfRange { .. } => "ErrSharePortOutOfRange",
            Self::SessionRefTokensOutOfRange { .. } => "ErrSessionRefTokensOutOfRange",
            Self::AskTimeoutNotWhole { .. } => "ErrAskTimeoutOutOfRange",
            Self::AskTimeoutOutOfRange { .. } => "ErrAskTimeoutOutOfRange",
            Self::AutoArchiveOutOfRange { .. } => "ErrAutoArchiveOutOfRange",
            Self::ProgressWatchRoundsOutOfRange { .. } => "ErrProgressWatchOutOfRange",
            Self::ProgressWatchMultipleOutOfRange { .. } => "ErrProgressWatchOutOfRange",
            Self::PersonaTooLarge => "ErrPersonaTooLarge",
            Self::OtlpEndpointInvalid => "ErrOTLPEndpointInvalid",
            Self::OtlpEndpointCredentials => "ErrOTLPEndpointCredentials",
            Self::OtlpHeaderInvalid => "ErrOTLPHeaderInvalid",
            Self::OtlpHeaderEnvInvalid => "ErrOTLPHeaderEnvInvalid",
            Self::WebBackendUnknown { .. } => "UnknownWebBackendError",
            Self::BadSearxngUrl => "ErrBadSearxngURL",
            Self::Provider(e) => e.ident(),
            Self::Plugin(e) => e.ident(),
            Self::Desktop(e) => e.ident(),
            Self::Network(_) => "NetworkConfigInvalid",
            Self::EmptyDefaultName
            | Self::NoSuchModel { .. }
            | Self::AutoPlanRetired
            | Self::DefaultModeInvalid { .. }
            | Self::PermissionModeInvalid { .. }
            | Self::UnknownPermissionList { .. }
            | Self::InvalidPermissionRule { .. }
            | Self::SkillPathEmpty
            | Self::SkillNameInvalid { .. }
            | Self::ReasoningLanguageInvalid { .. }
            | Self::LanguageInvalid { .. }
            | Self::DesktopLanguageInvalid { .. }
            | Self::MemoryProactiveInvalid { .. }
            | Self::ShellPreferInvalid { .. }
            | Self::MCPLoadNameRequired
            | Self::MCPLoadInvalid { .. }
            | Self::PlanModeReadOnlyCommandEmpty
            | Self::SubagentModelsEmpty { .. }
            | Self::SubagentEffortsEmpty { .. } => {
                unreachable!("ident answers these before routing here")
            }
        }
    }
}

/// Shared bounds from the reference (small mutator file headers).
pub mod bounds {
    pub const COMPACT_RATIO_MIN: f64 = 0.0;
    pub const COMPACT_RATIO_MAX: f64 = 1.0;
    pub const SHARE_PORT_MIN: i64 = 1024;
    pub const SHARE_PORT_MAX: i64 = 65535;
    pub const SESSION_REF_TOKENS_MIN: i64 = 500;
    pub const SESSION_REF_TOKENS_MAX: i64 = 200_000;
    /// `DefaultSessionRefTokens` (`session_ref_tokens.go:20`): what an unset or
    /// zero `desktop.session_ref_tokens` reads as.
    pub const SESSION_REF_TOKENS_DEFAULT: i64 = 8_000;
    pub const ASK_TIMEOUT_MIN: i64 = 10;
    pub const ASK_TIMEOUT_MAX: i64 = 86_400;
    /// `DefaultAskTimeoutSeconds` (`ask_timeout.go:13`): the on-state the pane's
    /// reset arms a fresh timeout with.
    pub const ASK_TIMEOUT_DEFAULT: i64 = 300;
    pub const AUTO_ARCHIVE_MAX_DAYS: i64 = 3_650;
    pub const PROGRESS_WATCH_MAX: i64 = 1_000;
    pub const PERSONA_HALF_LIMIT_BYTES: usize = 32 * 1024;
    /// `maxPersonaTotalBytes` (`persona.go:25`): two permitted halves must not
    /// become an unbounded whole.
    pub const PERSONA_TOTAL_LIMIT_BYTES: usize = 64 * 1024;
    /// The cap `control.SaveModsSettings` admits (`mods.go:106`); 0 keeps
    /// Claude Code's own 10 s.
    pub const MODS_HOOK_BUDGET_MAX_MS: i64 = 55_000;
}

// ---------------------------------------------------------------------------
// Agent section validators.
// ---------------------------------------------------------------------------

/// Normalizes `default_mode`: only `normal` and `plan` are accepted
/// (`default_mode.go:16-26`).
pub fn normalize_default_mode(raw: &str) -> Result<&'static str, MutatorError> {
    match raw.trim().to_lowercase().as_str() {
        "normal" => Ok("normal"),
        "plan" => Ok("plan"),
        other => Err(MutatorError::DefaultModeInvalid {
            mode: other.to_owned(),
        }),
    }
}

/// Validates the open-window compact ratio `(0.0, 1.0)` (`edit_compaction.go:27-33`).
pub fn validate_compact_ratio(ratio: f64) -> Result<(), MutatorError> {
    if ratio > bounds::COMPACT_RATIO_MIN && ratio < bounds::COMPACT_RATIO_MAX {
        Ok(())
    } else {
        Err(MutatorError::CompactRatioRange {
            value: ratio,
            lo: bounds::COMPACT_RATIO_MIN,
            hi: bounds::COMPACT_RATIO_MAX,
        })
    }
}

/// Validates `reasoning_language`: auto|zh|en, with the model-following
/// aliases resolving to auto (`edit.go:203-215`).
pub fn normalize_reasoning_language(raw: &str) -> Result<String, MutatorError> {
    match raw.trim().to_lowercase().as_str() {
        "" | "auto" | "follow" | "conversation" | "detect" | "default" | "model"
        | "model-default" | "model_default" | "provider" => Ok(String::new()),
        "zh" | "cn" | "chinese" | "中文" => Ok("zh".to_owned()),
        "en" | "english" => Ok("en".to_owned()),
        other => Err(MutatorError::ReasoningLanguageInvalid {
            lang: other.to_owned(),
        }),
    }
}

/// Validates the top-level `language`: auto|en|zh (`edit.go:186-199`).
pub fn normalize_language(raw: &str) -> Result<String, MutatorError> {
    match raw.trim().to_lowercase().as_str() {
        "" | "auto" => Ok(String::new()),
        "en" => Ok("en".to_owned()),
        "zh" => Ok("zh".to_owned()),
        other => Err(MutatorError::LanguageInvalid {
            lang: other.to_owned(),
        }),
    }
}

/// Validates a `subagent_models` entry: the model key must not be blank
/// (`edit.go:326-330`).
pub fn validate_subagent_models(
    map: &std::collections::BTreeMap<String, String>,
) -> Result<(), MutatorError> {
    map.keys()
        .find(|entry| entry.trim().is_empty())
        .map(|entry| {
            Err(MutatorError::SubagentModelsEmpty {
                entry: entry.clone(),
            })
        })
        .unwrap_or(Ok(()))
}

/// Validates a `subagent_efforts` entry: the role key must not be blank
/// (`edit.go:332-336`).
pub fn validate_subagent_efforts(
    map: &std::collections::BTreeMap<String, String>,
) -> Result<(), MutatorError> {
    map.keys()
        .find(|entry| entry.trim().is_empty())
        .map(|entry| {
            Err(MutatorError::SubagentEffortsEmpty {
                entry: entry.clone(),
            })
        })
        .unwrap_or(Ok(()))
}

/// Parses one permission rule: `ToolName`, `ToolName(glob)`, or the legacy
/// `ToolName=literal` (`permrule.go:26-48`). Only an empty tool name rejects.
pub fn parse_permission_rule(rule: &str) -> Result<(), MutatorError> {
    let trimmed = rule.trim();
    if trimmed.is_empty() {
        return Err(MutatorError::InvalidPermissionRule {
            rule: rule.to_owned(),
        });
    }
    let eq = trimmed.find('=');
    let paren = trimmed.find('(');
    if let Some(eq) = eq
        && eq > 0
        && match paren {
            None => true,
            Some(p) => eq < p,
        }
    {
        let tool = trimmed[..eq].trim();
        return (!tool.is_empty()).then_some(()).ok_or_else(|| {
            MutatorError::InvalidPermissionRule {
                rule: rule.to_owned(),
            }
        });
    }
    if let Some(open) = paren
        && trimmed.ends_with(')')
    {
        let tool = trimmed[..open].trim();
        return (!tool.is_empty()).then_some(()).ok_or_else(|| {
            MutatorError::InvalidPermissionRule {
                rule: rule.to_owned(),
            }
        });
    }
    Ok(())
}

/// Resolves which permission list a mutator targets (`edit.go:521-532`).
pub fn permission_list<'a>(
    config: &'a mut Config,
    list: &str,
) -> Result<&'a mut Vec<String>, MutatorError> {
    match list.trim().to_lowercase().as_str() {
        "allow" => Ok(&mut config.permissions.allow),
        "ask" => Ok(&mut config.permissions.ask),
        "deny" => Ok(&mut config.permissions.deny),
        other => Err(MutatorError::UnknownPermissionList {
            list: other.to_owned(),
        }),
    }
}

// ---------------------------------------------------------------------------
// Config mutators wired to the modeled schema.
// ---------------------------------------------------------------------------

impl Config {
    /// Writes `agent.default_mode` (`default_mode.go`).
    pub fn set_default_mode(&mut self, mode: &str) -> Result<(), MutatorError> {
        self.agent.default_mode = normalize_default_mode(mode)?.to_owned();
        Ok(())
    }

    /// Writes `agent.compact_ratio` (`edit_compaction.go`).
    pub fn set_compact_ratio(&mut self, ratio: f64) -> Result<(), MutatorError> {
        validate_compact_ratio(ratio)?;
        self.agent.compact_ratio = ratio;
        Ok(())
    }

    /// Writes top-level `language` (`edit.go:186-199`). Pricing backfill after
    /// normalization is a platform-side wip.
    pub fn set_language(&mut self, lang: &str) -> Result<(), MutatorError> {
        self.language = normalize_language(lang)?;
        Ok(())
    }

    /// Writes `agent.reasoning_language` (`edit.go:203-215`).
    pub fn set_reasoning_language(&mut self, lang: &str) -> Result<(), MutatorError> {
        self.agent.reasoning_language = normalize_reasoning_language(lang)?;
        Ok(())
    }

    /// Writes `permissions.mode` (`edit.go:473-481`).
    pub fn set_permission_mode(&mut self, mode: &str) -> Result<(), MutatorError> {
        match mode.trim().to_lowercase().as_str() {
            "ask" | "allow" | "deny" => self.permissions.mode = mode.trim().to_lowercase(),
            other => {
                return Err(MutatorError::PermissionModeInvalid {
                    mode: other.to_owned(),
                });
            }
        }
        Ok(())
    }

    /// Appends one rule to a permission list; duplicates are a no-op
    /// (`edit.go:486-500`).
    pub fn add_permission_rule(&mut self, list: &str, rule: &str) -> Result<(), MutatorError> {
        parse_permission_rule(rule)?;
        let rules = permission_list(self, list)?;
        let rule = rule.trim().to_owned();
        if !rules.contains(&rule) {
            rules.push(rule);
        }
        Ok(())
    }

    /// Removes the first exact match from a list; reports whether something
    /// changed (`edit.go:504-517`).
    pub fn remove_permission_rule(&mut self, list: &str, rule: &str) -> Result<bool, MutatorError> {
        let rules = permission_list(self, list)?;
        let Some(pos) = rules.iter().position(|existing| existing == rule) else {
            return Ok(false);
        };
        rules.remove(pos);
        Ok(true)
    }

    /// Records a `[tools.mcp_load]` mode; an empty mode clears the override
    /// (`mcp_load.go:62-83`).
    pub fn set_mcp_load(&mut self, name: &str, mode: &str) -> Result<(), MutatorError> {
        let name = name.trim();
        if name.is_empty() {
            return Err(MutatorError::MCPLoadNameRequired);
        }
        match mode.trim().to_lowercase().as_str() {
            "" => {
                self.tools.mcp_load.remove(name);
            }
            "deferred" => {
                self.tools
                    .mcp_load
                    .insert(name.to_owned(), "deferred".to_owned());
            }
            "always" => {
                self.tools
                    .mcp_load
                    .insert(name.to_owned(), "always".to_owned());
            }
            other => {
                return Err(MutatorError::MCPLoadInvalid {
                    name: other.to_owned(),
                    always: "always".to_owned(),
                    deferred: "deferred".to_owned(),
                });
            }
        }
        Ok(())
    }

    /// Toggles a tool in the disabled list; blank names are a no-op
    /// (`tools_disabled.go:26-39`).
    pub fn set_tool_disabled(&mut self, name: &str, disabled: bool) {
        let name = name.trim().to_owned();
        if name.is_empty() {
            return;
        }
        let present = self.tools.disabled.iter().any(|existing| existing == &name);
        match (disabled, present) {
            (true, false) => self.tools.disabled.push(name),
            (false, true) => self.tools.disabled.retain(|existing| existing != &name),
            _ => {}
        }
        self.tools.disabled.sort();
    }

    /// Writes `tools.browser_tools` (`browser_settings.go:31-38`): the reference
    /// stores an explicit value so the switch reads apart from the absent key,
    /// which `BrowserToolsEnabled` resolves to on.
    pub fn set_browser_tools(&mut self, enabled: bool) {
        self.tools.browser_tools = Some(enabled);
    }

    /// Writes `tools.present_files` (`present_files_settings.go:20`).
    pub fn set_present_files(&mut self, enabled: bool) {
        self.tools.present_files = enabled;
    }

    /// Writes `tools.shell` (`edit_shell.go:12-29`): the prefer through the one
    /// table the validator has, and an empty path keeps auto-detection of the
    /// executable so a host without the custom install still resolves.
    pub fn set_shell(
        &mut self,
        prefer: &str,
        path: &str,
        args: &[String],
    ) -> Result<(), MutatorError> {
        self.tools.shell.prefer = normalize_shell_prefer(prefer)?.to_owned();
        self.tools.shell.path = path.trim().to_owned();
        self.tools.shell.args = args.to_vec();
        Ok(())
    }

    /// Writes `serve.share_port` (`serve_share_port.go:35-41`).
    pub fn set_share_port(&mut self, port: i64) -> Result<(), MutatorError> {
        if port == 0 || (bounds::SHARE_PORT_MIN..=bounds::SHARE_PORT_MAX).contains(&port) {
            self.serve.share_port = port;
            Ok(())
        } else {
            Err(MutatorError::SharePortOutOfRange {
                lo: bounds::SHARE_PORT_MIN,
                hi: bounds::SHARE_PORT_MAX,
            })
        }
    }

    /// Writes `serve.remember_paired_devices` (`serve_share_port.go:45-47`).
    pub fn set_remember_paired_devices(&mut self, on: bool) {
        self.serve.remember_paired_devices = on;
    }

    /// Writes `agent.subagent_claims` (`subagent_claims.go:15-21`).
    pub fn set_subagent_claims(&mut self, optimistic: bool) {
        self.agent.subagent_claims = if optimistic {
            "optimistic".to_owned()
        } else {
            "strict".to_owned()
        };
    }

    /// Writes `agent.write_lease` (`write_lease.go:17`).
    pub fn set_write_lease(&mut self, optimistic: bool) {
        self.agent.write_lease = if optimistic {
            "optimistic".to_owned()
        } else {
            "strict".to_owned()
        };
    }

    /// Writes `agent.write_lease_max_wait_minutes` (`write_lease.go:35-37`): 0
    /// removes the limit, and a negative is stored as none rather than as a wait
    /// that never starts.
    pub fn set_write_lease_max_wait_minutes(&mut self, minutes: i64) {
        self.agent.write_lease_max_wait_minutes = minutes.max(0);
    }

    /// Writes `agent.plan_approval` (`plan_approval.go:12-18`).
    pub fn set_plan_approval(&mut self, auto: bool) {
        self.agent.plan_approval = if auto {
            "auto".to_owned()
        } else {
            "ask".to_owned()
        };
    }

    /// Writes `agent.turn_narration` (`turn_narration_settings.go:34`). The
    /// reference normalizes before the store, so the file only ever holds the
    /// two words and never the pane's raw text.
    pub fn set_turn_narration(&mut self, level: &str) {
        self.agent.turn_narration = crate::agent::normalize_turn_narration(level).to_owned();
    }

    /// Writes `ui.show_changed_files` (`changed_files_settings.go:24`).
    pub fn set_show_changed_files(&mut self, show: bool) {
        self.ui.show_changed_files = show;
    }

    /// Writes `ui.fold_turn_work` (`fold_work_settings.go:23`).
    pub fn set_fold_turn_work(&mut self, fold: bool) {
        self.ui.fold_turn_work = fold;
    }

    /// Writes `agent.persona` (`persona.go:52-59`): normalize first so an
    /// empty persona collapses to the zero value, then bound-check the
    /// trimmed halves.
    pub fn set_persona(
        &mut self,
        prefix: &str,
        suffix: &str,
        include_runtime_context: Option<bool>,
    ) -> Result<(), MutatorError> {
        let normalized = normalize_persona(&PersonaSection {
            prefix: prefix.to_owned(),
            suffix: suffix.to_owned(),
            include_runtime_context,
        });
        validate_persona(&normalized.prefix, &normalized.suffix)?;
        self.agent.persona = normalized;
        Ok(())
    }

    /// Writes `agent.ask_timeout_seconds`; 0 waits as long as it takes
    /// (`ask_timeout.go:78-84`).
    pub fn set_ask_timeout_seconds(&mut self, seconds: i64) -> Result<(), MutatorError> {
        let seconds = validate_ask_timeout(&seconds.to_string())?;
        self.agent.ask_timeout_seconds = seconds;
        Ok(())
    }

    /// Writes `desktop.session_ref_tokens`; 0 stores 0 and reads as the
    /// default (`session_ref_tokens.go:39-45`).
    pub fn set_session_ref_tokens(&mut self, tokens: i64) -> Result<(), MutatorError> {
        validate_session_ref_tokens(tokens)?;
        self.desktop.session_ref_tokens = tokens;
        Ok(())
    }

    /// What an unset or zero `desktop.session_ref_tokens` reads as
    /// (`session_ref_tokens.go:20`), clamped into the pane's range.
    pub fn session_ref_tokens(&self) -> i64 {
        if self.desktop.session_ref_tokens <= 0 {
            bounds::SESSION_REF_TOKENS_DEFAULT
        } else {
            self.desktop.session_ref_tokens.clamp(
                bounds::SESSION_REF_TOKENS_MIN,
                bounds::SESSION_REF_TOKENS_MAX,
            )
        }
    }

    /// Writes `[progress_watch]` (`progress_watch.go:57-63`). The stored
    /// `perseveration_retries` is the loop-guard's own budget and stays:
    /// the pane body does not carry it.
    pub fn set_progress_watch(
        &mut self,
        pause: bool,
        rounds: i64,
        token_multiple: i64,
    ) -> Result<(), MutatorError> {
        validate_progress_watch(rounds, token_multiple)?;
        self.progress_watch.pause = pause;
        self.progress_watch.rounds = rounds;
        self.progress_watch.token_multiple = token_multiple;
        Ok(())
    }

    /// Writes `notifications` whole (`notifications.go:85`): the pane replaces
    /// the section, so no flag of it survives half-applied.
    pub fn set_notifications(&mut self, next: NotificationsSection) {
        self.notifications = next;
    }

    /// Writes the `[mods]` switch and hook budget (`mods.go` `UpdateUserMods`):
    /// the range check and the availability check are the pane's.
    pub fn set_mods(&mut self, enabled: bool, hook_budget_ms: i64) {
        self.mods.enabled = enabled;
        self.mods.hook_budget_ms = hook_budget_ms;
    }

    /// Writes the `[peers]` table from a declared-keys patch
    /// (`peers_edit.go:7-19`): a key the pane did not name keeps the file's
    /// value, and the path and ceiling judgements are the pane's, as they are
    /// in `control.SavePeersSettings`.
    pub fn set_peers(&mut self, patch: &crate::delta::PartialPeers) {
        patch.apply(&mut self.peers);
    }

    /// Writes `observability.otlp.endpoint`; empty clears it
    /// (`observability_config.go:98-107`).
    pub fn set_otlp_endpoint(&mut self, endpoint: &str) -> Result<(), MutatorError> {
        let endpoint = endpoint.trim();
        if !endpoint.is_empty() {
            validate_otlp_endpoint(endpoint)?;
        }
        self.observability.otlp.endpoint = endpoint.to_owned();
        Ok(())
    }

    /// Writes `observability.otlp.header_name`; empty clears it. The caller
    /// trims, as `control.SaveObservabilitySettings` does before the setter.
    pub fn set_otlp_header_name(&mut self, name: &str) -> Result<(), MutatorError> {
        if !name.is_empty() && !otlp_header_name_ok(name) {
            return Err(MutatorError::OtlpHeaderInvalid);
        }
        self.observability.otlp.header_name = name.to_owned();
        Ok(())
    }

    /// Writes `observability.otlp.header_env`, the variable holding the
    /// credential's value — never the value itself.
    pub fn set_otlp_header_env(&mut self, env: &str) -> Result<(), MutatorError> {
        if !otlp_header_env_ok(env) {
            return Err(MutatorError::OtlpHeaderEnvInvalid);
        }
        self.observability.otlp.header_env = env.to_owned();
        Ok(())
    }
}

/// Validates a skill name key (`skill_name.go`): Unicode letters/numbers plus
/// `_`, `-`, `.`, 1–64 chars, starting alphanumeric.
pub fn validate_skill_name(name: &str) -> Result<(), MutatorError> {
    // The activation record files its rows by the same rule, so the two never
    // disagree about which name is switchable.
    reasonix_contract::skill_name::is_valid_skill_name(name.trim())
        .then_some(())
        .ok_or_else(|| MutatorError::SkillNameInvalid {
            name: name.to_owned(),
        })
}

/// Validates the ask-timeout seconds; the non-whole branch mirrors the Go
/// string parsing before the numeric range check (`ask_timeout.go:70-76`).
pub fn validate_ask_timeout(raw: &str) -> Result<i64, MutatorError> {
    let seconds: i64 = raw
        .trim()
        .parse()
        .map_err(|_| MutatorError::AskTimeoutNotWhole {
            raw: raw.to_owned(),
            lo: bounds::ASK_TIMEOUT_MIN,
            hi: bounds::ASK_TIMEOUT_MAX,
        })?;
    if seconds == 0 || (bounds::ASK_TIMEOUT_MIN..=bounds::ASK_TIMEOUT_MAX).contains(&seconds) {
        Ok(seconds)
    } else {
        Err(MutatorError::AskTimeoutOutOfRange {
            lo: bounds::ASK_TIMEOUT_MIN,
            hi: bounds::ASK_TIMEOUT_MAX,
            n: seconds,
        })
    }
}

/// Validates session reference tokens: 0 clears to default, else the clamp
/// range (`session_ref_tokens.go:31-37`).
pub fn validate_session_ref_tokens(tokens: i64) -> Result<(), MutatorError> {
    if tokens == 0
        || (bounds::SESSION_REF_TOKENS_MIN..=bounds::SESSION_REF_TOKENS_MAX).contains(&tokens)
    {
        Ok(())
    } else {
        Err(MutatorError::SessionRefTokensOutOfRange {
            lo: bounds::SESSION_REF_TOKENS_MIN,
            hi: bounds::SESSION_REF_TOKENS_MAX,
            n: tokens,
        })
    }
}

/// Validates the memory proactive mode (`edit_memory.go:10-22`).
pub fn normalize_memory_proactive(mode: &str) -> Result<&'static str, MutatorError> {
    match mode.trim().to_lowercase().as_str() {
        "" | "ask" => Ok("ask"),
        "auto" => Ok("auto"),
        "off" => Ok("off"),
        other => Err(MutatorError::MemoryProactiveInvalid {
            mode: other.to_owned(),
        }),
    }
}

/// Validates the shell `prefer` (`edit_shell.go:13-29`).
pub fn normalize_shell_prefer(prefer: &str) -> Result<&'static str, MutatorError> {
    match prefer.trim().to_lowercase().as_str() {
        "" | "auto" => Ok("auto"),
        "bash" => Ok("bash"),
        "powershell" => Ok("powershell"),
        "pwsh" => Ok("pwsh"),
        other => Err(MutatorError::ShellPreferInvalid {
            prefer: other.to_owned(),
        }),
    }
}

/// Validates auto-archive days: 0 (= the default) ..= `AUTO_ARCHIVE_MAX_DAYS`,
/// as `auto_archive.go:47` accepts it. The message there says "between 1 and"
/// about a range admitting zero, so that wording stays: a rejection quotes it.
pub fn validate_auto_archive_days(days: i64) -> Result<(), MutatorError> {
    if !(0..=bounds::AUTO_ARCHIVE_MAX_DAYS).contains(&days) {
        return Err(MutatorError::AutoArchiveOutOfRange {
            max: bounds::AUTO_ARCHIVE_MAX_DAYS,
        });
    }
    Ok(())
}

/// Validates progress-watch rounds and token multiple (`progress_watch.go:49-55`).
/// Zero is in range on both: it selects the built-in default, matching the Go
/// `< 0 || > max` admission.
pub fn validate_progress_watch(rounds: i64, token_multiple: i64) -> Result<(), MutatorError> {
    if !(0..=bounds::PROGRESS_WATCH_MAX).contains(&rounds) {
        return Err(MutatorError::ProgressWatchRoundsOutOfRange {
            max: bounds::PROGRESS_WATCH_MAX,
        });
    }
    if !(0..=bounds::PROGRESS_WATCH_MAX).contains(&token_multiple) {
        return Err(MutatorError::ProgressWatchMultipleOutOfRange {
            max: bounds::PROGRESS_WATCH_MAX,
        });
    }
    Ok(())
}

/// `ParseOTLPEndpoint` (`observability_config.go:77`): an http(s) URL with a
/// host and nothing in it that could carry a secret.
pub fn validate_otlp_endpoint(raw: &str) -> Result<(), MutatorError> {
    let url = urlparts::parse(raw);
    if (url.scheme != "http" && url.scheme != "https") || url.host.is_empty() {
        return Err(MutatorError::OtlpEndpointInvalid);
    }
    if url.has_user || url.has_query || url.has_fragment {
        return Err(MutatorError::OtlpEndpointCredentials);
    }
    Ok(())
}

/// `OTLPHeaderNameOK` (`observability_config.go:88`): 1-64 bytes of
/// `[A-Za-z0-9-]`, never a name the transport itself owns.
pub fn otlp_header_name_ok(name: &str) -> bool {
    const RESERVED: [&str; 4] = [
        "host",
        "content-length",
        "content-type",
        "transfer-encoding",
    ];
    let bytes = name.as_bytes();
    bytes.len() <= 64
        && !bytes.is_empty()
        && bytes
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || *b == b'-')
        && !RESERVED.contains(&name.to_ascii_lowercase().as_str())
}

/// `OTLPHeaderEnvOK` (`observability_config.go:33`): empty, or a variable made
/// for this — `OTEL_`/`REASONIX_OTEL_` and then 1-64 upper-case, digit or
/// underscore characters, so a name like `AWS_SECRET_ACCESS_KEY` never reads.
pub fn otlp_header_env_ok(name: &str) -> bool {
    if name.is_empty() {
        return true;
    }
    let tail = name
        .strip_prefix("REASONIX_OTEL_")
        .or_else(|| name.strip_prefix("OTEL_"));
    match tail {
        Some(tail) => {
            let bytes = tail.as_bytes();
            (1..=64).contains(&bytes.len())
                && bytes
                    .iter()
                    .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || *b == b'_')
        }
        None => false,
    }
}

/// Validates the persona halves against both bounds (`persona.go:44-48`): each
/// half at most 32 KiB and the two together at most 64 KiB, so a future field
/// cannot turn two permitted halves into an unbounded prefix. The message is
/// Go's one sentence for all three arms.
pub fn validate_persona(prefix: &str, suffix: &str) -> Result<(), MutatorError> {
    if prefix.len() <= bounds::PERSONA_HALF_LIMIT_BYTES
        && suffix.len() <= bounds::PERSONA_HALF_LIMIT_BYTES
        && prefix.len() + suffix.len() <= bounds::PERSONA_TOTAL_LIMIT_BYTES
    {
        Ok(())
    } else {
        Err(MutatorError::PersonaTooLarge)
    }
}

/// `PersonaConfig.Normalize` (`persona.go:30-38`): trims both halves and
/// collapses a persona that contributes nothing, so an empty table and an
/// absent one are the same config. An explicit `include_runtime_context` is a
/// contribution even with no text — it is a standalone switch.
pub fn normalize_persona(persona: &PersonaSection) -> PersonaSection {
    let prefix = persona.prefix.trim();
    let suffix = persona.suffix.trim();
    if prefix.is_empty() && suffix.is_empty() && persona.include_runtime_context.is_none() {
        return PersonaSection::default();
    }
    PersonaSection {
        prefix: prefix.to_owned(),
        suffix: suffix.to_owned(),
        include_runtime_context: persona.include_runtime_context,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::delta::PartialPeers;
    use crate::notifications::PhoneNotificationsSection;

    /// `UpdateUserPeers` copies the table and moves only what the patch named
    /// (`peers_edit.go:10-13`), so a pane that edits one switch cannot reset the
    /// released list or the ceiling it never mentioned.
    #[test]
    fn set_peers_moves_only_the_keys_the_patch_named() {
        let mut config = Config::default();
        config.peers.release_projects = vec!["C:/work/a".to_owned()];
        config.peers.max_dispatched_sessions = 3;
        config.set_peers(&PartialPeers {
            open_nested: Some(true),
            ..Default::default()
        });
        assert!(config.peers.open_nested);
        assert!(config.peers.enabled, "an unnamed key keeps its value");
        assert_eq!(config.peers.release_projects, vec!["C:/work/a".to_owned()]);
        assert_eq!(config.peers.max_dispatched_sessions, 3);
    }

    #[test]
    fn the_narration_and_display_setters_store_a_key_the_file_can_hold() {
        let mut config = Config::default();
        config.set_turn_narration("  DETAILED ");
        assert_eq!(config.agent.turn_narration, "detailed");
        assert_eq!(config.turn_narration(), "detailed");
        // The store keeps a word, never the pane's text, and `brief` is written
        // rather than cleared: Go stores the normalized value too.
        config.set_turn_narration("verbose");
        assert_eq!(config.agent.turn_narration, "brief");
        config.set_fold_turn_work(true);
        assert!(config.ui.fold_turn_work);
        config.set_show_changed_files(false);
        assert!(!config.ui.show_changed_files);
    }

    #[test]
    fn default_mode_accepts_only_normal_and_plan() {
        assert_eq!(normalize_default_mode(" PLAN ").unwrap(), "plan");
        assert_eq!(normalize_default_mode("normal").unwrap(), "normal");
        let err = normalize_default_mode("think").unwrap_err();
        assert_eq!(
            err.to_string(),
            r#"default_mode "think": want normal or plan"#
        );
        assert_eq!(err.ident(), "DefaultModeInvalid");
    }

    #[test]
    fn compact_ratio_rejects_the_closed_window() {
        assert!(validate_compact_ratio(0.70).is_ok());
        let err = validate_compact_ratio(0.0).unwrap_err();
        assert!(err.to_string().contains("must be above 0 and below 1"));
        assert_eq!(err.ident(), "ErrCompactRatioRange");
        let err = validate_compact_ratio(1.0).unwrap_err();
        assert!(err.to_string().contains("must be above 0 and below 1"));
    }

    #[test]
    fn reasoning_language_aliases_resolve_to_auto() {
        assert_eq!(normalize_reasoning_language("follow").unwrap(), "");
        assert_eq!(normalize_reasoning_language("中文").unwrap(), "zh");
        let err = normalize_reasoning_language("fr").unwrap_err();
        assert_eq!(
            err.to_string(),
            r#"reasoning language "fr": must be auto|zh|en"#
        );
    }

    #[test]
    fn permission_mode_and_rule_matrix() {
        let mut config = Config::default();
        config.set_permission_mode("Deny").unwrap();
        assert_eq!(config.permissions.mode, "deny");
        let err = config.set_permission_mode("yolo").unwrap_err();
        assert_eq!(
            err.to_string(),
            r#"permission mode "yolo": must be ask|allow|deny"#
        );

        config.add_permission_rule("allow", "Read").unwrap();
        config.add_permission_rule("allow", "Read").unwrap();
        assert_eq!(config.permissions.allow, vec!["Read".to_owned()]);
        let err = config.add_permission_rule("deny", "()").unwrap_err();
        assert!(
            err.to_string()
                .starts_with(r#"invalid permission rule "()""#)
        );
        let err = config.add_permission_rule("nope", "Read").unwrap_err();
        assert_eq!(
            err.to_string(),
            r#"unknown permission list "nope" (want allow|ask|deny)"#
        );
        assert!(config.remove_permission_rule("allow", "Read").unwrap());
        assert!(!config.remove_permission_rule("allow", "Read").unwrap());
    }

    #[test]
    fn mcp_load_empty_name_and_bad_mode_are_rejected() {
        let mut config = Config::default();
        let err = config.set_mcp_load("  ", "always").unwrap_err();
        assert_eq!(err.to_string(), "mcp load: server name is required");
        let err = config.set_mcp_load("srv", "maybe").unwrap_err();
        assert_eq!(
            err.to_string(),
            r#"mcp load "maybe": want "always" or "deferred""#
        );
        config.set_mcp_load("srv", "ALWAYS").unwrap();
        assert_eq!(config.tools.mcp_load["srv"], "always");
        config.set_mcp_load("srv", "").unwrap();
        assert!(config.tools.mcp_load.is_empty());
    }

    #[test]
    fn tool_disabled_toggles_deduplicated_and_sorted() {
        let mut config = Config::default();
        config.set_tool_disabled("WebSearch", true);
        config.set_tool_disabled("Bash", true);
        config.set_tool_disabled("WebSearch", true);
        assert_eq!(config.tools.disabled, vec!["Bash", "WebSearch"]);
        config.set_tool_disabled("Bash", false);
        assert_eq!(config.tools.disabled, vec!["WebSearch"]);
    }

    #[test]
    fn share_port_accepts_zero_and_the_unprivileged_range() {
        let mut config = Config::default();
        config.set_share_port(0).unwrap();
        config.set_share_port(2049).unwrap();
        let err = config.set_share_port(80).unwrap_err();
        assert_eq!(
            err.to_string(),
            "share port out of range: use 0 or a port between 1024 and 65535"
        );
        assert_eq!(err.ident(), "ErrSharePortOutOfRange");
    }

    #[test]
    fn session_ref_tokens_and_ask_timeout_bounds() {
        assert!(validate_session_ref_tokens(0).is_ok());
        assert!(validate_session_ref_tokens(500).is_ok());
        let err = validate_session_ref_tokens(10).unwrap_err();
        assert!(err.to_string().contains("between 500 and 200000, not 10"));
        let err = validate_ask_timeout("abc").unwrap_err();
        assert_eq!(
            err.to_string(),
            r#"ask timeout out of range: "abc" is not a whole number of seconds (0 or 10 to 86400)"#
        );
        let err = validate_ask_timeout("5").unwrap_err();
        assert!(
            err.to_string()
                .contains("seconds must be 0 (off) or between 10 and 86400, not 5")
        );
        assert_eq!(validate_ask_timeout("0").unwrap(), 0);
        assert_eq!(validate_ask_timeout("30").unwrap(), 30);
    }

    #[test]
    fn progress_watch_and_persona_bounds() {
        // Zero selects the built-in default on both switches, matching the Go
        // `< 0 || > max` admission.
        assert!(validate_progress_watch(0, 0).is_ok());
        assert!(validate_progress_watch(3, 2).is_ok());
        let err = validate_progress_watch(-1, 2).unwrap_err();
        assert!(
            err.to_string()
                .contains("rounds must be between 1 and 1000")
        );
        let err = validate_progress_watch(1001, 2).unwrap_err();
        assert!(
            err.to_string()
                .contains("rounds must be between 1 and 1000")
        );
        let err = validate_progress_watch(3, -1).unwrap_err();
        assert!(
            err.to_string()
                .contains("token_multiple must be between 1 and 1000")
        );
        assert!(validate_persona("a", "b").is_ok());
        let big = "x".repeat(bounds::PERSONA_HALF_LIMIT_BYTES + 1);
        let err = validate_persona(&big, "").unwrap_err();
        assert_eq!(
            err.to_string(),
            "persona is too large: prefix and suffix must each be at most 32 KiB"
        );
        let both = "x".repeat(bounds::PERSONA_TOTAL_LIMIT_BYTES - 10);
        let err = validate_persona(&both, &both).unwrap_err();
        assert_eq!(
            err.to_string(),
            "persona is too large: prefix and suffix must each be at most 32 KiB"
        );
    }

    #[test]
    fn persona_setter_normalizes_then_stores() {
        let mut config = Config::default();
        config
            .set_persona("  Be terse.  ", "  Reply in English.  ", Some(false))
            .unwrap();
        assert_eq!(config.agent.persona.prefix, "Be terse.");
        assert_eq!(config.agent.persona.suffix, "Reply in English.");
        assert_eq!(config.agent.persona.include_runtime_context, Some(false));
        // Whitespace-only halves with no explicit include collapse to none.
        config.set_persona("   ", "\t\n", None).unwrap();
        assert_eq!(config.agent.persona, PersonaSection::default());
        // An explicit include with no text is a contribution and survives.
        config.set_persona("", "", Some(true)).unwrap();
        assert_eq!(config.agent.persona.include_runtime_context, Some(true));
        let err = config
            .set_persona(&"x".repeat(bounds::PERSONA_TOTAL_LIMIT_BYTES), "", None)
            .unwrap_err();
        assert_eq!(err.ident(), "ErrPersonaTooLarge");
    }

    #[test]
    fn pane_setters_write_their_sections_and_refuse_out_of_range() {
        let mut config = Config::default();
        config.set_ask_timeout_seconds(45).unwrap();
        assert_eq!(config.agent.ask_timeout_seconds, 45);
        config.set_ask_timeout_seconds(0).unwrap();
        assert_eq!(config.agent.ask_timeout_seconds, 0);
        let err = config.set_ask_timeout_seconds(9).unwrap_err();
        assert_eq!(err.ident(), "ErrAskTimeoutOutOfRange");
        assert_eq!(config.agent.ask_timeout_seconds, 0);

        config.set_session_ref_tokens(12_000).unwrap();
        assert_eq!(config.desktop.session_ref_tokens, 12_000);
        config.set_session_ref_tokens(0).unwrap();
        assert_eq!(config.desktop.session_ref_tokens, 0);
        assert_eq!(
            config.session_ref_tokens(),
            bounds::SESSION_REF_TOKENS_DEFAULT
        );
        config.set_session_ref_tokens(499).unwrap_err();
        assert_eq!(config.desktop.session_ref_tokens, 0);

        config.set_progress_watch(true, 30, 12).unwrap();
        assert!(config.progress_watch.pause);
        assert_eq!(config.progress_watch.rounds, 30);
        assert_eq!(config.progress_watch.token_multiple, 12);
        config.progress_watch.perseveration_retries = Some(2);
        config.set_progress_watch(false, 0, 0).unwrap();
        assert!(!config.progress_watch.pause);
        assert_eq!(config.progress_watch.rounds, 0);
        assert_eq!(config.progress_watch.token_multiple, 0);
        assert_eq!(config.progress_watch.perseveration_retries, Some(2));
        let err = config.set_progress_watch(false, -1, 0).unwrap_err();
        assert_eq!(err.ident(), "ErrProgressWatchOutOfRange");
    }

    #[test]
    fn skill_name_key_matrix() {
        assert!(validate_skill_name("web-search_1").is_ok());
        assert!(validate_skill_name("1digit").is_ok());
        let err = validate_skill_name("-bad").unwrap_err();
        assert!(
            err.to_string()
                .starts_with("skill name \"-bad\": use Unicode")
        );
    }

    #[test]
    fn plan_approval_claims_and_lease_write_the_two_words() {
        let mut config = Config::default();
        config.set_plan_approval(true);
        assert_eq!(config.agent.plan_approval, "auto");
        config.set_subagent_claims(false);
        assert_eq!(config.agent.subagent_claims, "strict");
        config.set_write_lease(true);
        assert_eq!(config.agent.write_lease, "optimistic");
        config.set_write_lease_max_wait_minutes(45);
        assert_eq!(config.agent.write_lease_max_wait_minutes, 45);
        config.set_write_lease_max_wait_minutes(-1);
        assert_eq!(config.agent.write_lease_max_wait_minutes, 0);
    }

    #[test]
    fn otlp_endpoint_judges_scheme_host_and_secret_carriers() {
        let mut config = Config::default();
        config.set_otlp_endpoint(" http://localhost:4318 ").unwrap();
        assert_eq!(config.observability.otlp.endpoint, "http://localhost:4318");
        config.set_otlp_endpoint("").unwrap();
        assert_eq!(config.observability.otlp.endpoint, "");
        let err = config.set_otlp_endpoint("ftp://collector").unwrap_err();
        assert_eq!(err.ident(), "ErrOTLPEndpointInvalid");
        let err = config.set_otlp_endpoint("https://").unwrap_err();
        assert_eq!(err.ident(), "ErrOTLPEndpointInvalid");
        let err = config
            .set_otlp_endpoint("https://user:pw@collector")
            .unwrap_err();
        assert_eq!(err.ident(), "ErrOTLPEndpointCredentials");
        let err = config
            .set_otlp_endpoint("https://collector?x=1")
            .unwrap_err();
        assert_eq!(err.ident(), "ErrOTLPEndpointCredentials");
        let err = config.set_otlp_endpoint("https://collector#f").unwrap_err();
        assert_eq!(err.ident(), "ErrOTLPEndpointCredentials");
        assert_eq!(config.observability.otlp.endpoint, "");
    }

    #[test]
    fn otlp_header_name_and_env_follow_the_go_admission() {
        assert!(otlp_header_name_ok("Authorization"));
        assert!(otlp_header_name_ok("x-api-key"));
        assert!(!otlp_header_name_ok(""));
        assert!(!otlp_header_name_ok(&"a".repeat(65)));
        assert!(!otlp_header_name_ok("Authorization!"));
        assert!(!otlp_header_name_ok("Host"));
        assert!(!otlp_header_name_ok("Transfer-Encoding"));

        assert!(otlp_header_env_ok(""));
        assert!(otlp_header_env_ok("OTEL_EXPORTER_OTLP_HEADERS"));
        assert!(otlp_header_env_ok("REASONIX_OTEL_KEY"));
        assert!(!otlp_header_env_ok("AWS_SECRET_ACCESS_KEY"));
        assert!(!otlp_header_env_ok("OTEL_"));
        assert!(!otlp_header_env_ok("otel_lower"));

        let mut config = Config::default();
        config.set_otlp_header_name("Authorization").unwrap();
        assert_eq!(config.observability.otlp.header_name, "Authorization");
        let err = config.set_otlp_header_name("bad name").unwrap_err();
        assert_eq!(err.ident(), "ErrOTLPHeaderInvalid");
        config.set_otlp_header_env("OTEL_KEY").unwrap();
        let err = config.set_otlp_header_env("SECRET").unwrap_err();
        assert_eq!(err.ident(), "ErrOTLPHeaderEnvInvalid");
    }

    #[test]
    fn notifications_replace_whole_and_mods_write_both_fields() {
        let mut config = Config::default();
        let next = NotificationsSection {
            enabled: true,
            sound: true,
            phone: PhoneNotificationsSection {
                enabled: true,
                ..Default::default()
            },
            ..Default::default()
        };
        config.set_notifications(next.clone());
        assert_eq!(config.notifications, next);
        config.set_mods(true, 5_000);
        assert!(config.mods.enabled);
        assert_eq!(config.mods.hook_budget_ms, 5_000);
        assert_eq!(
            config.mods.context_bytes,
            crate::mods::DEFAULT_MODS_CONTEXT_BYTES
        );
    }

    /// One row per variant: `ident` is the caller-facing stable name, so the
    /// whole table is pinned here rather than by the setters that reach it.
    #[test]
    fn every_mutator_variant_names_its_go_sentinel() {
        let cases: Vec<(MutatorError, &str)> = vec![
            (MutatorError::EmptyDefaultName, "EmptyDefaultName"),
            (
                MutatorError::NoSuchModel {
                    name: "m".to_owned(),
                    configured: "c".to_owned(),
                },
                "NoSuchModel",
            ),
            (MutatorError::AutoPlanRetired, "AutoPlanRetired"),
            (
                MutatorError::DefaultModeInvalid {
                    mode: "m".to_owned(),
                },
                "DefaultModeInvalid",
            ),
            (
                MutatorError::PermissionModeInvalid {
                    mode: "m".to_owned(),
                },
                "PermissionModeInvalid",
            ),
            (
                MutatorError::UnknownPermissionList {
                    list: "l".to_owned(),
                },
                "UnknownPermissionList",
            ),
            (
                MutatorError::InvalidPermissionRule {
                    rule: "r".to_owned(),
                },
                "InvalidPermissionRule",
            ),
            (MutatorError::SkillPathEmpty, "SkillPathEmpty"),
            (
                MutatorError::SkillNameInvalid {
                    name: "n".to_owned(),
                },
                "SkillNameInvalid",
            ),
            (
                MutatorError::ReasoningLanguageInvalid {
                    lang: "fr".to_owned(),
                },
                "ReasoningLanguageInvalid",
            ),
            (
                MutatorError::LanguageInvalid {
                    lang: "fr".to_owned(),
                },
                "LanguageInvalid",
            ),
            (
                MutatorError::DesktopLanguageInvalid {
                    lang: "fr".to_owned(),
                },
                "DesktopLanguageInvalid",
            ),
            (
                MutatorError::CompactRatioRange {
                    value: 2.0,
                    lo: 0.0,
                    hi: 1.0,
                },
                "ErrCompactRatioRange",
            ),
            (
                MutatorError::SharePortOutOfRange { lo: 1, hi: 2 },
                "ErrSharePortOutOfRange",
            ),
            (
                MutatorError::SessionRefTokensOutOfRange { lo: 1, hi: 2, n: 3 },
                "ErrSessionRefTokensOutOfRange",
            ),
            (
                MutatorError::AskTimeoutNotWhole {
                    raw: "x".to_owned(),
                    lo: 1,
                    hi: 2,
                },
                "ErrAskTimeoutOutOfRange",
            ),
            (
                MutatorError::AskTimeoutOutOfRange { lo: 1, hi: 2, n: 3 },
                "ErrAskTimeoutOutOfRange",
            ),
            (
                MutatorError::MemoryProactiveInvalid {
                    mode: "sometimes".to_owned(),
                },
                "MemoryProactiveInvalid",
            ),
            (
                MutatorError::ShellPreferInvalid {
                    prefer: "cmd".to_owned(),
                },
                "ShellPreferInvalid",
            ),
            (MutatorError::MCPLoadNameRequired, "MCPLoadNameRequired"),
            (
                MutatorError::MCPLoadInvalid {
                    name: "s".to_owned(),
                    always: "a".to_owned(),
                    deferred: "d".to_owned(),
                },
                "MCPLoadInvalid",
            ),
            (
                MutatorError::PlanModeReadOnlyCommandEmpty,
                "PlanModeReadOnlyCommandEmpty",
            ),
            (
                MutatorError::SubagentModelsEmpty {
                    entry: " ".to_owned(),
                },
                "SubagentModelsEmpty",
            ),
            (
                MutatorError::SubagentEffortsEmpty {
                    entry: " ".to_owned(),
                },
                "SubagentEffortsEmpty",
            ),
            (
                MutatorError::AutoArchiveOutOfRange { max: 3650 },
                "ErrAutoArchiveOutOfRange",
            ),
            (
                MutatorError::ProgressWatchRoundsOutOfRange { max: 1000 },
                "ErrProgressWatchOutOfRange",
            ),
            (
                MutatorError::ProgressWatchMultipleOutOfRange { max: 1000 },
                "ErrProgressWatchOutOfRange",
            ),
            (MutatorError::PersonaTooLarge, "ErrPersonaTooLarge"),
            (MutatorError::OtlpEndpointInvalid, "ErrOTLPEndpointInvalid"),
            (
                MutatorError::OtlpEndpointCredentials,
                "ErrOTLPEndpointCredentials",
            ),
            (MutatorError::OtlpHeaderInvalid, "ErrOTLPHeaderInvalid"),
            (
                MutatorError::OtlpHeaderEnvInvalid,
                "ErrOTLPHeaderEnvInvalid",
            ),
            (
                MutatorError::WebBackendUnknown {
                    name: "n".to_owned(),
                },
                "UnknownWebBackendError",
            ),
            (MutatorError::BadSearxngUrl, "ErrBadSearxngURL"),
            (
                MutatorError::Provider(provider::ProviderError::NameRequired),
                "ProviderNameRequired",
            ),
            (
                MutatorError::Plugin(provider::PluginError::NameRequired),
                "PluginNameRequired",
            ),
            (
                MutatorError::Desktop(desktop::DesktopError::ApprovalModeInvalid {
                    mode: "yolo".to_owned(),
                }),
                "ApprovalModeInvalid",
            ),
            (
                MutatorError::Network(crate::network::NetworkConfigError::PortRange),
                "NetworkConfigInvalid",
            ),
        ];
        for (error, ident) in cases {
            assert_eq!(error.ident(), ident, "{error:?}");
        }
    }

    /// `edit_shell.go:12-29`: the prefer is stored normalized, an empty path
    /// keeps detection in charge, and a word outside the table is refused
    /// before any field moves.
    #[test]
    fn set_shell_stores_the_normalized_word_and_leaves_the_path_trimmed() {
        let mut config = Config::default();
        config
            .set_shell("  PWsh ", "  C:/sh/pwsh.exe ", &["-NoLogo".to_owned()])
            .expect("pwsh is in the table");
        assert_eq!(config.tools.shell.prefer, "pwsh");
        assert_eq!(config.tools.shell.path, "C:/sh/pwsh.exe");
        assert_eq!(config.tools.shell.args, vec!["-NoLogo".to_owned()]);
        config.set_shell("", "", &[]).expect("empty is auto");
        assert_eq!(config.tools.shell.prefer, "auto");
        assert!(config.tools.shell.path.is_empty());
        assert!(config.tools.shell.args.is_empty());

        let before = config.tools.shell.clone();
        let error = config.set_shell("cmd", "/bin/sh", &[]).unwrap_err();
        assert_eq!(error.ident(), "ShellPreferInvalid");
        assert_eq!(
            config.tools.shell, before,
            "a refused setter moved the section"
        );
    }
}
