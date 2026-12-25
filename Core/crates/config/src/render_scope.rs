//! Render scope matrix and project delta (CONFIG-025, config.md §14; `render.go`).
//!
//! Three scopes gate which sections a save renders:
//! - `Full`     — the annotated reference template, all sections;
//! - `User`     — user/global file; project-only sections stay commented or out;
//! - `Project`  — `./reasonix.toml`; only fields that differ from built-in
//!   defaults, and only sections a project may set.
//!
//! The Rust `Config` models a subset of the reference sections. Sections the
//! schema has not carried yet (`[environment]`, `[cli]`,
//! `[tools.shell]`, `[lsp]`, `[browser]`, `[skills]`,
//! `[tools.background_jobs]`, OTLP remote etc.) are gated here by
//! scope decision only; their template bodies are a documented wip until the
//! section lands in `model.rs`.

use std::collections::BTreeMap;

use reasonix_contract::pricing::amount::currency_symbol;

use crate::agent::{AgentSection, PersonaSection};
use crate::desktop::{AppearanceSection, DesktopSection, WallpaperSection, WallpaperSectionLayer};
use crate::memory::MemorySection;
use crate::model::Config;
use crate::plugin::PluginEntry;
use crate::provider::ProviderEntry;
use crate::sandbox::{PermissionsSection, SandboxSection};
use crate::toml_lex::{quote_toml_string, render_toml_key_part};
use crate::tools::{ShellSection, ToolsSection};
use crate::ui::UiSection;

/// Which config file a render targets (`render.go:36-51`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RenderScope {
    /// Annotated reference template for a full save.
    #[default]
    Full,
    /// The user/global file.
    User,
    /// The project-local `reasonix.toml`.
    Project,
}

impl RenderScope {
    /// Parses the scope spelling; anything unrecognized falls back to Full,
    /// matching the reference's default.
    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_lowercase().as_str() {
            "user" => Self::User,
            "project" => Self::Project,
            _ => Self::Full,
        }
    }

    /// The canonical scope spelling.
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Full => "full",
            Self::User => "user",
            Self::Project => "project",
        }
    }
}

/// Shared gate: user/global scopes always render a section; project scopes do
/// so only when it differs from defaults.
fn section_differs(scope: RenderScope, differs: bool) -> bool {
    match scope {
        RenderScope::Project => differs,
        _ => true,
    }
}

/// `[ui]` gate (`render.go:699-704`): project compares the whole section to
/// defaults; non-project renders it.
pub fn should_render_ui(c: &Config, defaults: &Config, scope: RenderScope) -> bool {
    section_differs(scope, c.ui != defaults.ui)
}

/// `[[providers]]` gate (`render.go:744-749`): project compares the entry
/// slice to the shipped baseline; non-project renders it.
pub fn should_render_providers(c: &Config, defaults: &Config, scope: RenderScope) -> bool {
    section_differs(scope, c.providers != defaults.providers)
}

/// `[agent].system_prompt` gate (`render.go:785-790`): Full always; the other
/// scopes only when a non-blank prompt differs from the built-in default.
pub fn should_render_system_prompt(c: &Config, defaults: &Config, scope: RenderScope) -> bool {
    match scope {
        RenderScope::Full => true,
        _ => {
            !c.agent.system_prompt.trim().is_empty()
                && c.agent.system_prompt != defaults.agent.system_prompt
        }
    }
}

/// Gate for sections the Rust schema has not modeled yet: project renders
/// nothing until the section lands; non-project keeps the reference behaviour
/// of always rendering.
pub fn should_render_unmodeled_section(scope: RenderScope) -> bool {
    !matches!(scope, RenderScope::Project)
}

/// Keeps entries in their owning scope (`render.go:372-392`). The Rust
/// `PluginEntry` does not carry the source tag yet, so provenance filtering is
/// a wip: every entry passes through; tag-based exclusion attaches when the
/// source field lands.
pub fn plugins_for_scope(plugins: &[PluginEntry], scope: RenderScope) -> Vec<&PluginEntry> {
    match scope {
        RenderScope::Full => plugins.iter().collect(),
        RenderScope::User | RenderScope::Project => plugins.iter().collect(),
    }
}

// ---------------------------------------------------------------------------
// Render primitives (`render.go:836-951`).
// ---------------------------------------------------------------------------

/// Renders a string array: `["a", "b"]` (`render.go:842-848`).
pub fn render_string_array(items: &[String]) -> String {
    let quoted: Vec<String> = items.iter().map(|item| quote_toml_string(item)).collect();
    format!("[{}]", quoted.join(", "))
}

/// Renders a sorted string map inline: `{ a = "1", b = "2" }`
/// (`render.go:850-863`).
pub fn render_string_map(map: &BTreeMap<String, String>) -> String {
    if map.is_empty() {
        return "{}".to_owned();
    }
    let parts: Vec<String> = map
        .iter()
        .map(|(k, v)| format!("{} = {}", render_toml_key_part(k), quote_toml_string(v)))
        .collect();
    format!("{{ {} }}", parts.join(", "))
}

/// Renders a sorted int map inline: `{ a = 1, b = 2 }` (`render.go:865-878`).
pub fn render_int_map(map: &BTreeMap<String, i64>) -> String {
    if map.is_empty() {
        return "{}".to_owned();
    }
    let parts: Vec<String> = map
        .iter()
        .filter(|(_, v)| **v > 0)
        .map(|(k, v)| format!("{} = {v}", render_toml_key_part(k)))
        .collect();
    if parts.is_empty() {
        return "{}".to_owned();
    }
    format!("{{ {} }}", parts.join(", "))
}

/// Renders a rule list; rules are strings, quoted like any other array.
pub fn render_rule_list(rules: &[String]) -> String {
    render_string_array(rules)
}

/// Shortest round-trip float, mirroring Go `strconv.FormatFloat(v, 'g', -1, 64)`
/// (`render.go:814-820`).
pub fn format_float(value: f64) -> String {
    format!("{value}")
}

fn render_memory_config(out: &mut String, memory: &MemorySection) {
    out.push_str("[memory]\n");
    if memory.pinned_budget_chars > 0 {
        out.push_str(&format!(
            "pinned_budget_chars = {}   # ceiling on total pinned-body characters in the cached prefix\n",
            memory.pinned_budget_chars
        ));
    } else {
        out.push_str("# pinned_budget_chars = 1500   # cap pinned guidance; unset = no ceiling, /memory reports the cost\n");
    }
    if memory.recall_limit > 0 {
        out.push_str(&format!(
            "recall_limit = {}   # facts automatic recall may inject per turn\n",
            memory.recall_limit
        ));
    } else {
        out.push_str("# recall_limit = 4   # facts automatic recall may inject per turn\n");
    }
    if !memory.proactive.trim().is_empty() {
        out.push_str(&format!(
            "proactive = {}   # ask|auto|off; whether the model asks before remembering, writes on its own, or is not offered the remember tool\n",
            quote_toml_string(&memory.proactive)
        ));
    } else {
        out.push_str(
            "# proactive = \"ask\"   # ask|auto|off; whether the model asks before remembering\n",
        );
    }
    if memory.recall_max_chars > 0 {
        out.push_str(&format!(
            "recall_max_chars = {}   # total size of that injection\n\n",
            memory.recall_max_chars
        ));
    } else {
        out.push_str("# recall_max_chars = 2400   # total size of that injection\n\n");
    }
}

/// Writes `s` as a `"""` basic string that decodes back to `s`
/// (`render_agent.go:102-121`).
pub fn toml_multiline_basic_string(s: &str) -> String {
    let mut out = String::from("\"\"\"\n");
    let bytes = s.as_bytes();
    for (i, &ch) in bytes.iter().enumerate() {
        match ch {
            b'\\' => out.push_str("\\\\"),
            b'"' if i == bytes.len() - 1 || bytes[i + 1] == b'"' => out.push_str("\\\""),
            b'\n' | b'\t' => out.push(ch as char),
            0x20..=0x7e => out.push(ch as char),
            _ => out.push_str(&format!("\\u{ch:04X}")),
        }
    }
    out.push_str("\"\"\"");
    out
}

// ---------------------------------------------------------------------------
// Project delta (`render.go:398-650`).
// ---------------------------------------------------------------------------

/// Clean TOML holding only fields that differ from built-in defaults. Compare
/// against `Config::default()`, not against another loaded file; the delta
/// merges into a project file through the surgery layer.
pub fn render_toml_project_delta(c: &Config) -> String {
    let defaults = Config::default();
    let mut out = String::new();

    if c.config_version != defaults.config_version {
        out.push_str(&format!("config_version = {}\n", c.config_version));
    }
    if c.default_model != defaults.default_model {
        out.push_str(&format!(
            "default_model = {}\n",
            quote_toml_string(&c.default_model)
        ));
    }
    if c.language != defaults.language {
        out.push_str(&format!("language = {}\n", quote_toml_string(&c.language)));
    }

    render_ui_delta(&mut out, &c.ui, &defaults.ui);
    render_agent_delta(&mut out, &c.agent, &defaults.agent, false);
    render_providers_delta(&mut out, &c.providers, &defaults.providers);
    render_tools_delta(&mut out, &c.tools, &defaults.tools, false);
    render_permissions_delta(&mut out, &c.permissions, &defaults.permissions);
    render_sandbox_delta(&mut out, &c.sandbox, &defaults.sandbox);
    render_plugins_delta(&mut out, &c.plugins);

    out
}

fn push_str_if_neq(buf: &mut String, key: &str, value: &str, default: &str) {
    if value != default {
        buf.push_str(&format!("{key} = {value}\n"));
    }
}

fn render_ui_delta(buf: &mut String, c: &UiSection, d: &UiSection) {
    if c == d {
        return;
    }
    let mut section = String::new();
    push_str_if_neq(
        &mut section,
        "theme",
        &quote_toml_string(&c.theme),
        &quote_toml_string(&d.theme),
    );
    push_str_if_neq(
        &mut section,
        "theme_style",
        &quote_toml_string(&c.theme_style),
        &quote_toml_string(&d.theme_style),
    );
    push_str_if_neq(
        &mut section,
        "shortcut_layout",
        &quote_toml_string(&c.shortcut_layout),
        &quote_toml_string(&d.shortcut_layout),
    );
    push_str_if_neq(
        &mut section,
        "close_behavior",
        &quote_toml_string(&c.close_behavior),
        &quote_toml_string(&d.close_behavior),
    );
    push_str_if_neq(
        &mut section,
        "cursor_shape",
        &quote_toml_string(&c.cursor_shape),
        &quote_toml_string(&d.cursor_shape),
    );
    push_str_if_neq(
        &mut section,
        "command_mode",
        &quote_toml_string(&c.command_mode),
        &quote_toml_string(&d.command_mode),
    );
    push_ui_flags(&mut section, c, d);
    if !section.is_empty() {
        buf.push_str("[ui]\n");
        buf.push_str(&section);
        buf.push('\n');
    }
}

/// The `[ui]` drawing booleans, in template order. Both `[ui]` writers call this:
/// the project delta opens its own section, and the user file's block names the
/// theme first — a pane that flips one of these has to reach both files.
fn push_ui_flags(section: &mut String, c: &UiSection, d: &UiSection) {
    if c.show_reasoning != d.show_reasoning {
        section.push_str(&format!("show_reasoning = {}\n", c.show_reasoning));
    }
    if c.show_turn_usage != d.show_turn_usage {
        section.push_str(&format!("show_turn_usage = {}\n", c.show_turn_usage));
    }
    if c.show_changed_files != d.show_changed_files {
        section.push_str(&format!("show_changed_files = {}\n", c.show_changed_files));
    }
    if c.feedback_level_notices != d.feedback_level_notices {
        section.push_str(&format!(
            "feedback_level_notices = {}\n",
            c.feedback_level_notices
        ));
    }
    if c.fold_turn_work != d.fold_turn_work {
        section.push_str(&format!("fold_turn_work = {}\n", c.fold_turn_work));
    }
    if c.show_receipt != d.show_receipt {
        section.push_str(&format!("show_receipt = {}\n", c.show_receipt));
    }
}

fn render_agent_delta(buf: &mut String, c: &AgentSection, d: &AgentSection, user_body: bool) {
    let mut section = String::new();
    render_agent_prompt_delta(&mut section, c, d);
    render_agent_model_delta(&mut section, c, d);
    render_agent_subagent_delta(&mut section, c, d);
    render_agent_boundary_delta(&mut section, c, d);
    if user_body {
        render_agent_unattended_delta(&mut section, c);
    }
    if c.output_style != d.output_style && !c.output_style.is_empty() {
        section.push_str(&format!(
            "output_style = {}\n",
            quote_toml_string(&c.output_style)
        ));
    }
    if user_body {
        render_agent_persona_delta(&mut section, c);
    }
    if !section.is_empty() {
        buf.push_str("[agent]\n");
        buf.push_str(&section);
        buf.push('\n');
    }
}

fn render_agent_prompt_delta(section: &mut String, c: &AgentSection, d: &AgentSection) {
    if !c.system_prompt.trim().is_empty() && c.system_prompt != d.system_prompt {
        section.push_str(&format!(
            "system_prompt = {}\n",
            toml_multiline_basic_string(&c.system_prompt)
        ));
    }
    if c.system_prompt_file != d.system_prompt_file && !c.system_prompt_file.is_empty() {
        section.push_str(&format!(
            "system_prompt_file = {}\n",
            quote_toml_string(&c.system_prompt_file)
        ));
    }
}

fn render_agent_model_delta(section: &mut String, c: &AgentSection, d: &AgentSection) {
    if c.temperature != d.temperature {
        section.push_str(&format!("temperature = {}\n", format_float(c.temperature)));
    }
    if c.recovery_model != d.recovery_model && !c.recovery_model.is_empty() {
        section.push_str(&format!(
            "recovery_model = {}\n",
            quote_toml_string(&c.recovery_model)
        ));
    }
    if c.compact_ratio != d.compact_ratio {
        section.push_str(&format!(
            "compact_ratio = {}\n",
            format_float(c.compact_ratio)
        ));
    }
    if !c.plan_mode_read_only_commands.is_empty()
        && c.plan_mode_read_only_commands != d.plan_mode_read_only_commands
    {
        section.push_str(&format!(
            "plan_mode_read_only_commands = {}\n",
            render_string_array(&c.plan_mode_read_only_commands)
        ));
    }
    for (value, default, name) in [
        (&c.web_search_model, &d.web_search_model, "web_search_model"),
        (&c.title_model, &d.title_model, "title_model"),
        (&c.planner_model, &d.planner_model, "planner_model"),
    ] {
        if value != default && !value.is_empty() {
            section.push_str(&format!("{name} = {}\n", quote_toml_string(value)));
        }
    }
}

fn render_agent_subagent_delta(section: &mut String, c: &AgentSection, d: &AgentSection) {
    if c.subagent_model != d.subagent_model && !c.subagent_model.is_empty() {
        section.push_str(&format!(
            "subagent_model = {}\n",
            quote_toml_string(&c.subagent_model)
        ));
    }
    if !c.subagent_models.is_empty() && c.subagent_models != d.subagent_models {
        section.push_str(&format!(
            "subagent_models = {}\n",
            render_string_map(&c.subagent_models)
        ));
    }
    if c.subagent_effort != d.subagent_effort && !c.subagent_effort.is_empty() {
        section.push_str(&format!(
            "subagent_effort = {}\n",
            quote_toml_string(&c.subagent_effort)
        ));
    }
    if !c.subagent_efforts.is_empty() && c.subagent_efforts != d.subagent_efforts {
        section.push_str(&format!(
            "subagent_efforts = {}\n",
            render_string_map(&c.subagent_efforts)
        ));
    }
    if c.max_subagent_depth != d.max_subagent_depth {
        section.push_str(&format!("max_subagent_depth = {}\n", c.max_subagent_depth));
    }
}

/// The `[agent]` keys the settings panes own (render.go:188-192,
/// goal_auto_retry.go:21). A pane that loads its key but does not render it here
/// answers a save with a file the next read contradicts.
fn render_agent_boundary_delta(section: &mut String, c: &AgentSection, d: &AgentSection) {
    for (value, default, key) in [
        (&c.plan_approval, &d.plan_approval, "plan_approval"),
        (&c.default_mode, &d.default_mode, "default_mode"),
        (&c.subagent_claims, &d.subagent_claims, "subagent_claims"),
        (&c.write_lease, &d.write_lease, "write_lease"),
        (&c.turn_narration, &d.turn_narration, "turn_narration"),
    ] {
        if !value.is_empty() && value != default {
            section.push_str(&format!("{key} = {}\n", quote_toml_string(value.as_str())));
        }
    }
    if c.write_lease_max_wait_minutes != d.write_lease_max_wait_minutes {
        section.push_str(&format!(
            "write_lease_max_wait_minutes = {}\n",
            c.write_lease_max_wait_minutes
        ));
    }
    if c.goal_auto_retry != d.goal_auto_retry {
        section.push_str(&format!("goal_auto_retry = {}\n", c.goal_auto_retry));
    }
}

/// `renderUnattended` (`goal_auto_retry.go:19-22`) through the delta lens. A
/// zero timeout renders Go's commented placeholder, which patch reads as no
/// key — so restoring the default drops the line instead of pinning a 0 the
/// pane would read back as the on-state 300.
fn render_agent_unattended_delta(section: &mut String, c: &AgentSection) {
    if c.ask_timeout_seconds > 0 {
        section.push_str(&format!(
            "ask_timeout_seconds = {}\n",
            c.ask_timeout_seconds
        ));
    }
}

/// `renderPersonaTable` (`persona.go:75-87`) behind the user-body guard at
/// `render.go:199`: the user's own identity never enters a project file, and a
/// persona that contributes nothing renders no table at all.
fn render_agent_persona_delta(section: &mut String, c: &AgentSection) {
    let persona = crate::mutator::normalize_persona(&c.persona);
    if persona == PersonaSection::default() {
        return;
    }
    section.push_str("\n[agent.persona]\n");
    if !persona.prefix.is_empty() {
        section.push_str(&format!(
            "prefix = {}\n",
            toml_multiline_basic_string(&persona.prefix)
        ));
    }
    if !persona.suffix.is_empty() {
        section.push_str(&format!(
            "suffix = {}\n",
            toml_multiline_basic_string(&persona.suffix)
        ));
    }
    if let Some(include) = persona.include_runtime_context {
        section.push_str(&format!(
            "include_runtime_context = {include}   # false omits the probed environment section and offline note\n"
        ));
    }
}

fn render_providers_delta(buf: &mut String, c: &[ProviderEntry], d: &[ProviderEntry]) {
    if c == d {
        return;
    }
    for provider in c {
        render_provider_entry(buf, provider);
        buf.push('\n');
    }
}

/// The per-model declarations the desktop writes (`providers.model_overrides`):
/// the reader resolves them after the entry defaults, and a save that dropped
/// them would silently forget every declared context window.
fn render_provider_model_overrides(buf: &mut String, provider: &ProviderEntry) {
    for (model, over) in &provider.model_overrides {
        buf.push_str(&format!(
            "[providers.model_overrides.{}]\n",
            render_toml_key_part(model)
        ));
        if !over.reasoning_protocol.is_empty() {
            buf.push_str(&format!(
                "reasoning_protocol = {}\n",
                quote_toml_string(&over.reasoning_protocol)
            ));
        }
        if !over.supported_efforts.is_empty() {
            buf.push_str(&format!(
                "supported_efforts = {}\n",
                render_string_array(&over.supported_efforts)
            ));
        }
        if !over.default_effort.is_empty() {
            buf.push_str(&format!(
                "default_effort = {}\n",
                quote_toml_string(&over.default_effort)
            ));
        }
        if let Some(vision) = over.vision {
            buf.push_str(&format!("vision = {vision}\n"));
        }
        buf.push_str(&format!("context_window = {}\n", over.context_window));
        if over.max_output_tokens > 0 {
            buf.push_str(&format!("max_output_tokens = {}\n", over.max_output_tokens));
        }
    }
}

/// Plain `[[providers]]` body (`render_providers.go renderProviderEntryPlain`):
/// every persisted field the entry declares, no annotations. Runtime-only
/// fields (`resolved_api_key`, `resolved_source`) are never written.
fn render_provider_entry(buf: &mut String, provider: &ProviderEntry) {
    buf.push_str("[[providers]]\n");
    render_provider_identity(buf, provider);
    render_provider_transport(buf, provider);
    render_provider_pricing(buf, provider);
    render_provider_capabilities(buf, provider);
    render_provider_reasoning(buf, provider);
}

fn render_provider_identity(buf: &mut String, provider: &ProviderEntry) {
    buf.push_str(&format!("name = {}\n", quote_toml_string(&provider.name)));
    buf.push_str(&format!("kind = {}\n", quote_toml_string(&provider.kind)));
    buf.push_str(&format!(
        "base_url = {}\n",
        quote_toml_string(&provider.base_url)
    ));
    if !provider.chat_url.is_empty() {
        buf.push_str(&format!(
            "chat_url = {}\n",
            quote_toml_string(&provider.chat_url)
        ));
    }
    if !provider.request_url.is_empty() {
        buf.push_str(&format!(
            "request_url = {}\n",
            quote_toml_string(&provider.request_url)
        ));
    }
    if !provider.models.is_empty() {
        buf.push_str(&format!(
            "models = {}\n",
            render_string_array(&provider.models)
        ));
        if !provider.default.is_empty() {
            buf.push_str(&format!(
                "default = {}\n",
                quote_toml_string(&provider.default)
            ));
        }
    } else if !provider.model.is_empty() {
        buf.push_str(&format!("model = {}\n", quote_toml_string(&provider.model)));
    }
    if !provider.models_url.is_empty() {
        buf.push_str(&format!(
            "models_url = {}\n",
            quote_toml_string(&provider.models_url)
        ));
    }
    // renderProviderIdentity: the slot is always written, even when empty.
    buf.push_str(&format!(
        "api_key_env = {}\n",
        quote_toml_string(&provider.api_key_env)
    ));
    if !provider.display_name.trim().is_empty() {
        buf.push_str(&format!(
            "display_name = {}\n",
            quote_toml_string(provider.display_name.trim())
        ));
    }
    if !provider.model_aliases.is_empty() {
        buf.push_str(&format!(
            "model_aliases = {}\n",
            render_string_map(&provider.model_aliases)
        ));
    }
    if provider.hide_model_prefix {
        buf.push_str("hide_model_prefix = true\n");
    }
    if !provider.preset_id.is_empty() {
        buf.push_str(&format!(
            "preset_id = {}\n",
            quote_toml_string(&provider.preset_id)
        ));
    }
    if provider.preset_version > 0 {
        buf.push_str(&format!("preset_version = {}\n", provider.preset_version));
    }
}

fn render_provider_transport(buf: &mut String, provider: &ProviderEntry) {
    if !provider.headers.is_empty() {
        buf.push_str(&format!(
            "headers = {}\n",
            render_string_map(&provider.headers)
        ));
    }
    if !provider.extra_body.is_empty() {
        buf.push_str(&format!(
            "extra_body = {}\n",
            render_any_map(&provider.extra_body)
        ));
    }
    if provider.auth_header {
        buf.push_str("auth_header = true\n");
    }
    if !provider.responses_mode.is_empty() {
        buf.push_str(&format!(
            "responses_mode = {}\n",
            quote_toml_string(&provider.responses_mode)
        ));
    }
    if let Some(stateful) = provider.responses_stateful {
        buf.push_str(&format!("responses_stateful = {stateful}\n"));
    }
    if !provider.balance_url.is_empty() {
        buf.push_str(&format!(
            "balance_url = {}\n",
            quote_toml_string(&provider.balance_url)
        ));
    }
    if !provider.balance_format.is_empty() {
        buf.push_str(&format!(
            "balance_format = {}\n",
            quote_toml_string(&provider.balance_format)
        ));
    }
    if provider.context_window > 0 {
        buf.push_str(&format!("context_window = {}\n", provider.context_window));
    }
    if provider.max_output_tokens != 0 {
        buf.push_str(&format!(
            "max_output_tokens = {}\n",
            provider.max_output_tokens
        ));
    }
}

fn render_provider_pricing(buf: &mut String, provider: &ProviderEntry) {
    if provider.idle_timeout_seconds > 0 {
        buf.push_str(&format!(
            "idle_timeout_seconds = {}\n",
            provider.idle_timeout_seconds
        ));
    }
    if let Some(retries) = provider.perseveration_retries {
        buf.push_str(&format!("perseveration_retries = {retries}\n"));
    }
    if let Some(price) = &provider.price {
        buf.push_str(&format!("price = {}\n", render_pricing_inline(price)));
    }
    if !provider.prices.is_empty() {
        buf.push_str(&format!(
            "prices = {}\n",
            render_pricing_map(&provider.prices)
        ));
    }
    if !provider.billing_currency.trim().is_empty() {
        buf.push_str(&format!(
            "billing_currency = {}\n",
            quote_toml_string(&currency_symbol(&provider.billing_currency))
        ));
    }
    if !provider.billing_mode.trim().is_empty() && provider.billing_mode.trim() != "payg" {
        buf.push_str(&format!(
            "billing_mode = {}\n",
            quote_toml_string(provider.billing_mode.trim())
        ));
    }
}

fn render_provider_capabilities(buf: &mut String, provider: &ProviderEntry) {
    if !provider.thinking.is_empty() {
        buf.push_str(&format!(
            "thinking = {}\n",
            quote_toml_string(&provider.thinking)
        ));
    }
    if !provider.effort.is_empty() {
        buf.push_str(&format!(
            "effort = {}\n",
            quote_toml_string(&provider.effort)
        ));
    }
    if provider.vision {
        buf.push_str("vision = true\n");
    }
    if !provider.vision_models.is_empty() {
        buf.push_str(&format!(
            "vision_models = {}\n",
            render_string_array(&provider.vision_models)
        ));
    }
    if !provider.video_models.is_empty() {
        buf.push_str(&format!(
            "video_models = {}\n",
            render_string_array(&provider.video_models)
        ));
    }
    if !provider.video_protocol.is_empty() {
        buf.push_str(&format!(
            "video_protocol = {}\n",
            quote_toml_string(&provider.video_protocol)
        ));
    }
    if !provider.vision_detail.is_empty() {
        buf.push_str(&format!(
            "vision_detail = {}\n",
            quote_toml_string(&provider.vision_detail)
        ));
    }
    if let Some(web_search) = provider.web_search {
        buf.push_str(&format!("web_search = {web_search}\n"));
    }
}

fn render_provider_reasoning(buf: &mut String, provider: &ProviderEntry) {
    if !provider.reasoning_protocol.is_empty() {
        buf.push_str(&format!(
            "reasoning_protocol = {}\n",
            quote_toml_string(&provider.reasoning_protocol)
        ));
    }
    if !provider.supported_efforts.is_empty() {
        buf.push_str(&format!(
            "supported_efforts = {}\n",
            render_string_array(&provider.supported_efforts)
        ));
    }
    if !provider.default_effort.is_empty() {
        buf.push_str(&format!(
            "default_effort = {}\n",
            quote_toml_string(&provider.default_effort)
        ));
    }
    if !provider.model_overrides.is_empty() {
        render_provider_model_overrides(buf, provider);
    }
    if provider.no_proxy {
        buf.push_str("no_proxy = true\n");
    }
    if provider.cache_ttl_minutes > 0 {
        buf.push_str(&format!(
            "cache_ttl_minutes = {}\n",
            provider.cache_ttl_minutes
        ));
    }
}

/// `renderPricingInline` (`render.go:652-665`).
fn render_inline_string_table(values: &BTreeMap<String, String>) -> String {
    let mut out = String::from("{ ");
    for (index, (key, value)) in values.iter().enumerate() {
        if index > 0 {
            out.push_str(", ");
        }
        out.push_str(&format!(
            "{} = {}",
            quote_toml_string(key),
            quote_toml_string(value)
        ));
    }
    out.push_str(" }");
    out
}

fn render_pricing_inline(price: &crate::provider::Pricing) -> String {
    let mut out = format!(
        "{{ cache_hit = {}, input = {}, output = {}, currency = {}",
        format_float(price.cache_hit),
        format_float(price.input),
        format_float(price.output),
        quote_toml_string(&currency_symbol(&price.currency))
    );
    if !price.source_url.is_empty() {
        out.push_str(&format!(
            ", source_url = {}",
            quote_toml_string(&price.source_url)
        ));
    }
    if !price.checked.is_empty() {
        out.push_str(&format!(
            ", checked = {}",
            quote_toml_string(&price.checked)
        ));
    }
    out.push_str(" }");
    out
}

/// `renderPricingMap` (`render.go:666-687`): model-keyed inline tables.
fn render_pricing_map(prices: &BTreeMap<String, crate::provider::Pricing>) -> String {
    if prices.is_empty() {
        return "{}".to_owned();
    }
    let mut parts = Vec::new();
    for (model, price) in prices {
        if model.trim().is_empty() {
            continue;
        }
        parts.push(format!(
            "{} = {}",
            quote_toml_string(model),
            render_pricing_inline(price)
        ));
    }
    if parts.is_empty() {
        return "{}".to_owned();
    }
    format!("{{ {} }}", parts.join(", "))
}

/// `renderAnyMap` / `renderAnyValue` (`render.go:862-943`): an inline TOML
/// table for `extra_body` and other any-valued maps. Values this renderer
/// cannot express are dropped, as the reference does.
fn render_any_map(map: &BTreeMap<String, toml::Value>) -> String {
    let mut parts = Vec::new();
    for (key, value) in map {
        if key.trim().is_empty() {
            continue;
        }
        if let Some(rendered) = render_any_value(value) {
            parts.push(format!("{} = {rendered}", quote_toml_string(key)));
        }
    }
    if parts.is_empty() {
        return "{}".to_owned();
    }
    format!("{{ {} }}", parts.join(", "))
}

fn render_any_value(value: &toml::Value) -> Option<String> {
    match value {
        toml::Value::String(text) => Some(quote_toml_string(text)),
        toml::Value::Integer(number) => Some(number.to_string()),
        toml::Value::Float(number) => Some(format_float(*number)),
        toml::Value::Boolean(flag) => Some(flag.to_string()),
        toml::Value::Datetime(time) => Some(time.to_string()),
        toml::Value::Array(items) => {
            let mut parts = Vec::new();
            for item in items {
                parts.push(render_any_value(item)?);
            }
            Some(format!("[{}]", parts.join(", ")))
        }
        toml::Value::Table(map) => {
            let mut parts = Vec::new();
            for (key, item) in map {
                let rendered = render_any_value(item)?;
                parts.push(format!("{} = {rendered}", quote_toml_string(key)));
            }
            Some(format!("{{ {} }}", parts.join(", ")))
        }
    }
}

fn render_tools_delta(buf: &mut String, c: &ToolsSection, d: &ToolsSection, user: bool) {
    let mut section = String::new();
    if !c.enabled.is_empty() && c.enabled != d.enabled {
        section.push_str(&format!("enabled = {}\n", render_string_array(&c.enabled)));
    }
    if !c.disabled.is_empty() && c.disabled != d.disabled {
        section.push_str(&format!(
            "disabled = {}\n",
            render_string_array(&c.disabled)
        ));
    }
    if let Some(seconds) = c.bash_timeout_seconds
        && seconds != 0
    {
        section.push_str(&format!("bash_timeout_seconds = {seconds}\n"));
    }
    if let Some(seconds) = c.mcp_startup_timeout_seconds
        && seconds > 0
    {
        section.push_str(&format!("mcp_startup_timeout_seconds = {seconds}\n"));
    }
    if let Some(seconds) = c.mcp_call_timeout_seconds
        && seconds > 0
    {
        section.push_str(&format!("mcp_call_timeout_seconds = {seconds}\n"));
    }
    if let Some(protect) = c.protect_changed_files {
        section.push_str(&format!("protect_changed_files = {protect}\n"));
    }
    if let Some(browser) = c.browser_tools {
        section.push_str(&format!("browser_tools = {browser}\n"));
    }
    if c.present_files != d.present_files {
        section.push_str(&format!("present_files = {}\n", c.present_files));
    }
    if !c.web_search_backends.is_empty() {
        section.push_str(&format!(
            "web_search_backends = {}\n",
            render_string_array(&c.web_search_backends)
        ));
    }
    if !c.searxng_url.is_empty() {
        section.push_str(&format!(
            "searxng_url = {}\n",
            quote_toml_string(&c.searxng_url)
        ));
    }
    if !c.web_search_paid_allowed.is_empty() {
        section.push_str(&format!(
            "web_search_paid_allowed = {}\n",
            render_string_array(&c.web_search_paid_allowed)
        ));
    }
    if !c.web_fetch_backends.is_empty() {
        section.push_str(&format!(
            "web_fetch_backends = {}\n",
            render_string_array(&c.web_fetch_backends)
        ));
    }
    if !c.web_fetch_paid_allowed.is_empty() {
        section.push_str(&format!(
            "web_fetch_paid_allowed = {}\n",
            render_string_array(&c.web_fetch_paid_allowed)
        ));
    }
    if c.video_url_passthrough {
        section.push_str("video_url_passthrough = true\n");
    }
    if !section.is_empty() {
        buf.push_str("[tools]\n");
        buf.push_str(&section);
        buf.push('\n');
    }
    if !c.mcp_load.is_empty() {
        buf.push_str("[tools.mcp_load]\n");
        for (name, mode) in &c.mcp_load {
            buf.push_str(&format!(
                "{} = {}\n",
                render_toml_key_part(name),
                quote_toml_string(mode)
            ));
        }
        buf.push('\n');
    }
    // `render.go:542-553`: the delta compares prefer/path only. Args and env are
    // the user's alone, so a project file never carries them.
    render_shell_delta(buf, &c.shell, &d.shell, user);
}

fn render_shell_delta(buf: &mut String, c: &ShellSection, d: &ShellSection, user: bool) {
    let mut shell = String::new();
    if c.prefer != d.prefer {
        shell.push_str(&format!("prefer = {}\n", quote_toml_string(&c.prefer)));
    }
    if c.path != d.path {
        shell.push_str(&format!("path = {}\n", quote_toml_string(&c.path)));
    }
    if user && !c.args.is_empty() {
        shell.push_str(&format!("args = {}\n", render_string_array(&c.args)));
    }
    if !shell.is_empty() {
        buf.push_str("[tools.shell]\n");
        buf.push_str(&shell);
        buf.push('\n');
    }
    if user && !c.env.is_empty() {
        buf.push_str("[tools.shell.env]\n");
        for (name, value) in &c.env {
            buf.push_str(&format!(
                "{} = {}\n",
                render_toml_key_part(name),
                quote_toml_string(value)
            ));
        }
        buf.push('\n');
    }
}

fn render_permissions_delta(buf: &mut String, c: &PermissionsSection, d: &PermissionsSection) {
    if c == d {
        return;
    }
    let mut section = String::new();
    if c.mode != d.mode {
        section.push_str(&format!("mode = {}\n", quote_toml_string(c.mode())));
    }
    if !c.allow.is_empty() && c.allow != d.allow {
        section.push_str(&format!("allow = {}\n", render_rule_list(&c.allow)));
    }
    if !c.ask.is_empty() && c.ask != d.ask {
        section.push_str(&format!("ask = {}\n", render_rule_list(&c.ask)));
    }
    if !c.deny.is_empty() && c.deny != d.deny {
        section.push_str(&format!("deny = {}\n", render_rule_list(&c.deny)));
    }
    if !section.is_empty() {
        buf.push_str("[permissions]\n");
        buf.push_str(&section);
        buf.push('\n');
    }
}

fn render_sandbox_delta(buf: &mut String, c: &SandboxSection, d: &SandboxSection) {
    // User-global fields (windows_integrity, host_authorities, allow_devices)
    // never enter a project delta.
    if c.workspace_root == d.workspace_root
        && c.allow_write == d.allow_write
        && c.forbid_read == d.forbid_read
        && c.bash == d.bash
        && c.network == d.network
        && c.allowed_domains == d.allowed_domains
        && c.denied_domains == d.denied_domains
        && c.egress_unlisted == d.egress_unlisted
    {
        return;
    }
    let mut section = String::new();
    if c.workspace_root != d.workspace_root {
        section.push_str(&format!(
            "workspace_root = {}\n",
            quote_toml_string(&c.workspace_root)
        ));
    }
    if c.allow_write != d.allow_write && !c.allow_write.is_empty() {
        section.push_str(&format!(
            "allow_write = {}\n",
            render_string_array(&c.allow_write)
        ));
    }
    if c.forbid_read != d.forbid_read && !c.forbid_read.is_empty() {
        section.push_str(&format!(
            "forbid_read = {}\n",
            render_string_array(&c.forbid_read)
        ));
    }
    if c.bash != d.bash && !c.bash.is_empty() {
        section.push_str(&format!("bash = {}\n", quote_toml_string(&c.bash)));
    }
    if c.network != d.network {
        section.push_str(&format!("network = {}\n", c.network));
    }
    if c.allowed_domains != d.allowed_domains && !c.allowed_domains.is_empty() {
        section.push_str(&format!(
            "allowed_domains = {}\n",
            render_string_array(&c.allowed_domains)
        ));
    }
    if c.denied_domains != d.denied_domains && !c.denied_domains.is_empty() {
        section.push_str(&format!(
            "denied_domains = {}\n",
            render_string_array(&c.denied_domains)
        ));
    }
    if c.egress_unlisted != d.egress_unlisted && !c.egress_unlisted.is_empty() {
        section.push_str(&format!(
            "egress_unlisted = {}\n",
            quote_toml_string(&c.egress_unlisted)
        ));
    }
    if !section.is_empty() {
        buf.push_str("[sandbox]\n");
        buf.push_str(&section);
        buf.push('\n');
    }
}

/// Writes a declared-but-inert table back exactly as the reference's
/// `renderPassthroughTable` does (`passthrough.go:14-26`): a TOML encoder over
/// `{name: table}`, no indentation, and one blank line after. An empty table is
/// left out, so a config that never named it stays byte-identical.
fn render_passthrough_table(out: &mut String, name: &str, table: &BTreeMap<String, toml::Value>) {
    if table.is_empty() {
        return;
    }
    let mut map = toml::map::Map::new();
    let table: toml::map::Map<String, toml::Value> = table
        .iter()
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect();
    map.insert(name.to_owned(), toml::Value::Table(table));
    if let Ok(text) = toml::to_string(&map) {
        out.push_str(&text);
        out.push('\n');
    }
}

/// `[storage]` (render.go:792-804): user-global only, and only once a root is
/// relocated — the move's commit is what makes this table the record of where
/// the data lives, so a project file must never render or override it.
fn render_storage(out: &mut String, c: &Config, scope: RenderScope) {
    if matches!(scope, RenderScope::Project) || c.storage.is_empty() {
        return;
    }
    out.push_str(
        "[storage]   # where data lives; user/global only, ./reasonix.toml cannot override\n",
    );
    for id in crate::roots::root_ids() {
        let Some(dir) = c.storage.get(id.as_str()) else {
            continue;
        };
        let dir = dir.trim();
        if dir.is_empty() || !crate::roots::root_relocatable(id) {
            continue;
        }
        out.push_str(&format!(
            "{} = {}\n",
            render_toml_key_part(id.as_str()),
            quote_toml_string(dir)
        ));
    }
    out.push('\n');
}

/// `[auto_archive]` (`auto_archive.go:54-62`): written only once the user has
/// said something, and the period is the resolved one, so a hand-edited value
/// past the limit is written back held at it.
fn render_auto_archive_section(out: &mut String, c: &Config) {
    if c.auto_archive == crate::auto_archive::AutoArchiveSection::default() {
        return;
    }
    out.push_str("[auto_archive]\n");
    out.push_str(&format!(
        "enabled = {}   # archive conversations idle for `days`; reversible, default off\n",
        c.auto_archive.enabled
    ));
    out.push_str(&format!(
        "days = {}   # idle days before a conversation is archived\n",
        c.auto_archive_days()
    ));
    out.push('\n');
}

/// `[peers]` (`peers_config.go:96-118`): written only once a switch leaves the
/// built-in default, and then both switches are written so the file can turn
/// messaging back on without the second key going stale. Go's comment: an
/// explicit opt-out must survive unrelated saves and later default changes.
fn render_peers_section(out: &mut String, c: &Config) {
    let p = &c.peers;
    if p == &crate::peers::PeersSection::default() {
        return;
    }
    out.push_str("[peers]\n");
    out.push_str(&format!(
        "enabled = {}   # messages between your sessions on this machine; user file only\n",
        p.enabled
    ));
    out.push_str(&format!(
        "dispatch = {}   # the model may hand a task to a session in another of your projects; needs enabled\n",
        p.dispatch
    ));
    if !p.release_projects.is_empty() {
        out.push_str(&format!(
            "release_projects = {}   # projects that take messages from your other sessions without a card\n",
            render_string_array(&p.release_projects)
        ));
    }
    if p.open_nested {
        out.push_str("open_nested = true   # open_projects adds folders inside the asking session's workspace without a card; user file only\n");
    }
    if p.max_dispatch_depth != crate::peers::DEFAULT_MAX_DISPATCH_DEPTH
        || p.max_dispatched_sessions != crate::peers::DEFAULT_MAX_DISPATCHED_SESSIONS
    {
        out.push_str(&format!(
            "max_dispatch_depth = {}   # how many sessions deep a dispatch may chain; 0 for no ceiling\n",
            p.max_dispatch_depth
        ));
        out.push_str(&format!(
            "max_dispatched_sessions = {}   # sessions one session may keep open from its dispatches; 0 for no ceiling\n",
            p.max_dispatched_sessions
        ));
    }
    out.push('\n');
}

/// `[mods]` (`mods_config.go:97-113`): written once the switch is on, a hook
/// budget is set, or a ceiling left its built-in value; the switch is always
/// written so a saved file can turn it off again.
fn render_mods_section(out: &mut String, c: &Config) {
    let m = &c.mods;
    let custom = m.context_bytes != crate::mods::DEFAULT_MODS_CONTEXT_BYTES
        || m.context_blocks != crate::mods::DEFAULT_MODS_CONTEXT_BLOCKS
        || m.messages_max != crate::mods::DEFAULT_MODS_MESSAGES_MAX
        || m.submit_per_turn != crate::mods::DEFAULT_MODS_SUBMIT_PER_TURN
        || m.submit_bytes != crate::mods::DEFAULT_MODS_SUBMIT_BYTES;
    if !m.enabled && m.hook_budget_ms == 0 && !custom {
        return;
    }
    out.push_str("[mods]\n");
    out.push_str(&format!(
        "enabled = {}   # run the hooks module of installed Claude Code mods; full trust, user file only\n",
        m.enabled
    ));
    if m.hook_budget_ms > 0 {
        out.push_str(&format!(
            "hook_budget_ms = {}   # one hook's own running time; 0 keeps 10000\n",
            m.hook_budget_ms
        ));
    }
    if custom {
        out.push_str(&format!(
            "context_bytes = {}   # bytes of one block a mod adds to a turn; 0 for no ceiling\n",
            m.context_bytes
        ));
        out.push_str(&format!(
            "context_blocks = {}   # blocks a mod may add to one turn; 0 for no ceiling\n",
            m.context_blocks
        ));
        out.push_str(&format!(
            "messages_max = {}   # transcript items one read by a mod may return; 0 for no ceiling\n",
            m.messages_max
        ));
        out.push_str(&format!(
            "submit_per_turn = {}   # prompts mods may queue between two prompts you write; 0 for no ceiling\n",
            m.submit_per_turn
        ));
        out.push_str(&format!(
            "submit_bytes = {}   # bytes of one prompt a mod queues; 0 for no ceiling\n",
            m.submit_bytes
        ));
    }
    out.push('\n');
}

/// `[observability.otlp]` (`observability_config.go:47-64`): written once any
/// field of the table is set; nothing is sent unless enabled and endpoint name
/// a collector.
fn render_observability_section(out: &mut String, c: &Config) {
    let o = &c.observability.otlp;
    if o.enabled
        || !o.endpoint.is_empty()
        || !o.header_name.is_empty()
        || !o.header_env.is_empty()
        || !o.service_name.is_empty()
    {
        out.push_str("[observability.otlp]\n");
        out.push_str(&format!(
            "enabled = {}   # export each turn as OpenTelemetry GenAI traces; structure, timing, counts and names only, never prompts, arguments, results or paths\n",
            o.enabled
        ));
        out.push_str(&format!(
            "endpoint = {}   # OTLP/HTTP collector, for example http://localhost:4318\n",
            quote_toml_string(&o.endpoint)
        ));
        if !o.header_name.is_empty() {
            out.push_str(&format!(
                "header_name = {}   # the header that carries your credential\n",
                quote_toml_string(&o.header_name)
            ));
        }
        if !o.header_env.is_empty() {
            out.push_str(&format!(
                "header_env = {}   # the OTEL_* or REASONIX_OTEL_* environment variable holding the header's value\n",
                quote_toml_string(&o.header_env)
            ));
        }
        if !o.service_name.is_empty() {
            out.push_str(&format!(
                "service_name = {}   # service.name on every span; default reasonix\n",
                quote_toml_string(&o.service_name)
            ));
        }
        out.push('\n');
    }
}

/// `[notifications]` and its phone table (`render_notifications.go`), written
/// whole in the user body: the sinks read every flag from the file, so a flag
/// left out would read as its default the next launch.
fn render_notifications_section(out: &mut String, c: &Config) {
    let n = &c.notifications;
    out.push_str("[notifications]\n");
    out.push_str(&format!(
        "enabled = {}   # system notifications for CLI and desktop turns; default off\n",
        n.enabled
    ));
    out.push_str(&format!(
        "turn_done = {}   # notify when a turn finishes\n",
        n.turn_done
    ));
    out.push_str(&format!(
        "approval_request = {}   # notify when a tool approval is waiting\n",
        n.approval_request
    ));
    out.push_str(&format!(
        "ask_request = {}   # notify when a question is waiting\n",
        n.ask_request
    ));
    out.push_str(&format!(
        "feedback_reply = {}   # notify when a feedback report gets a reply\n",
        n.feedback_reply
    ));
    out.push_str(&format!(
        "disk_low = {}   # notify when the workspace or state volume is nearly full\n",
        n.disk_low
    ));
    out.push_str(&format!(
        "sound = {}   # play a short chime for the events above, with or without system notifications; default off\n",
        n.sound
    ));
    out.push_str("\n[notifications.phone]\n");
    out.push_str(&format!(
        "enabled = {}   # tell enrolled phones that something is waiting (a type and a count, never text); default off\n",
        n.phone.enabled
    ));
    out.push_str(&format!(
        "approval = {}   # a tool approval is waiting\n",
        n.phone.approval
    ));
    out.push_str(&format!(
        "input = {}   # the model asked a question\n",
        n.phone.input
    ));
    out.push_str(&format!("error = {}   # a turn failed\n", n.phone.error));
    out.push('\n');
}

/// `[network]` (model.rs NetworkSection): the nameservers, the DoH endpoint,
/// and the proxy the config carries. Written only when the config differs from
/// the defaults, like every other delta section.
fn render_network_config(
    out: &mut String,
    c: &crate::network::NetworkSection,
    d: &crate::network::NetworkSection,
) {
    if c == d {
        return;
    }
    let mode = crate::network::ProxyMode::normalize(&c.proxy_mode);
    let mut body = String::new();
    if !c.dns.is_empty() {
        body.push_str(&format!("dns = {}\n", render_string_array(&c.dns)));
    }
    if !c.doh.is_empty() {
        body.push_str(&format!("doh = {}\n", quote_toml_string(&c.doh)));
    }
    if mode != crate::network::ProxyMode::normalize(&d.proxy_mode) {
        body.push_str(&format!(
            "proxy_mode = {}   # auto|env|custom|off\n",
            quote_toml_string(mode.as_str())
        ));
    }
    if !c.proxy_url.is_empty() {
        body.push_str(&format!(
            "proxy_url = {}   # custom override; ${{VAR}} expands\n",
            quote_toml_string(&c.proxy_url)
        ));
    }
    if !c.no_proxy.is_empty() {
        body.push_str(&format!(
            "no_proxy = {}   # hosts a custom proxy bypasses\n",
            quote_toml_string(&c.no_proxy)
        ));
    }
    if c.proxy != crate::network::NetworkProxySection::default() {
        body.push_str("\n[network.proxy]\n");
        if !c.proxy.kind.is_empty() {
            body.push_str(&format!("type = {}\n", quote_toml_string(&c.proxy.kind)));
        }
        if !c.proxy.server.is_empty() {
            body.push_str(&format!(
                "server = {}\n",
                quote_toml_string(&c.proxy.server)
            ));
        }
        if c.proxy.port != 0 {
            body.push_str(&format!("port = {}\n", c.proxy.port));
        }
        if !c.proxy.username.is_empty() {
            body.push_str(&format!(
                "username = {}\n",
                quote_toml_string(&c.proxy.username)
            ));
        }
        if !c.proxy.password.is_empty() {
            body.push_str(&format!(
                "password = {}   # ${{VAR}} expands; prefer ${{REASONIX_PROXY_PASSWORD}}\n",
                quote_toml_string(&c.proxy.password)
            ));
        }
    }
    if !body.is_empty() {
        out.push_str("[network]\n");
        out.push_str(&body);
        out.push('\n');
    }
}

/// `[remote]` and its hosts (render_remote.go). Split out because the section is
/// one subject and the renderer it came from is already the longest function in
/// the package.
fn render_remote_section(out: &mut String, r: &crate::remote::RemoteBook) {
    if !r.import_ssh_config && r.hosts.is_empty() {
        return;
    }
    out.push_str(
        "[remote]   # SSH remote hosts; user/global only, ./reasonix.toml cannot override\n",
    );
    if r.import_ssh_config {
        out.push_str(
            "import_ssh_config = true   # surface ~/.ssh/config aliases in `reasonix remote import`\n",
        );
    }
    for host in &r.hosts {
        out.push_str("\n[[remote.hosts]]\n");
        out.push_str(&format!("name = {}\n", quote_toml_string(&host.name)));
        if !host.kind.is_empty() {
            out.push_str(&format!(
                "kind = {}   # ssh (default) | wsl, a WSL distribution on this machine\n",
                quote_toml_string(&host.kind)
            ));
        }
        if !host.distro.is_empty() {
            out.push_str(&format!("distro = {}\n", quote_toml_string(&host.distro)));
        }
        if !host.host.is_empty() || host.host_kind() == crate::remote::REMOTE_KIND_SSH {
            out.push_str(&format!("host = {}\n", quote_toml_string(&host.host)));
        }
        if host.port > 0 {
            out.push_str(&format!("port = {}\n", host.port));
        }
        if !host.user.is_empty() {
            out.push_str(&format!("user = {}\n", quote_toml_string(&host.user)));
        }
        if !host.identity_file.is_empty() {
            out.push_str(&format!(
                "identity_file = {}   # key file path; Reasonix never stores key material\n",
                quote_toml_string(&host.identity_file)
            ));
        }
        if !host.passphrase_env.is_empty() {
            out.push_str(&format!(
                "passphrase_env = {}   # env var name; value lives in Reasonix's global .env\n",
                quote_toml_string(&host.passphrase_env)
            ));
        }
        if !host.password_env.is_empty() {
            out.push_str(&format!(
                "password_env = {}   # env var name; value lives in Reasonix's global .env\n",
                quote_toml_string(&host.password_env)
            ));
        }
        if !host.proxy_jump.is_empty() {
            out.push_str(&format!(
                "proxy_jump = {}   # OpenSSH ProxyJump chain\n",
                quote_toml_string(&host.proxy_jump)
            ));
        }
        if !host.workspace.is_empty() {
            out.push_str(&format!(
                "workspace = {}   # default remote workspace dir\n",
                quote_toml_string(&host.workspace)
            ));
        }
        if !host.workspaces.is_empty() {
            out.push_str(&format!(
                "workspaces = {}   # the other projects on this machine\n",
                render_string_array(&host.workspaces)
            ));
        }
        if !host.serve_install.is_empty() {
            out.push_str(&format!(
                "serve_install = {}   # auto|npm|upload|never\n",
                quote_toml_string(&host.serve_install)
            ));
        }
        if !host.provider.is_empty() {
            out.push_str(&format!(
                "provider = {}   # local (this machine, over the tunnel) | remote (that host's own)\n",
                quote_toml_string(&host.provider)
            ));
        }
        if host.use_ssh_config {
            out.push_str(
                "use_ssh_config = true   # layer ~/.ssh/config values under unset fields\n",
            );
        }
        if host.disabled {
            out.push_str("disabled = true   # kept in the book but not dialed\n");
        }
        for forward in &host.forwards {
            out.push_str("\n[[remote.hosts.forwards]]\n");
            out.push_str(&format!(
                "type = {}   # local (-L) | remote (-R)\n",
                quote_toml_string(&forward.r#type)
            ));
            out.push_str(&format!("bind = {}\n", quote_toml_string(&forward.bind)));
            out.push_str(&format!(
                "target = {}\n",
                quote_toml_string(&forward.target)
            ));
        }
    }
    out.push('\n');
}

fn render_plugins_delta(buf: &mut String, c: &[PluginEntry]) {
    for plugin in plugins_for_scope(c, RenderScope::Project) {
        buf.push_str("[[plugins]]\n");
        if !plugin.name.is_empty() {
            buf.push_str(&format!("name = {}\n", quote_toml_string(&plugin.name)));
        }
        if !plugin.kind.is_empty() {
            buf.push_str(&format!("kind = {}\n", quote_toml_string(&plugin.kind)));
        }
        if !plugin.command.is_empty() {
            buf.push_str(&format!(
                "command = {}\n",
                quote_toml_string(&plugin.command)
            ));
        }
        if !plugin.args.is_empty() {
            buf.push_str(&format!("args = {}\n", render_string_array(&plugin.args)));
        }
        if !plugin.url.is_empty() {
            buf.push_str(&format!("url = {}\n", quote_toml_string(&plugin.url)));
        }
        // The env and headers a server was configured with are the whole
        // reason the entry exists; a v0.x `mcpServers` import that loses them
        // starts a server without its credentials.
        if !plugin.env.is_empty() {
            buf.push_str(&format!(
                "env = {}\n",
                render_inline_string_table(&plugin.env)
            ));
        }
        if !plugin.headers.is_empty() {
            buf.push_str(&format!(
                "headers = {}\n",
                render_inline_string_table(&plugin.headers)
            ));
        }
        if !plugin.disabled_tools.is_empty() {
            buf.push_str(&format!(
                "disabled_tools = {}\n",
                render_string_array(&plugin.disabled_tools)
            ));
        }
        if !plugin.concurrency.is_empty() {
            buf.push_str(&format!(
                "concurrency = {}\n",
                quote_toml_string(&plugin.concurrency)
            ));
        }
        if let Some(auto_start) = plugin.auto_start {
            buf.push_str(&format!("auto_start = {auto_start}\n"));
        }
        if !plugin.load.is_empty() {
            buf.push_str(&format!("load = {}\n", quote_toml_string(&plugin.load)));
        }
        buf.push('\n');
    }
}

/// Renders the full annotated template for a scope. `user_config_display_path`
/// stands in for `processRoots().userConfigDisplayPath()`; wiring it to the
/// roots layer is a wip before the second header line can be finalized
/// (`render.go:2`).
pub fn render_toml_for_scope(
    c: &Config,
    scope: RenderScope,
    user_config_display_path: &str,
) -> String {
    let defaults = Config::default();
    let mut out = String::new();
    out.push_str("# Reasonix configuration\n");
    out.push_str(&format!("# user config: {user_config_display_path}\n"));

    out.push_str(&format!("config_version = {}\n", c.config_version));
    out.push_str(&format!(
        "default_model = {}\n",
        quote_toml_string(&c.default_model)
    ));
    if !c.language.is_empty() {
        out.push_str(&format!("language = {}\n", quote_toml_string(&c.language)));
    }
    out.push('\n');

    if should_render_ui(c, &defaults, scope) {
        out.push_str("[ui]\n");
        out.push_str(&format!("theme = {}\n", quote_toml_string(c.ui.theme())));
        if !c.ui.theme_style().is_empty() {
            out.push_str(&format!(
                "theme_style = {}\n",
                quote_toml_string(c.ui.theme_style())
            ));
        }
        push_ui_flags(&mut out, &c.ui, &defaults.ui);
        out.push('\n');
    }

    // `[desktop.appearance]` is user-global and lives in the user file; the
    // appearance route writes it there.
    render_appearance_config(&mut out, c, &defaults, scope);

    // The version ladder and the provider-key ledger rewrite these three
    // user-global surfaces even though the rest of their sections' renderers
    // are still unported. Writing them here keeps `Config::save_to` able to
    // persist the values it is asked to persist.
    if !matches!(scope, RenderScope::Project) {
        if !c.billing.display_currency.is_empty()
            && c.billing.display_currency != defaults.billing.display_currency
        {
            out.push_str("[billing]\n");
            out.push_str(&format!(
                "display_currency = {}\n",
                quote_toml_string(&c.billing.display_currency)
            ));
            out.push('\n');
        }
        if !c.sandbox.bash.trim().is_empty() && c.sandbox.bash != defaults.sandbox.bash {
            out.push_str("[sandbox]\n");
            out.push_str(&format!("bash = {}\n", quote_toml_string(&c.sandbox.bash)));
            out.push('\n');
        }
    }

    if should_render_providers(c, &defaults, scope) {
        render_providers_delta(&mut out, &c.providers, &defaults.providers);
    }

    // User-global MCP servers persist alongside providers in the user config
    // (render.go: the plugin list rides the user file the same way).
    if !c.plugins.is_empty() {
        render_plugins_delta(&mut out, &c.plugins);
    }

    render_passthrough_table(&mut out, "bot", &c.bot);

    render_storage(&mut out, c, scope);

    render_memory_config(&mut out, &c.memory);

    // `[progress_watch]` is user-global (render.go:83-84) and writes only once
    // the user has said something in it; an untouched install keeps a config
    // without the section, so restoring the defaults removes it again.
    if !matches!(scope, RenderScope::Project) {
        render_progress_watch_section(&mut out, c);
    }

    // `[auto_archive]` is user-global (render.go:83-85): a project file never
    // renders it, so a repository cannot hide the user's conversations by
    // saving one back.
    if !matches!(scope, RenderScope::Project) {
        render_auto_archive_section(&mut out, c);
    }

    // `[peers]`, `[mods]`, `[observability.otlp]` and `[notifications]` are
    // user-global too (render.go:83-89); a repository cannot turn either on, and
    // the notification switches follow the file the sinks read them from.
    if !matches!(scope, RenderScope::Project) {
        render_peers_section(&mut out, c);
        render_mods_section(&mut out, c);
        render_observability_section(&mut out, c);
        render_notifications_section(&mut out, c);
    }

    // `[network]` is user-global: a resolver the user chose applies to every
    // project, and the import must be able to write back what it read.
    if !matches!(scope, RenderScope::Project) {
        render_network_config(&mut out, &c.network, &defaults.network);
        // `[remote]` is user-global like `[secrets]`, so a project file never
        // renders it; it is rendered here because a saved host has to survive a
        // full-file rewrite to be worth saving.
        render_remote_section(&mut out, &c.remote);
    }

    let delta = render_toml_project_delta(c);
    if !delta.is_empty() && scope == RenderScope::Project {
        out.push_str(&delta);
    }
    // The user body above is written family by family, and `[agent]`, `[tools]`
    // and `[permissions]` were never among the families it writes: a pane that
    // sets one of them saved a file the next read contradicted. Go's user
    // render carries all three (render.go:188-192).
    if scope != RenderScope::Project {
        render_agent_delta(&mut out, &c.agent, &defaults.agent, true);
        render_tools_delta(&mut out, &c.tools, &defaults.tools, true);
        render_permissions_delta(&mut out, &c.permissions, &defaults.permissions);
    }
    out
}

/// `[progress_watch]` (`progress_watch.go:60-73`): pause is written whenever the
/// section exists, while rounds and token_multiple carry the resolved values —
/// zero is a request for the built-in default, not a stored figure.
fn render_progress_watch_section(out: &mut String, c: &Config) {
    if c.progress_watch == crate::progress_watch::ProgressWatchSection::default() {
        return;
    }
    out.push_str("[progress_watch]\n");
    out.push_str(&format!(
        "pause = {}   # end a run that stops producing observable effects; resumable, default off\n",
        c.progress_watch.pause
    ));
    out.push_str(&format!(
        "rounds = {}   # tool rounds without a file change, check moving, task step, new read or delegated result\n",
        c.progress_watch.rounds()
    ));
    out.push_str(&format!(
        "token_multiple = {}   # also when input spent since the last observable effect reaches this many context windows\n",
        c.progress_watch.token_multiple()
    ));
    if let Some(retries) = c.progress_watch.perseveration_retries {
        out.push_str(&format!("perseveration_retries = {retries}\n"));
    }
    out.push('\n');
}

/// A TOML float that keeps its decimal point. `format_float` mirrors Go's `g`
/// formatting, which drops `.0` for whole numbers; TOML would then read an
/// integer and the field would not round-trip into an `f64`.
fn render_appearance_float(value: f64) -> String {
    let text = format_float(value);
    if text.contains('.') || text.contains('e') || text.contains('E') {
        text
    } else {
        format!("{text}.0")
    }
}

fn render_float_array(values: &[f64]) -> String {
    let items: Vec<String> = values
        .iter()
        .copied()
        .map(render_appearance_float)
        .collect();
    format!("[{}]", items.join(", "))
}

fn render_bool_array(values: &[bool]) -> String {
    let items: Vec<&str> = values
        .iter()
        .map(|value| if *value { "true" } else { "false" })
        .collect();
    format!("[{}]", items.join(", "))
}

/// The `[desktop]` table this build owns (`render.go` desktop section) plus
/// `[desktop.appearance]`. Only the keys the user set are written; the reader
/// resolves a zero to the documented default, so a save never bakes an
/// effective value into the file.
///
/// A key the render omits is passthrough to the save-by-patch path, so one left
/// out here can never be written: every field `PartialDesktop` decodes is
/// emitted once it differs from the default. `max_workspaces` and `acp_enabled`
/// are not decoded there and stay passthrough.
fn render_appearance_config(out: &mut String, c: &Config, defaults: &Config, scope: RenderScope) {
    if matches!(scope, RenderScope::Project) {
        return;
    }
    render_desktop_table(out, &c.desktop, &defaults.desktop);
    render_appearance_table(out, &c.desktop.appearance, &defaults.desktop.appearance);
}

fn render_desktop_table(out: &mut String, desk: &DesktopSection, base: &DesktopSection) {
    let width = desk.conversation_width();
    let default_width = base.conversation_width();
    let close = desk.close_behavior.trim();
    let default_close = base.close_behavior.trim();

    let mut desktop = String::new();
    // An absent key and "not yet welcomed" are the same state.
    if desk.welcomed {
        desktop.push_str("welcomed = true\n");
    }
    if let Some(value) = desk.telemetry {
        desktop.push_str(&format!("telemetry = {value}\n"));
    }
    if let Some(value) = desk.metrics {
        desktop.push_str(&format!("metrics = {value}\n"));
    }
    if let Some(value) = desk.check_updates {
        desktop.push_str(&format!("check_updates = {value}\n"));
    }
    push_str_if_neq(
        &mut desktop,
        "tray",
        &quote_toml_string(&desk.tray),
        &quote_toml_string(&base.tray),
    );
    push_str_if_neq(
        &mut desktop,
        "language",
        &quote_toml_string(&desk.language),
        &quote_toml_string(&base.language),
    );
    push_str_if_neq(
        &mut desktop,
        "currency",
        &quote_toml_string(&desk.currency),
        &quote_toml_string(&base.currency),
    );
    push_str_if_neq(
        &mut desktop,
        "theme",
        &quote_toml_string(&desk.theme),
        &quote_toml_string(&base.theme),
    );
    push_str_if_neq(
        &mut desktop,
        "theme_style",
        &quote_toml_string(&desk.theme_style),
        &quote_toml_string(&base.theme_style),
    );
    push_str_if_neq(
        &mut desktop,
        "theme_pack",
        &quote_toml_string(&desk.theme_pack),
        &quote_toml_string(&base.theme_pack),
    );
    push_str_if_neq(
        &mut desktop,
        "terminal_theme",
        &quote_toml_string(&desk.terminal_theme),
        &quote_toml_string(&base.terminal_theme),
    );
    if close != default_close {
        desktop.push_str(&format!("close_behavior = {}\n", quote_toml_string(close)));
    }
    push_str_if_neq(
        &mut desktop,
        "display_mode",
        &quote_toml_string(&desk.display_mode),
        &quote_toml_string(&base.display_mode),
    );
    if width != default_width {
        desktop.push_str(&format!(
            "conversation_width = {}\n",
            quote_toml_string(width)
        ));
    }
    push_str_if_neq(
        &mut desktop,
        "status_bar_style",
        &quote_toml_string(&desk.status_bar_style),
        &quote_toml_string(&base.status_bar_style),
    );
    if !desk.status_bar_items.is_empty() {
        desktop.push_str(&format!(
            "status_bar_items = {}\n",
            render_string_array(&desk.status_bar_items)
        ));
    }
    push_str_if_neq(
        &mut desktop,
        "default_tool_approval_mode",
        &quote_toml_string(&desk.default_tool_approval_mode),
        &quote_toml_string(&base.default_tool_approval_mode),
    );
    push_str_if_neq(
        &mut desktop,
        "update_channel",
        &quote_toml_string(&desk.update_channel),
        &quote_toml_string(&base.update_channel),
    );
    push_str_if_neq(
        &mut desktop,
        "update_mode",
        &quote_toml_string(&desk.update_mode),
        &quote_toml_string(&base.update_mode),
    );
    push_str_if_neq(
        &mut desktop,
        "pinned_version",
        &quote_toml_string(&desk.pinned_version),
        &quote_toml_string(&base.pinned_version),
    );
    push_str_if_neq(
        &mut desktop,
        "reasoning_display_mode",
        &quote_toml_string(&desk.reasoning_display_mode),
        &quote_toml_string(&base.reasoning_display_mode),
    );
    push_str_if_neq(
        &mut desktop,
        "external_opener",
        &quote_toml_string(&desk.external_opener),
        &quote_toml_string(&base.external_opener),
    );
    push_str_if_neq(
        &mut desktop,
        "editor",
        &quote_toml_string(&desk.editor),
        &quote_toml_string(&base.editor),
    );
    if desk.expand_thinking {
        desktop.push_str("expand_thinking = true\n");
    }
    if desk.provider_health_checks {
        desktop.push_str("provider_health_checks = true\n");
    }
    if desk.session_ref_tokens != base.session_ref_tokens {
        desktop.push_str(&format!(
            "session_ref_tokens = {}\n",
            desk.session_ref_tokens
        ));
    }
    // An explicitly empty list is a choice — nothing here is reachable — which
    // is not the nil that means nobody has said.
    if let Some(access) = &desk.provider_access {
        desktop.push_str(&format!(
            "provider_access = {}\n",
            render_string_array(access)
        ));
    }

    if !desktop.is_empty() {
        out.push_str("[desktop]\n");
        out.push_str(&desktop);
        out.push('\n');
    }
    if !desk.surface_slots.is_empty() {
        out.push_str("[desktop.surface_slots]\n");
        for (key, value) in &desk.surface_slots {
            out.push_str(&format!(
                "{} = {}\n",
                render_toml_key_part(key),
                quote_toml_string(value)
            ));
        }
        out.push('\n');
    }
}

fn render_appearance_table(out: &mut String, a: &AppearanceSection, d: &AppearanceSection) {
    let mut body = String::new();
    if a.width_percent != d.width_percent {
        body.push_str(&format!("width_percent = {}\n", a.width_percent));
    }
    if a.zoom != d.zoom {
        body.push_str(&format!("zoom = {}\n", render_appearance_float(a.zoom)));
    }
    if a.read_size != d.read_size {
        body.push_str(&format!("read_size = {}\n", a.read_size));
    }
    if a.text_size != d.text_size {
        body.push_str(&format!(
            "text_size = {}\n",
            render_appearance_float(a.text_size)
        ));
    }
    if a.font_ui != d.font_ui {
        body.push_str(&format!("font_ui = {}\n", quote_toml_string(&a.font_ui)));
    }
    if a.font_mono != d.font_mono {
        body.push_str(&format!(
            "font_mono = {}\n",
            quote_toml_string(&a.font_mono)
        ));
    }
    if !body.is_empty() {
        out.push_str("[desktop.appearance]\n");
        out.push_str(&body);
        out.push('\n');
    }
    if a.wallpaper != d.wallpaper {
        render_wallpaper_config(out, &a.wallpaper);
    }
}

fn render_wallpaper_config(out: &mut String, w: &WallpaperSection) {
    out.push_str("[desktop.appearance.wallpaper]\n");
    if !w.file.is_empty() {
        out.push_str(&format!("file = {}\n", quote_toml_string(&w.file)));
    }
    if !w.kind.is_empty() {
        out.push_str(&format!("kind = {}\n", quote_toml_string(&w.kind)));
    }
    if !w.title.is_empty() {
        out.push_str(&format!("title = {}\n", quote_toml_string(&w.title)));
    }
    if !w.audio.is_empty() {
        out.push_str(&format!("audio = {}\n", quote_toml_string(&w.audio)));
    }
    if !w.audios.is_empty() {
        out.push_str(&format!("audios = {}\n", render_string_array(&w.audios)));
    }
    if !w.audio_volumes.is_empty() {
        out.push_str(&format!(
            "audio_volumes = {}\n",
            render_float_array(&w.audio_volumes)
        ));
    }
    if !w.audio_loops.is_empty() {
        out.push_str(&format!(
            "audio_loops = {}\n",
            render_bool_array(&w.audio_loops)
        ));
    }
    if w.scene_width != 0 {
        out.push_str(&format!("scene_width = {}\n", w.scene_width));
    }
    if w.scene_height != 0 {
        out.push_str(&format!("scene_height = {}\n", w.scene_height));
    }
    if w.parallax != 0.0 {
        out.push_str(&format!(
            "parallax = {}\n",
            render_appearance_float(w.parallax)
        ));
    }
    if w.muted {
        out.push_str("muted = true\n");
    }
    if let Some(volume) = w.volume {
        out.push_str(&format!("volume = {}\n", render_appearance_float(volume)));
    }
    if w.opacity != 0.0 {
        out.push_str(&format!(
            "opacity = {}\n",
            render_appearance_float(w.opacity)
        ));
    }
    if w.dim != 0.0 {
        out.push_str(&format!("dim = {}\n", render_appearance_float(w.dim)));
    }
    if w.focus_x != 0.0 {
        out.push_str(&format!(
            "focus_x = {}\n",
            render_appearance_float(w.focus_x)
        ));
    }
    if w.focus_y != 0.0 {
        out.push_str(&format!(
            "focus_y = {}\n",
            render_appearance_float(w.focus_y)
        ));
    }
    out.push('\n');
    for layer in &w.layers {
        render_wallpaper_layer(out, layer);
    }
}

fn render_wallpaper_layer(out: &mut String, layer: &WallpaperSectionLayer) {
    out.push_str("[[desktop.appearance.wallpaper.layers]]\n");
    if !layer.file.is_empty() {
        out.push_str(&format!("file = {}\n", quote_toml_string(&layer.file)));
    }
    if layer.x != 0.0 {
        out.push_str(&format!("x = {}\n", render_appearance_float(layer.x)));
    }
    if layer.y != 0.0 {
        out.push_str(&format!("y = {}\n", render_appearance_float(layer.y)));
    }
    if layer.w != 0.0 {
        out.push_str(&format!("w = {}\n", render_appearance_float(layer.w)));
    }
    if layer.h != 0.0 {
        out.push_str(&format!("h = {}\n", render_appearance_float(layer.h)));
    }
    if layer.alpha != 0.0 {
        out.push_str(&format!(
            "alpha = {}\n",
            render_appearance_float(layer.alpha)
        ));
    }
    if !layer.effects.is_empty() {
        out.push_str(&format!(
            "effects = {}\n",
            render_string_array(&layer.effects)
        ));
    }
    out.push('\n');
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scope_parse_falls_back_to_full_for_unknown_spellings() {
        assert_eq!(RenderScope::parse("full"), RenderScope::Full);
        assert_eq!(RenderScope::parse("USER"), RenderScope::User);
        assert_eq!(RenderScope::parse("project"), RenderScope::Project);
        assert_eq!(RenderScope::parse("remote"), RenderScope::Full);
    }

    /// The auto-archive pane's write is only real if the file it renders
    /// decodes back to the same section: an unrendered family answers a pane
    /// that contradicts itself on the next read.
    #[test]
    fn the_auto_archive_section_round_trips_through_the_user_body() {
        let mut config = Config::builtin_defaults();
        config
            .set_auto_archive(true, 0)
            .expect("the default period is accepted");
        let body = render_toml_for_scope(&config, RenderScope::User, "C:/u/reasonix.toml");
        let document: toml::Value = toml::from_str(&body).expect("rendered body parses");
        let section = document
            .get("auto_archive")
            .and_then(toml::Value::as_table)
            .expect("the section is written");
        assert_eq!(
            section.get("enabled").and_then(toml::Value::as_bool),
            Some(true)
        );
        assert_eq!(
            section.get("days").and_then(toml::Value::as_integer),
            Some(30)
        );

        let untouched = Config::builtin_defaults();
        assert!(
            !render_toml_for_scope(&untouched, RenderScope::User, "C:/u/reasonix.toml")
                .contains("[auto_archive]"),
            "an unsaid section stays out of the file"
        );
        assert!(
            !render_toml_for_scope(&config, RenderScope::Project, "C:/w/reasonix.toml")
                .contains("[auto_archive]"),
            "a project body never carries the user's archiving choice"
        );
    }

    /// The three window panes write user-global sections; each must decode
    /// back to what the pane saved, and a project body must carry none of
    /// them (a repository cannot turn a mod on or choose where traces go).
    #[test]
    fn the_window_pane_sections_round_trip_through_the_user_body() {
        let mut config = Config::default();
        config.notifications.enabled = true;
        config.notifications.phone.approval = true;
        config
            .set_otlp_endpoint("http://localhost:4318")
            .expect("a collector address parses");
        config.observability.otlp.enabled = true;
        config.observability.otlp.header_env = "OTEL_EXPORTER_OTLP_HEADERS".to_owned();
        config.set_mods(false, 5_000);

        let body = render_toml_for_scope(&config, RenderScope::User, "C:/u/reasonix.toml");
        let document: toml::Value = toml::from_str(&body).expect("rendered body parses");
        let phone = document
            .get("notifications")
            .and_then(|n| n.get("phone"))
            .and_then(toml::Value::as_table)
            .expect("[notifications.phone] is written");
        assert_eq!(
            document
                .get("notifications")
                .and_then(|n| n.get("enabled"))
                .and_then(toml::Value::as_bool),
            Some(true)
        );
        assert_eq!(
            phone.get("approval").and_then(toml::Value::as_bool),
            Some(true)
        );
        let otlp = document
            .get("observability")
            .and_then(|o| o.get("otlp"))
            .and_then(toml::Value::as_table)
            .expect("[observability.otlp] is written");
        assert_eq!(
            otlp.get("endpoint").and_then(toml::Value::as_str),
            Some("http://localhost:4318")
        );
        assert_eq!(
            otlp.get("header_env").and_then(toml::Value::as_str),
            Some("OTEL_EXPORTER_OTLP_HEADERS")
        );
        assert_eq!(
            document
                .get("mods")
                .and_then(|m| m.get("hook_budget_ms"))
                .and_then(toml::Value::as_integer),
            Some(5_000)
        );

        // An untouched file carries no [notifications] comment noise either:
        // Go writes the section whole only once the pane's file exists.
        let untouched = render_toml_for_scope(&Config::default(), RenderScope::User, "C:/u/r.toml");
        assert!(untouched.contains("[notifications]"));
        assert!(!untouched.contains("[observability.otlp]"));
        assert!(!untouched.contains("[mods]"));
        let project = render_toml_for_scope(&config, RenderScope::Project, "C:/w/r.toml");
        assert!(!project.contains("[notifications]"));
        assert!(!project.contains("[observability.otlp]"));
        assert!(!project.contains("[mods]"));
    }

    /// `[peers]` is the messaging pane's table (`peers_config.go:97-118`): every
    /// key it saves has to decode back, an all-default table stays out of the
    /// file, and a project body never carries the user's switches.
    #[test]
    fn the_peers_section_round_trips_through_the_user_body() {
        let mut config = Config::default();
        config.peers.enabled = false;
        config.peers.release_projects = vec!["C:/work/a".to_owned(), "/work/b".to_owned()];
        config.peers.open_nested = true;
        config.peers.max_dispatched_sessions = 0;

        let body = render_toml_for_scope(&config, RenderScope::User, "C:/u/reasonix.toml");
        let document: toml::Value = toml::from_str(&body).expect("rendered body parses");
        let peers = document
            .get("peers")
            .and_then(toml::Value::as_table)
            .expect("[peers] is written");
        assert_eq!(
            peers.get("enabled").and_then(toml::Value::as_bool),
            Some(false)
        );
        assert_eq!(
            peers.get("dispatch").and_then(toml::Value::as_bool),
            Some(true)
        );
        assert_eq!(
            peers
                .get("release_projects")
                .and_then(toml::Value::as_array)
                .map(|items| items.len()),
            Some(2)
        );
        assert_eq!(
            peers.get("open_nested").and_then(toml::Value::as_bool),
            Some(true)
        );
        assert_eq!(
            peers
                .get("max_dispatched_sessions")
                .and_then(toml::Value::as_integer),
            Some(0)
        );
        assert_eq!(
            crate::peers::PeersSection::default(),
            Config::default().peers,
            "the table's own default and the model's diverged"
        );

        let untouched = render_toml_for_scope(&Config::default(), RenderScope::User, "C:/u/r.toml");
        assert!(
            !untouched.contains("[peers]"),
            "an unsaid table stays out of the file"
        );
        let project = render_toml_for_scope(&config, RenderScope::Project, "C:/w/r.toml");
        assert!(
            !project.contains("[peers]"),
            "a repository cannot publish the user's sessions"
        );
    }

    /// The web-access keys the pane saves are written back by the delta
    /// renderer: a chain saved in the user file survives the next full save.
    #[test]
    fn the_web_access_keys_render_back_into_the_tools_delta() {
        let mut config = Config::default();
        config.tools.web_search_backends = vec!["searxng".to_owned(), "deepseek_api".to_owned()];
        config.tools.searxng_url = "https://searx.example/search".to_owned();
        config.tools.web_search_paid_allowed = vec!["deepseek_api".to_owned()];
        config.tools.web_fetch_backends = vec!["local".to_owned()];
        config.tools.web_fetch_paid_allowed = vec!["deepseek_api".to_owned()];
        config.tools.video_url_passthrough = true;

        let body = render_toml_for_scope(&config, RenderScope::User, "C:/u/reasonix.toml");
        let document: toml::Value = toml::from_str(&body).expect("rendered body parses");
        let tools = document
            .get("tools")
            .and_then(toml::Value::as_table)
            .expect("[tools] is written");
        assert_eq!(
            tools
                .get("web_search_backends")
                .and_then(toml::Value::as_array)
                .map(|list| list
                    .iter()
                    .map(|value| value.as_str().unwrap_or_default())
                    .collect::<Vec<_>>()),
            Some(vec!["searxng", "deepseek_api"])
        );
        assert_eq!(
            tools.get("searxng_url").and_then(toml::Value::as_str),
            Some("https://searx.example/search")
        );
        assert_eq!(
            tools
                .get("video_url_passthrough")
                .and_then(toml::Value::as_bool),
            Some(true)
        );

        let untouched = render_toml_for_scope(&Config::default(), RenderScope::User, "C:/u/r.toml");
        for key in [
            "web_search_backends",
            "searxng_url",
            "web_search_paid_allowed",
            "web_fetch_backends",
            "web_fetch_paid_allowed",
            "video_url_passthrough",
        ] {
            assert!(
                !untouched.contains(&format!("{key} =")),
                "a default was written for {key}"
            );
        }
    }

    #[test]
    fn a_pane_setting_reaches_the_file_and_its_default_does_not() {
        let mut changed = Config::default();
        changed.agent.plan_approval = "auto".to_owned();
        changed.agent.default_mode = "plan".to_owned();
        changed.agent.write_lease = "strict".to_owned();
        changed.agent.subagent_claims = "strict".to_owned();
        changed.agent.turn_narration = "detailed".to_owned();
        changed.agent.write_lease_max_wait_minutes = 120;
        changed.agent.goal_auto_retry = 2;
        changed.ui.fold_turn_work = true;
        changed.ui.show_changed_files = false;
        let body = render_toml_for_scope(&changed, RenderScope::User, "x");
        for line in [
            "plan_approval = \"auto\"",
            "default_mode = \"plan\"",
            "write_lease = \"strict\"",
            "subagent_claims = \"strict\"",
            "turn_narration = \"detailed\"",
            "write_lease_max_wait_minutes = 120",
            "goal_auto_retry = 2",
            "fold_turn_work = true",
            "show_changed_files = false",
        ] {
            assert!(body.contains(line), "missing {line} in\n{body}");
        }

        let untouched = render_toml_for_scope(&Config::default(), RenderScope::User, "x");
        for key in [
            "plan_approval",
            "default_mode",
            "write_lease",
            "subagent_claims",
            "turn_narration",
            "goal_auto_retry",
            "fold_turn_work",
            "show_changed_files",
        ] {
            assert!(
                !untouched.contains(&format!("{key} =")),
                "a default was written for {key}"
            );
        }
    }

    /// The persona and ask-timeout panes write into the `[agent]` family, so
    /// their keys have to survive the user body and stay out of a project file:
    /// a workspace must not be able to speak as the user, and restoring the
    /// defaults must leave no line behind.
    #[test]
    fn persona_and_ask_timeout_render_into_the_user_body_only() {
        let mut config = Config::default();
        config
            .set_persona("Be terse.", "Reply in English.", Some(false))
            .expect("the two halves are inside the bounds");
        config.set_ask_timeout_seconds(45).expect("45 is in range");

        let body = render_toml_for_scope(&config, RenderScope::User, "C:/u/reasonix.toml");
        for line in [
            "\n[agent.persona]",
            "include_runtime_context = false",
            "ask_timeout_seconds = 45",
        ] {
            assert!(body.contains(line), "missing {line} in\n{body}");
        }
        let document: toml::Value = toml::from_str(&body).expect("rendered body parses");
        let persona = document
            .get("agent")
            .and_then(|agent| agent.get("persona"))
            .and_then(toml::Value::as_table)
            .expect("the persona subtable is written");
        assert_eq!(
            persona.get("prefix").and_then(toml::Value::as_str),
            Some("Be terse.")
        );
        assert_eq!(
            persona.get("suffix").and_then(toml::Value::as_str),
            Some("Reply in English.")
        );
        assert_eq!(
            persona
                .get("include_runtime_context")
                .and_then(toml::Value::as_bool),
            Some(false)
        );

        let project = render_toml_for_scope(&config, RenderScope::Project, "C:/w/reasonix.toml");
        assert!(!project.contains("[agent.persona]"));
        assert!(!project.contains("ask_timeout_seconds"));

        let untouched = render_toml_for_scope(&Config::default(), RenderScope::User, "x");
        assert!(!untouched.contains("[agent.persona]"));
        assert!(!untouched.contains("ask_timeout_seconds"));

        // Restoring the defaults removes both lines again (trap 2): 0 and the
        // zero persona render nothing, so patch drops the keys.
        config.set_persona("", "", None).expect("empty collapses");
        config.set_ask_timeout_seconds(0).expect("0 waits forever");
        let restored = render_toml_for_scope(&config, RenderScope::User, "x");
        assert!(!restored.contains("[agent.persona]"));
        assert!(!restored.contains("ask_timeout_seconds"));
    }

    /// The progress-watch section exists the moment the user says anything in
    /// it, resolves its zero switches to the built-in defaults on the way out,
    /// and disappears again once every switch is back at its default.
    #[test]
    fn the_progress_watch_section_round_trips_and_resolves_defaults() {
        let mut config = Config::default();
        config
            .set_progress_watch(true, 0, 0)
            .expect("zero selects the built-in default");
        let body = render_toml_for_scope(&config, RenderScope::User, "C:/u/reasonix.toml");
        for line in [
            "[progress_watch]",
            "pause = true",
            "rounds = 20",
            "token_multiple = 8",
        ] {
            assert!(body.contains(line), "missing {line} in\n{body}");
        }

        config.progress_watch.perseveration_retries = Some(-1);
        let guarded = render_toml_for_scope(&config, RenderScope::User, "x");
        assert!(guarded.contains("perseveration_retries = -1"));

        let untouched = render_toml_for_scope(&Config::default(), RenderScope::User, "x");
        assert!(
            !untouched.contains("[progress_watch]"),
            "an unsaid section stays out of the file"
        );
        assert!(
            !render_toml_for_scope(&config, RenderScope::Project, "x").contains("[progress_watch]"),
            "a project body never pauses the user's runs"
        );

        config
            .set_progress_watch(false, 0, 0)
            .expect("still in range");
        config.progress_watch.perseveration_retries = None;
        let restored = render_toml_for_scope(&config, RenderScope::User, "x");
        assert!(
            !restored.contains("[progress_watch]"),
            "restoring the defaults removes the section again"
        );
    }

    #[test]
    fn ui_gate_renders_everywhere_except_default_project_state() {
        let defaults = Config::default();
        let mut changed = Config::default();
        changed.ui.theme = "dark".to_owned();
        assert!(should_render_ui(&defaults, &defaults, RenderScope::Full));
        assert!(should_render_ui(&defaults, &defaults, RenderScope::User));
        assert!(!should_render_ui(
            &defaults,
            &defaults,
            RenderScope::Project
        ));
        assert!(should_render_ui(&changed, &defaults, RenderScope::Project));
    }

    #[test]
    fn providers_gate_compares_the_entry_slice() {
        let defaults = Config::default();
        assert!(!should_render_providers(
            &defaults,
            &defaults,
            RenderScope::Project
        ));
        assert!(should_render_providers(
            &defaults,
            &defaults,
            RenderScope::User
        ));
    }

    #[test]
    fn system_prompt_gate_requires_a_non_default_project_prompt() {
        let defaults = Config::default();
        let empty = Config::default();
        assert!(!should_render_system_prompt(
            &empty,
            &defaults,
            RenderScope::Project
        ));
        let mut custom = Config::default();
        custom.agent.system_prompt = "be terse".to_owned();
        assert!(should_render_system_prompt(
            &custom,
            &defaults,
            RenderScope::Project
        ));
        assert!(should_render_system_prompt(
            &empty,
            &defaults,
            RenderScope::Full
        ));
    }

    #[test]
    fn memory_template_renders_declared_axes_and_project_delta_omits_them() {
        let defaults = Config::default();
        let full = render_toml_for_scope(&defaults, RenderScope::User, "/u/config.toml");
        assert!(full.contains("[memory]\n"));
        assert!(full.contains("# pinned_budget_chars = 1500"));
        assert!(full.contains("# recall_limit = 4"));
        assert!(full.contains("# proactive = \"ask\""));
        assert!(full.contains("# recall_max_chars = 2400"));
        assert!(!full.lines().any(|line| line.starts_with("proactive =")));

        let mut changed = Config::default();
        changed.memory.pinned_budget_chars = 1200;
        changed.memory.proactive = "auto".to_owned();
        changed.memory.recall_limit = 6;
        changed.memory.recall_max_chars = 3000;
        let full = render_toml_for_scope(&changed, RenderScope::User, "/u/config.toml");
        assert!(full.contains("pinned_budget_chars = 1200"));
        assert!(full.contains("proactive = \"auto\""));
        assert!(full.contains("recall_limit = 6"));
        assert!(full.contains("recall_max_chars = 3000"));
        assert!(!full.contains("# proactive = \"ask\""));
        assert!(render_toml_project_delta(&changed).trim().is_empty());
    }

    /// `[tools.shell]` decoded but never rendered, so a pane that pinned the
    /// interpreter saved a file the next read contradicted (`render.go:542-553`).
    #[test]
    fn a_shell_pin_renders_and_a_project_delta_keeps_the_user_keys_out() {
        let mut c = Config::default();
        c.tools.shell.prefer = "pwsh".to_owned();
        c.tools.shell.path = "C:/Program Files/PowerShell/7/pwsh.exe".to_owned();
        c.tools.shell.args = vec!["-NoProfile".to_owned()];
        c.tools.shell.env.insert("LANG".to_owned(), "C".to_owned());

        let user = render_toml_for_scope(&c, RenderScope::User, "/u/config.toml");
        assert!(user.contains("[tools.shell]\n"), "{user}");
        assert!(user.contains("prefer = \"pwsh\""), "{user}");
        assert!(user.contains("args = [\"-NoProfile\"]"), "{user}");
        assert!(user.contains("[tools.shell.env]\nLANG = \"C\""), "{user}");

        // Args and env are the user's alone: a project file that carried them
        // would let a repository pick the interpreter its own commands run in.
        let delta = render_toml_project_delta(&c);
        assert!(delta.contains("prefer = \"pwsh\""), "{delta}");
        assert!(delta.contains("[tools.shell]\n"), "{delta}");
        assert!(
            !delta.contains("-NoProfile"),
            "args reached a project: {delta}"
        );
        assert!(!delta.contains("LANG"), "env reached a project: {delta}");
    }

    #[test]
    fn default_config_produces_an_empty_project_delta() {
        let delta = render_toml_project_delta(&Config::default());
        assert!(delta.trim().is_empty(), "delta = {delta:?}");
    }

    #[test]
    fn project_delta_emits_only_changed_model_and_agent_fields() {
        let c = Config {
            default_model: "gateway/model-x".to_owned(),
            agent: AgentSection {
                compact_ratio: 0.85,
                ..Default::default()
            },
            ..Config::default()
        };
        let delta = render_toml_project_delta(&c);
        assert!(delta.contains("default_model = \"gateway/model-x\""));
        assert!(delta.contains("compact_ratio = 0.85"));
        assert!(!delta.contains("theme"));
        assert!(!delta.contains("system_prompt"));
    }

    #[test]
    fn unchanged_system_prompt_is_absent_from_the_delta() {
        let c = Config::default();
        let delta = render_toml_project_delta(&c);
        assert!(!delta.contains("system_prompt"));
    }

    #[test]
    fn ui_delta_writes_only_differing_presentation_fields() {
        let mut c = Config::default();
        c.ui.show_receipt = true;
        let delta = render_toml_project_delta(&c);
        assert!(delta.contains("[ui]"));
        assert!(delta.contains("show_receipt = true"));
        assert!(!delta.contains("theme ="));
    }

    #[test]
    fn sandbox_delta_skips_user_global_authority_fields() {
        let mut c = Config::default();
        c.sandbox.network = false;
        let delta = render_toml_project_delta(&c);
        assert!(delta.contains("network = false"));
        assert!(!delta.contains("host_authorities"));
        assert!(!delta.contains("windows_integrity"));
    }

    #[test]
    fn primitives_render_sorted_arrays_maps_and_floats() {
        let map: BTreeMap<String, String> = BTreeMap::from([
            ("b".to_owned(), "2".to_owned()),
            ("a".to_owned(), "1".to_owned()),
        ]);
        assert_eq!(render_string_map(&map), "{ a = \"1\", b = \"2\" }");
        let ints: BTreeMap<String, i64> =
            BTreeMap::from([("x".to_owned(), 4), ("y".to_owned(), 0)]);
        assert_eq!(render_int_map(&ints), "{ x = 4 }");
        assert_eq!(render_string_array(&["a".to_owned()]), "[\"a\"]");
        assert_eq!(format_float(0.90), "0.9");
    }

    #[test]
    fn multiline_string_round_trips_a_newline_and_escapes_quotes() {
        let rendered = toml_multiline_basic_string("line one\nline two\"\"x");
        assert!(rendered.starts_with("\"\"\"\n"));
        assert!(rendered.ends_with("\"\"\""));
        assert!(rendered.contains("\\\"\""));
    }

    #[test]
    fn full_template_keeps_the_user_path_header_line() {
        let out = render_toml_for_scope(
            &Config::default(),
            RenderScope::Full,
            "/home/u/reasonix.toml",
        );
        assert!(out.contains("# user config: /home/u/reasonix.toml"));
        assert!(out.contains("config_version = 12"));
    }

    #[test]
    fn plugins_for_scope_preserves_order_until_source_tag_lands() {
        let plugins = vec![
            PluginEntry {
                name: "a".to_owned(),
                ..PluginEntry::default()
            },
            PluginEntry {
                name: "b".to_owned(),
                ..PluginEntry::default()
            },
        ];
        let kept = plugins_for_scope(&plugins, RenderScope::Project);
        assert_eq!(kept.len(), 2);
    }

    #[test]
    fn provider_model_overrides_survive_the_user_and_project_renders() {
        let mut c = Config::default();
        c.providers.push(ProviderEntry {
            name: "vendor".to_owned(),
            model_overrides: BTreeMap::from([(
                "M".to_owned(),
                crate::provider::ProviderModelOverride {
                    context_window: 4096,
                    ..Default::default()
                },
            )]),
            ..ProviderEntry::default()
        });

        let user = render_toml_for_scope(&c, RenderScope::User, "/tmp/reasonix.toml");
        assert!(user.contains("[providers.model_overrides.M]"), "{user}");
        let reloaded: Config = toml::from_str(&user).expect("user render reloads");
        assert_eq!(
            reloaded.providers[0].model_overrides["M"].context_window,
            4096
        );

        let delta = render_toml_project_delta(&c);
        assert!(delta.contains("[providers.model_overrides.M]"), "{delta}");
    }
}
