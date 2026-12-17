//! The `[agent]` section: prompt, model routing, delegation limits, and the
//! reasoning-language / default-mode normalizations.

use std::collections::BTreeMap;

use serde::Deserialize;

use crate::model::Config;

/// Used when config provides none (config.go DefaultSystemPrompt).
pub const DEFAULT_SYSTEM_PROMPT: &str = "You are Reasonix, a coding agent.
Use the available tools when they help you complete the user's request.
Keep changes focused and responses concise.";

/// `[agent.persona]`: the user's own system additions (persona.go:12-19).
/// The zero value means "no persona": an empty table renders the prompt exactly
/// as if the feature did not exist.
#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
#[serde(default)]
pub struct PersonaSection {
    /// Prefix placed ahead of the assembled prompt.
    pub prefix: String,
    /// Suffix placed after the assembled prompt.
    pub suffix: String,
    /// Absent (nil) means true; an explicit false suppresses the probed
    /// environment section and the offline note.
    pub include_runtime_context: Option<bool>,
}

/// The built-in system prompt verbatim, three lines, no trailing newline.
pub fn default_system_prompt() -> &'static str {
    DEFAULT_SYSTEM_PROMPT
}

/// [agent]: how a turn thinks and how far delegation may go. Limits that are
/// user/global only in the reference are noted on their field; the project
/// merge holds them.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default)]
pub struct AgentSection {
    pub system_prompt: String,
    pub system_prompt_file: String,
    /// Retired step caps, normalized to 0 on load (the adaptive progress
    /// policy owns the limit now).
    pub max_steps: i64,
    pub planner_max_steps: i64,
    pub temperature: f64,
    pub planner_model: String,
    pub title_model: String,
    pub guardian_model: String,
    pub guardian_temperature: f64,
    pub recovery_model: String,
    pub subagent_model: String,
    pub subagent_models: BTreeMap<String, String>,
    pub vision_model: String,
    pub web_search_model: String,
    pub triage_model: String,
    pub decision_model: String,
    pub advisor_model: String,
    pub screen_external_content: bool,
    pub subagent_effort: String,
    pub subagent_efforts: BTreeMap<String, String>,
    /// 0 removes the stop; the built-in default is 8 (user file only).
    pub max_subagent_depth: i64,
    pub max_side_sessions: i64,
    pub max_queued_inputs: i64,
    /// 0 means until cancelled; the built-in default is 10 (user file only).
    pub max_provider_retries: i64,
    /// 0 leaves the goal budget off.
    pub goal_token_budget: i64,
    pub max_subagent_concurrency: i64,
    pub max_parallel_writers: i64,
    pub subagent_claims: String,
    pub write_lease: String,
    pub plan_approval: String,
    pub default_mode: String,
    pub goal_auto_retry: i64,
    pub write_lease_max_wait_minutes: i64,
    pub output_style: String,
    /// Retired (automatic plan mode); always reads "off" after a load.
    pub auto_plan: String,
    pub reasoning_language: String,
    pub turn_narration: String,
    /// Retired classifier selector, cleared on load.
    pub auto_plan_classifier: String,
    /// Fold at this share of the model window; 0.90 is the built-in default.
    pub compact_ratio: f64,
    /// 0 selects the built-in 0.50.
    pub checkpoint_ceiling_ratio: f64,
    pub embedded_diff_detection: Option<bool>,
    /// Legacy Plan-mode bash allow list; Plan bash reads [permissions] now.
    pub plan_mode_read_only_commands: Vec<String>,
    /// The user's system persona; absent means no contribution.
    pub persona: PersonaSection,
    /// Seconds an `ask` question waits before the host skips it; 0, the
    /// default, waits as long as it takes. User file only.
    pub ask_timeout_seconds: i64,
}

impl Default for AgentSection {
    fn default() -> Self {
        Self {
            system_prompt: default_system_prompt().to_owned(),
            system_prompt_file: String::new(),
            max_steps: 0,
            planner_max_steps: 0,
            temperature: 0.0,
            planner_model: String::new(),
            title_model: String::new(),
            guardian_model: String::new(),
            guardian_temperature: 0.0,
            recovery_model: String::new(),
            subagent_model: String::new(),
            subagent_models: BTreeMap::new(),
            vision_model: String::new(),
            web_search_model: String::new(),
            triage_model: String::new(),
            decision_model: String::new(),
            advisor_model: String::new(),
            screen_external_content: false,
            subagent_effort: String::new(),
            subagent_efforts: BTreeMap::new(),
            max_subagent_depth: 8,
            max_side_sessions: 0,
            max_queued_inputs: 0,
            max_provider_retries: 10,
            goal_token_budget: 0,
            max_subagent_concurrency: 0,
            max_parallel_writers: 0,
            subagent_claims: "optimistic".to_owned(),
            write_lease: "optimistic".to_owned(),
            plan_approval: "ask".to_owned(),
            default_mode: "normal".to_owned(),
            goal_auto_retry: 0,
            write_lease_max_wait_minutes: 0,
            output_style: String::new(),
            auto_plan: "off".to_owned(),
            reasoning_language: String::new(),
            turn_narration: String::new(),
            auto_plan_classifier: String::new(),
            compact_ratio: 0.90,
            checkpoint_ceiling_ratio: 0.0,
            embedded_diff_detection: None,
            plan_mode_read_only_commands: Vec::new(),
            persona: PersonaSection::default(),
            ask_timeout_seconds: 0,
        }
    }
}

/// Normalizes agent.reasoning_language to `auto`|`zh`|`en`
/// (config.go NormalizeReasoningLanguage). The model-following aliases the
/// reply language does not accept resolve to auto here.
pub fn normalize_reasoning_language(raw: &str) -> &'static str {
    match raw.trim().to_lowercase().as_str() {
        "" | "auto" | "follow" | "conversation" | "detect" | "default" | "model"
        | "model-default" | "model_default" | "provider" => "auto",
        "zh" | "cn" | "chinese" | "中文" => "zh",
        "en" | "english" => "en",
        _ => "auto",
    }
}

/// The default session mode: Plan only when the value is exactly `plan`
/// (default_mode.go DefaultPlanMode).
pub fn default_plan_mode(raw: &str) -> bool {
    raw.trim().eq_ignore_ascii_case("plan")
}

/// The two narration levels the pane offers (`turn_narration.go:6-9`).
pub const TURN_NARRATION_BRIEF: &str = "brief";
pub const TURN_NARRATION_DETAILED: &str = "detailed";

/// Normalizes agent.turn_narration: `detailed` in no other spelling, and every
/// other word — including an unset key — is brief (turn_narration.go:12-17).
pub fn normalize_turn_narration(raw: &str) -> &'static str {
    if raw.trim().eq_ignore_ascii_case(TURN_NARRATION_DETAILED) {
        TURN_NARRATION_DETAILED
    } else {
        TURN_NARRATION_BRIEF
    }
}

impl Config {
    /// The level the next turn carries (Go `Config.TurnNarration`): the stored
    /// word resolved, so a reader sees what the file means rather than how it
    /// was spelled.
    pub fn turn_narration(&self) -> &'static str {
        normalize_turn_narration(&self.agent.turn_narration)
    }
}

#[cfg(test)]
mod tests {
    use super::{
        AgentSection, Config, DEFAULT_SYSTEM_PROMPT, PersonaSection, TURN_NARRATION_BRIEF,
        TURN_NARRATION_DETAILED, default_plan_mode, default_system_prompt,
        normalize_reasoning_language, normalize_turn_narration,
    };

    /// `NormalizeTurnNarration` (turn_narration.go:12-17) has two answers and no
    /// error arm: only the one word, trimmed and case-folded, is detailed.
    #[test]
    fn turn_narration_resolves_to_brief_or_detailed() {
        for (raw, want) in [
            ("", TURN_NARRATION_BRIEF),
            ("   ", TURN_NARRATION_BRIEF),
            ("brief", TURN_NARRATION_BRIEF),
            ("BRIEF", TURN_NARRATION_BRIEF),
            ("detailed", TURN_NARRATION_DETAILED),
            (" DETAILED ", TURN_NARRATION_DETAILED),
            ("Detailed", TURN_NARRATION_DETAILED),
            ("verbose", TURN_NARRATION_BRIEF),
            ("off", TURN_NARRATION_BRIEF),
            ("detail", TURN_NARRATION_BRIEF),
        ] {
            assert_eq!(normalize_turn_narration(raw), want, "level = {raw:?}");
        }
    }

    /// The accessor is what a pane reads (turn_narration_settings.go:23), so an
    /// unset key resolves rather than answering the empty string it stores.
    #[test]
    fn the_resolved_level_reads_through_the_accessor() {
        let mut config = Config::default();
        assert!(config.agent.turn_narration.is_empty());
        assert_eq!(config.turn_narration(), TURN_NARRATION_BRIEF);

        config.agent.turn_narration = "verbose".to_owned();
        assert_eq!(config.turn_narration(), TURN_NARRATION_BRIEF);

        config.agent.turn_narration = " detailed ".to_owned();
        assert_eq!(config.turn_narration(), TURN_NARRATION_DETAILED);
    }

    #[test]
    fn the_default_prompt_is_the_three_reference_lines() {
        // config.md §2: config.go:1307-1309 verbatim, no trailing newline.
        assert_eq!(default_system_prompt(), DEFAULT_SYSTEM_PROMPT);
        assert_eq!(
            DEFAULT_SYSTEM_PROMPT,
            "You are Reasonix, a coding agent.\n\
             Use the available tools when they help you complete the user's request.\n\
             Keep changes focused and responses concise."
        );
        assert!(!DEFAULT_SYSTEM_PROMPT.ends_with('\n'));
    }

    #[test]
    fn reasoning_language_accepts_the_model_following_aliases() {
        // config.md §3: the reasoning matrix is the reply matrix plus the
        // model-following spellings.
        for raw in [
            "",
            "auto",
            "follow",
            "conversation",
            "detect",
            "default",
            "model",
            "model-default",
            "model_default",
            "provider",
            "  MODEL  ",
        ] {
            assert_eq!(normalize_reasoning_language(raw), "auto", "raw = {raw:?}");
        }
        for raw in ["zh", "CN", "chinese", "中文"] {
            assert_eq!(normalize_reasoning_language(raw), "zh", "raw = {raw:?}");
        }
        for raw in ["en", "ENGLISH"] {
            assert_eq!(normalize_reasoning_language(raw), "en", "raw = {raw:?}");
        }
        assert_eq!(normalize_reasoning_language("fr"), "auto");
    }

    #[test]
    fn default_mode_is_plan_only_for_the_plan_spelling() {
        assert!(default_plan_mode("plan"));
        assert!(default_plan_mode(" PLAN "));
        assert!(!default_plan_mode("normal"));
        assert!(!default_plan_mode(""));
        assert!(!default_plan_mode("planner"));
    }

    #[test]
    fn persona_defaults_to_no_contribution() {
        // persona.go: the zero value means "no persona"; include_runtime_context
        // absent means true at read time.
        let persona = PersonaSection::default();
        assert_eq!(persona.prefix, "");
        assert_eq!(persona.suffix, "");
        assert!(persona.include_runtime_context.is_none());
    }

    #[test]
    fn ask_timeout_defaults_to_zero_wait() {
        // ask_timeout.go: 0, the default, waits as long as it takes.
        let agent = AgentSection::default();
        assert_eq!(agent.ask_timeout_seconds, 0);
    }

    #[test]
    fn ask_timeout_decodes() {
        let agent: AgentSection =
            toml::from_str("ask_timeout_seconds = 300\n").expect("agent document decodes");
        assert_eq!(agent.ask_timeout_seconds, 300);
    }

    #[test]
    fn persona_decodes_its_table_keys() {
        let agent: AgentSection = toml::from_str(
            r#"
[persona]
prefix = "Act as a terse reviewer."
suffix = "Cite files."
include_runtime_context = false
"#,
        )
        .expect("persona document decodes");
        assert_eq!(agent.persona.prefix, "Act as a terse reviewer.");
        assert_eq!(agent.persona.suffix, "Cite files.");
        assert_eq!(agent.persona.include_runtime_context, Some(false));
    }
}
