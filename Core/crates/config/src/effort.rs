//! Effort and reasoning-protocol ladders (CONFIG-024, `docs/contracts/config.md` §13).
//!
//! Parity target: `internal/contract/config/effort.go` with its siblings
//! `effort_models.go`, `effort_protocol.go`, `effort_field.go`, and
//! `model_effort.go`. The request-side mapping lives in `reasonix-provider`; this
//! module is the configuration-layer ladder the CLI and the settings UI read
//! before any request is built, so it must not depend on the provider crate.

use reasonix_contract::provider as vendor;

use crate::model_mode::ModelModeDecl;
use crate::provider::ProviderEntry;

// ---------------------------------------------------------------------------
// Reasoning protocol constants (effort.go ReasoningProtocol*).
// ---------------------------------------------------------------------------

/// Provider default: no declaration is stored.
pub const PROTOCOL_AUTO: &str = "auto";
/// Anthropic extended-thinking shape.
pub const PROTOCOL_ANTHROPIC: &str = "anthropic";
/// DeepSeek reasoning shape.
pub const PROTOCOL_DEEPSEEK: &str = "deepseek";
/// Zhipu GLM reasoning shape.
pub const PROTOCOL_GLM: &str = "glm";
/// Moonshot Kimi K3 fixed vocabulary.
pub const PROTOCOL_KIMI_K3: &str = "kimi-k3";
/// OpenAI Responses / Chat Completions depth vocabulary.
pub const PROTOCOL_OPENAI: &str = "openai";
/// Thinking switched off by the user.
pub const PROTOCOL_NONE: &str = "none";

/// The marker message a refusal carries so callers branch on `errors.Is`
/// rather than parsing the message (Go: `ErrEffortUnsupported`).
pub const ERR_EFFORT_UNSUPPORTED: &str = "effort level not supported by the model";

/// A refused `/effort` level. Every `Err` from [`normalize_effort`] carries
/// the unsupported marker; the inner message is the usage hint the CLI shows.
#[derive(Debug, thiserror::Error, Clone, PartialEq, Eq)]
#[error("{message}")]
pub struct EffortError {
    message: String,
}

impl EffortError {
    /// Whether the refusal matches the `ErrEffortUnsupported` marker.
    pub fn is_unsupported(&self) -> bool {
        true
    }
}

fn effort_error(message: impl Into<String>) -> EffortError {
    EffortError {
        message: message.into(),
    }
}

/// The abstract effort levels a provider/model can set through the `/effort`
/// command (Go: `EffortCapability`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EffortCapability {
    /// Whether the entry exposes any effort control at all.
    pub supported: bool,
    /// Menu levels in order; `auto` is carried implicitly first when present.
    pub levels: Vec<String>,
    /// The level the API applies when the request omits the field.
    pub default: String,
}

// ---------------------------------------------------------------------------
// Level and protocol normalization helpers.
// ---------------------------------------------------------------------------

/// Trimmed, lowercased level spelling (Go: `normalizeEffortLevel`).
pub fn normalize_effort_level(raw: &str) -> String {
    raw.trim().to_ascii_lowercase()
}

/// Normalized stored effort: `auto` and the retired `off` both store empty
/// (Go: `normalizeStoredEffort`).
pub fn normalize_stored_effort(raw: &str) -> String {
    let level = normalize_effort_level(raw);
    if level == PROTOCOL_AUTO || level == "off" {
        String::new()
    } else {
        level
    }
}

/// Declared effort vocabulary: trimmed, lower-cased, deduplicated, without
/// `auto`, which every ladder carries implicitly (Go: `normalizedEffortLevels`).
pub fn normalized_effort_levels(levels: &[String]) -> Vec<String> {
    if levels.is_empty() {
        return Vec::new();
    }
    let mut out: Vec<String> = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    for raw in levels {
        let level = normalize_effort_level(raw);
        if level.is_empty() || level == PROTOCOL_AUTO || !seen.insert(level.clone()) {
            continue;
        }
        out.push(level);
    }
    out
}

/// The entry's declared vocabulary, empty when none is declared (Go:
/// `normalizedSupportedEfforts`).
pub fn normalized_supported_efforts(entry: &ProviderEntry) -> Vec<String> {
    if entry.supported_efforts.is_empty() {
        return Vec::new();
    }
    normalized_effort_levels(&entry.supported_efforts)
}

/// Read-side protocol normalization: an unknown value falls back to empty
/// (Go: `normalizeReasoningProtocol`).
pub fn normalize_reasoning_protocol(raw: &str) -> String {
    match raw.trim().to_ascii_lowercase().as_str() {
        "" | PROTOCOL_AUTO => String::new(),
        PROTOCOL_ANTHROPIC | PROTOCOL_DEEPSEEK | PROTOCOL_GLM | PROTOCOL_KIMI_K3
        | PROTOCOL_OPENAI | PROTOCOL_NONE => raw.trim().to_ascii_lowercase(),
        _ => String::new(),
    }
}

/// Validates a declared protocol and returns what to store for it. Auto stores
/// as empty; an unrecognised value is refused rather than normalized away — a
/// typo that quietly means auto is a setting that does nothing and reads as one
/// that failed (Go: `StoredReasoningProtocol`).
pub fn stored_reasoning_protocol(raw: &str) -> (String, bool) {
    match raw.trim().to_ascii_lowercase().as_str() {
        "" | PROTOCOL_AUTO => (String::new(), true),
        PROTOCOL_ANTHROPIC | PROTOCOL_DEEPSEEK | PROTOCOL_GLM | PROTOCOL_KIMI_K3
        | PROTOCOL_OPENAI | PROTOCOL_NONE => (raw.trim().to_ascii_lowercase(), true),
        _ => (String::new(), false),
    }
}

/// What a declared effort vocabulary stores as (Go: `StoredEffortLevels`).
pub fn stored_effort_levels(levels: &[String]) -> Vec<String> {
    normalized_effort_levels(levels)
}

/// The explicit protocol the entry declares; `auto` reads as empty (Go:
/// `explicitReasoningProtocol`).
pub fn explicit_reasoning_protocol(entry: &ProviderEntry) -> String {
    normalize_reasoning_protocol(&entry.reasoning_protocol)
}

fn contains_level(haystack: &[String], needle: &str) -> bool {
    haystack.iter().any(|level| level == needle)
}

// ---------------------------------------------------------------------------
// Vendor endpoints and the model-declared ladder table (effort_models.go).
// ---------------------------------------------------------------------------

/// The set of hosts a vendor's own ladder was established against. Host-only
/// exact or suffix matching: a full-URL substring would let an unrelated URL
/// enable a vendor's extensions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct VendorEndpoint {
    pub(crate) hosts: &'static [&'static str],
    pub(crate) suffixes: &'static [&'static str],
}

fn vendor_serves(host: &str, vendor: &VendorEndpoint) -> bool {
    if host.is_empty() {
        return false;
    }
    vendor.hosts.contains(&host) || vendor.suffixes.iter().any(|s| host.ends_with(s))
}

const DEEPSEEK_VENDOR: VendorEndpoint = VendorEndpoint {
    hosts: &["api.deepseek.com"],
    suffixes: &[],
};
pub(crate) const OPENAI_VENDOR: VendorEndpoint = VendorEndpoint {
    hosts: &["api.openai.com"],
    suffixes: &[],
};
/// Model Studio OpenAI-compatible endpoint: the legacy regional hosts and the
/// per-workspace `<id>.<region>.maas.aliyuncs.com` ones.
const DASHSCOPE_VENDOR: VendorEndpoint = VendorEndpoint {
    hosts: &["dashscope.aliyuncs.com", "dashscope-intl.aliyuncs.com"],
    suffixes: &[".maas.aliyuncs.com"],
};

/// One model's own effort declaration in the model table.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ModelRow {
    protocol: &'static str,
    levels: &'static [&'static str],
    default: &'static str,
    aliases: &'static [(&'static str, &'static str)],
    vendor: VendorEndpoint,
    kinds: &'static [&'static str],
    context_window: i64,
    /// The optional run modes the model declares beside its ladder (Go
    /// `modelReasoningCapability.Modes`), matched against the entry by
    /// [`crate::model_mode::request_modes`].
    modes: &'static [ModelModeDecl],
}

/// The resolved, owned form of a model row after vendor/standard filtering.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ModelLadder {
    protocol: String,
    levels: Vec<String>,
    default: String,
    aliases: Vec<(String, String)>,
}

impl ModelRow {
    fn ladder(&self) -> ModelLadder {
        ModelLadder {
            protocol: self.protocol.to_owned(),
            levels: self.levels.iter().map(|l| l.to_string()).collect(),
            default: self.default.to_owned(),
            aliases: self
                .aliases
                .iter()
                .map(|(from, to)| (from.to_string(), to.to_string()))
                .collect(),
        }
    }
}
static FLASH_CAP: ModelRow = ModelRow {
    protocol: PROTOCOL_DEEPSEEK,
    levels: &["disabled", "low", "high", "max"],
    default: "high",
    aliases: &[
        ("minimal", "low"),
        ("medium", "high"),
        ("xhigh", "high"),
        ("ultra", "max"),
    ],
    vendor: DEEPSEEK_VENDOR,
    kinds: &["openai"],
    context_window: 1_000_000,
    modes: &[],
};

static DEEPSEEK_PRO_CAP: ModelRow = ModelRow {
    protocol: PROTOCOL_DEEPSEEK,
    levels: &["disabled", "high", "max"],
    default: "high",
    aliases: &[],
    vendor: DEEPSEEK_VENDOR,
    kinds: &["openai"],
    context_window: 1_000_000,
    modes: &[],
};

static GPT56_CAP: ModelRow = ModelRow {
    protocol: PROTOCOL_OPENAI,
    levels: &["none", "low", "medium", "high", "xhigh", "max"],
    default: "medium",
    aliases: &[("minimal", "low")],
    vendor: OPENAI_VENDOR,
    kinds: &["openai", "responses"],
    context_window: 0,
    modes: &[crate::model_mode::OPENAI_PRO_MODE],
};

static GPT6_CAP: ModelRow = ModelRow {
    protocol: PROTOCOL_OPENAI,
    levels: &["none", "low", "medium", "high", "xhigh", "max"],
    default: "medium",
    aliases: &[("minimal", "low")],
    vendor: OPENAI_VENDOR,
    kinds: &["responses"],
    context_window: 0,
    modes: &[crate::model_mode::OPENAI_PRO_MODE],
};

static GPT6_ASTRA_CAP: ModelRow = ModelRow {
    protocol: PROTOCOL_OPENAI,
    levels: &["low", "medium", "high", "xhigh", "max"],
    default: "",
    aliases: &[("minimal", "low")],
    vendor: OPENAI_VENDOR,
    kinds: &["responses"],
    context_window: 0,
    modes: &[crate::model_mode::OPENAI_PRO_MODE],
};

static QWEN38_CAP: ModelRow = ModelRow {
    protocol: PROTOCOL_OPENAI,
    levels: &["none", "low", "medium", "xhigh"],
    default: "xhigh",
    aliases: &[("minimal", "low"), ("high", "xhigh"), ("max", "xhigh")],
    vendor: DASHSCOPE_VENDOR,
    kinds: &["openai"],
    context_window: 0,
    modes: &[],
};

/// Keyed by exact model id, so a gateway serving a model under the same id
/// inherits its declaration (Go: `modelReasoningCapabilities`).
fn model_row(model: &str) -> Option<&'static ModelRow> {
    match model {
        "deepseek-flash" => Some(&FLASH_CAP),
        "deepseek-v4-pro" => Some(&DEEPSEEK_PRO_CAP),
        "deepseek-v4-flash" | "deepseek-v4-flash-vision-exp" => Some(&FLASH_CAP),
        "gpt-5.6" | "gpt-5.6-luna" | "gpt-5.6-sol" | "gpt-5.6-terra" => Some(&GPT56_CAP),
        "gpt-6-sol" | "gpt-6-luna" => Some(&GPT6_CAP),
        "gpt-6-astra" => Some(&GPT6_ASTRA_CAP),
        "qwen3.8-max" | "qwen3.8-max-0902" | "qwen3.8-flash" | "qwen3.8-2.4t-a95b"
        | "qwen3.8-27b" => Some(&QWEN38_CAP),
        _ => None,
    }
}

/// The mode declarations the named model carries (Go
/// `modelReasoningCapabilities[model].Modes`): an undeclared model carries
/// none, so no mode can be asked of it.
pub(crate) fn declared_modes(model: &str) -> &'static [ModelModeDecl] {
    model_row(model).map(|row| row.modes).unwrap_or(&[])
}

/// The model table's declaration for this entry, when the wire matches
/// (Go: `resolvedModelReasoningCapability`).
fn resolved_model_row(entry: &ProviderEntry) -> Option<&'static ModelRow> {
    let row = model_row(&entry.model.trim().to_ascii_lowercase())?;
    let kinds = if row.kinds.is_empty() {
        &["openai"][..]
    } else {
        row.kinds
    };
    if !kinds.contains(&entry.kind.trim().to_ascii_lowercase().as_str()) {
        return None;
    }
    Some(row)
}

/// Whether the entry's endpoint serves the vendor's own ladder (Go:
/// `servedByVendor`).
pub(crate) fn served_by_vendor(entry: &ProviderEntry, vendor_endpoint: &VendorEndpoint) -> bool {
    vendor_serves(
        &crate::provider::official_provider_host(&entry.base_url),
        vendor_endpoint,
    )
}

/// A level any OpenAI-compatible endpoint is expected to take. `max` and
/// `xhigh` are vendor extensions an unmeasured endpoint rejects (Go:
/// `standardEffortLevel`).
fn standard_effort_level(level: &str) -> bool {
    matches!(
        level,
        "auto" | "none" | "disabled" | "off" | "low" | "medium" | "high"
    )
}

/// The most depth a standard vocabulary can ask for (Go: `deepestStandardLevel`).
fn deepest_standard_level(levels: &[String]) -> &'static str {
    for level in ["high", "medium", "low"] {
        if contains_level(levels, level) {
            return level;
        }
    }
    ""
}

/// Drop the levels only the vendor's own endpoint is known to take, keeping
/// the API's documented depth vocabulary plus the switches; a dropped level
/// degrades onto the deepest standard one rather than being refused (Go:
/// `standardLadder`).
fn standard_ladder(row: &ModelRow) -> ModelLadder {
    let base = row.ladder();
    let mut levels: Vec<String> = Vec::new();
    let mut dropped: Vec<String> = Vec::new();
    for level in &base.levels {
        if standard_effort_level(level) {
            levels.push(level.clone());
        } else {
            dropped.push(level.clone());
        }
    }
    let deepest = deepest_standard_level(&levels);
    let mut aliases: Vec<(String, String)> = base.aliases;
    if !deepest.is_empty() && !dropped.is_empty() {
        aliases = aliases
            .into_iter()
            .map(|(from, to)| {
                if dropped.contains(&to) {
                    (from, deepest.to_owned())
                } else {
                    (from, to)
                }
            })
            .collect();
        for level in &dropped {
            aliases.push((level.clone(), deepest.to_owned()));
        }
    }
    let default = if base.default.is_empty() || !levels.contains(&base.default) {
        String::new()
    } else {
        base.default
    };
    ModelLadder {
        protocol: base.protocol,
        levels,
        default,
        aliases,
    }
}

/// The alias target for a stored level in the ladder, if one exists.
fn ladder_alias<'a>(ladder: &'a ModelLadder, level: &str) -> Option<&'a String> {
    ladder
        .aliases
        .iter()
        .find(|(from, _)| from == level)
        .map(|(_, to)| to)
}

/// The model table's ladder for the endpoint in hand: the vendor's endpoint
/// gets all of it; anyone else serving the same model gets its standard
/// vocabulary (Go: `resolvedModelEffortLadder`).
fn resolved_model_effort_ladder(entry: &ProviderEntry) -> Option<ModelLadder> {
    let row = resolved_model_row(entry)?;
    if served_by_vendor(entry, &row.vendor) {
        Some(row.ladder())
    } else {
        Some(standard_ladder(row))
    }
}

// ---------------------------------------------------------------------------
// Endpoint entry predicates (effort.go, anthropic_contract.go, minimax.go).
// ---------------------------------------------------------------------------

fn entry_kind(entry: &ProviderEntry) -> String {
    entry.kind.trim().to_ascii_lowercase()
}

fn entry_model(entry: &ProviderEntry) -> String {
    entry.model.trim().to_ascii_lowercase()
}

fn is_deepseek_entry(entry: &ProviderEntry) -> bool {
    entry_kind(entry) == "openai" && vendor::is_deepseek_endpoint(&entry.base_url)
}

fn is_minimax_entry(entry: &ProviderEntry) -> bool {
    let kind = entry_kind(entry);
    (kind == "openai" || kind == "anthropic") && vendor::is_minimax_endpoint(&entry.base_url)
}

fn is_zhipu_entry(entry: &ProviderEntry) -> bool {
    entry_kind(entry) == "openai" && vendor::is_zhipu_endpoint(&entry.base_url)
}

fn is_token_rhythm_glm_entry(entry: &ProviderEntry) -> bool {
    entry_kind(entry) == "openai"
        && vendor::is_token_rhythm_endpoint(&entry.base_url)
        && ["glm-5", "glm-5.1", "glm-5.2"].contains(&entry_model(entry).as_str())
}

fn is_longcat_entry(entry: &ProviderEntry) -> bool {
    entry_kind(entry) == "openai" && vendor::is_longcat_endpoint(&entry.base_url)
}

fn is_ollama_cloud_entry(entry: &ProviderEntry) -> bool {
    entry_kind(entry) == "openai" && vendor::is_ollama_cloud_endpoint(&entry.base_url)
}

fn is_mimo_entry(entry: &ProviderEntry) -> bool {
    let host = crate::provider::official_provider_host(&entry.base_url);
    host == "api.xiaomimimo.com" || host.ends_with(".xiaomimimo.com")
}

fn is_minimax_flash_entry(entry: &ProviderEntry) -> bool {
    explicit_reasoning_protocol(entry).is_empty()
        && is_minimax_entry(entry)
        && vendor::is_minimax_flash(&entry.model)
}

/// The levels that are actual depth switches rather than thinking on/off
/// binary controls (Go: `depthEffortLevels`).
fn depth_effort_levels(levels: &[String]) -> Vec<&str> {
    levels
        .iter()
        .map(String::as_str)
        .filter(|level| {
            !matches!(
                *level,
                "" | "auto" | "enabled" | "adaptive" | "disabled" | "none" | "off"
            )
        })
        .collect()
}

/// Whether the entry speaks the Anthropic extended-thinking contract, rather
/// than merely speaking an Anthropic-shaped wire (Go: `isAnthropicDepthEntry`).
fn is_anthropic_depth_entry(entry: &ProviderEntry) -> bool {
    if entry_kind(entry) != "anthropic" {
        return false;
    }
    if vendor::is_deepseek_endpoint(&entry.base_url) {
        // DeepSeek's Anthropic-compatible endpoint has depth of its own, on a
        // different dialect (thinking.type=enabled with output_config.effort).
        return false;
    }
    if entry.base_url.trim().is_empty() || vendor::is_native_anthropic(&entry.base_url) {
        return true;
    }
    if !depth_effort_levels(&normalized_supported_efforts(entry)).is_empty() {
        return true;
    }
    // Curated-preset depth detection: the preset table belongs to another row
    // and is not mirrored here, so this branch reads false until it lands.
    false
}

// ---------------------------------------------------------------------------
// Zhipu GLM depth contract (config's local copy; the request-side copy lives
// in `reasonix-provider::effort`).
// ---------------------------------------------------------------------------

/// The documented depth contract for one GLM model.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ZhipuContract {
    levels: &'static [&'static str],
    default: &'static str,
    thinking_off: &'static [&'static str],
    disabled_to: &'static str,
}

static ZHIPU_GLM52: ZhipuContract = ZhipuContract {
    levels: &["none", "minimal", "low", "medium", "high", "xhigh", "max"],
    default: "max",
    thinking_off: &["none", "minimal"],
    disabled_to: "none",
};

static ZHIPU_GLM53: ZhipuContract = ZhipuContract {
    levels: &["low", "high", "max"],
    default: "max",
    thinking_off: &[],
    disabled_to: "low",
};

fn zhipu_contract_for_model(model: &str) -> Option<&'static ZhipuContract> {
    match model.trim().to_ascii_lowercase().as_str() {
        "glm-5.2" => Some(&ZHIPU_GLM52),
        "glm-5.3" | "glm-5.3-flash" => Some(&ZHIPU_GLM53),
        _ => None,
    }
}

/// The documented contract for this entry, when it speaks the GLM protocol or
/// sits on a Zhipu endpoint (Go: `zhipuDepthContract`).
fn zhipu_depth_contract(entry: &ProviderEntry) -> Option<&'static ZhipuContract> {
    if entry_kind(entry) != "openai" {
        return None;
    }
    let protocol = reasoning_protocol_for_entry(entry);
    if protocol != PROTOCOL_GLM && !is_zhipu_entry(entry) {
        return None;
    }
    zhipu_contract_for_model(&entry.model)
}

/// The contract the settings menu offers: a declared vocabulary wins over the
/// per-model table (Go: `zhipuMenuContract`).
fn zhipu_menu_contract(entry: &ProviderEntry) -> Option<&'static ZhipuContract> {
    if !normalized_supported_efforts(entry).is_empty() {
        return None;
    }
    zhipu_depth_contract(entry)
}

fn zhipu_forces_thinking(contract: &ZhipuContract) -> bool {
    contract.thinking_off.is_empty()
}

/// Translates a stored legacy binary choice onto the menu contract (Go:
/// `zhipuLegacyStoredEffort`).
fn zhipu_legacy_stored_effort(entry: &ProviderEntry, effort: &str) -> String {
    let Some(menu) = zhipu_menu_contract(entry) else {
        return effort.to_owned();
    };
    match effort {
        "enabled" => menu.default.to_owned(),
        "disabled" => menu.disabled_to.to_owned(),
        other => other.to_owned(),
    }
}

// ---------------------------------------------------------------------------
// Capability resolution (effort.go EffortCapabilityForEntry).
// ---------------------------------------------------------------------------

fn binary_capability(default: &str) -> EffortCapability {
    EffortCapability {
        supported: true,
        levels: vec![
            "auto".to_owned(),
            "enabled".to_owned(),
            "disabled".to_owned(),
        ],
        default: default.to_owned(),
    }
}

fn deepseek_fallback_capability(entry: &ProviderEntry) -> EffortCapability {
    let mut levels = vec![
        "auto".to_owned(),
        "disabled".to_owned(),
        "high".to_owned(),
        "max".to_owned(),
    ];
    if !served_by_vendor(entry, &DEEPSEEK_VENDOR) {
        levels.pop();
    }
    EffortCapability {
        supported: true,
        levels,
        default: "high".to_owned(),
    }
}

fn openai_capability() -> EffortCapability {
    EffortCapability {
        supported: true,
        levels: vec!["auto", "low", "medium", "high"]
            .into_iter()
            .map(str::to_owned)
            .collect(),
        default: PROTOCOL_AUTO.to_owned(),
    }
}

fn mimo_capability() -> EffortCapability {
    EffortCapability {
        supported: true,
        levels: vec!["auto", "none", "low", "medium", "high"]
            .into_iter()
            .map(str::to_owned)
            .collect(),
        default: PROTOCOL_AUTO.to_owned(),
    }
}

fn kimi_k3_capability() -> EffortCapability {
    EffortCapability {
        supported: true,
        levels: vec!["auto", "low", "high", "max"]
            .into_iter()
            .map(str::to_owned)
            .collect(),
        default: "max".to_owned(),
    }
}

fn anthropic_capability() -> EffortCapability {
    EffortCapability {
        supported: true,
        levels: vec!["auto", "low", "medium", "high", "xhigh", "max"]
            .into_iter()
            .map(str::to_owned)
            .collect(),
        default: PROTOCOL_AUTO.to_owned(),
    }
}

fn ollama_cloud_capability() -> EffortCapability {
    EffortCapability {
        supported: true,
        levels: vec!["auto", "none", "low", "medium", "high", "max"]
            .into_iter()
            .map(str::to_owned)
            .collect(),
        default: PROTOCOL_AUTO.to_owned(),
    }
}

fn capability_from_ladder(ladder: &ModelLadder) -> EffortCapability {
    let mut levels = vec![PROTOCOL_AUTO.to_owned()];
    levels.extend(ladder.levels.clone());
    let default = if ladder.default.is_empty() || !contains_level(&ladder.levels, &ladder.default) {
        PROTOCOL_AUTO.to_owned()
    } else {
        ladder.default.clone()
    };
    EffortCapability {
        supported: true,
        levels,
        default,
    }
}

fn capability_for_protocol(entry: &ProviderEntry, protocol: &str) -> Option<EffortCapability> {
    match protocol {
        PROTOCOL_DEEPSEEK => {
            if let Some(ladder) = resolved_model_effort_ladder(entry)
                && ladder.protocol == PROTOCOL_DEEPSEEK
            {
                return Some(capability_from_ladder(&ladder));
            }
            Some(deepseek_fallback_capability(entry))
        }
        PROTOCOL_GLM => Some(zhipu_effort_capability(entry)),
        PROTOCOL_KIMI_K3 => Some(kimi_k3_capability()),
        PROTOCOL_ANTHROPIC => Some(anthropic_capability()),
        PROTOCOL_OPENAI => Some(if is_mimo_entry(entry) {
            mimo_capability()
        } else {
            openai_capability()
        }),
        _ => None,
    }
}

/// The /effort menu for a Zhipu GLM entry: the depth contract when the model
/// has one, otherwise the binary thinking knob (Go: `zhipuEffortCapability`).
fn zhipu_effort_capability(entry: &ProviderEntry) -> EffortCapability {
    zhipu_capability(entry).unwrap_or_else(|| binary_capability("enabled"))
}

fn zhipu_capability(entry: &ProviderEntry) -> Option<EffortCapability> {
    let contract = zhipu_depth_contract(entry)?;
    let mut levels = vec![PROTOCOL_AUTO.to_owned()];
    levels.extend(contract.levels.iter().map(|s| s.to_string()));
    Some(EffortCapability {
        supported: true,
        levels,
        default: contract.default.to_owned(),
    })
}

/// The protocol a connected entry speaks, inferred from its declaration, the
/// model table, its endpoint, and its wire shape (Go: `ReasoningProtocolForEntry`).
pub fn reasoning_protocol_for_entry(entry: &ProviderEntry) -> String {
    let explicit = explicit_reasoning_protocol(entry);
    if !explicit.is_empty() {
        return explicit;
    }
    if let Some(row) = resolved_model_row(entry) {
        return row.protocol.to_owned();
    }
    if is_anthropic_depth_entry(entry) {
        return PROTOCOL_ANTHROPIC.to_owned();
    }
    if is_token_rhythm_glm_entry(entry) {
        return PROTOCOL_GLM.to_owned();
    }
    if is_deepseek_entry(entry) {
        return PROTOCOL_DEEPSEEK.to_owned();
    }
    if is_mimo_entry(entry) {
        return PROTOCOL_OPENAI.to_owned();
    }
    String::new()
}

/// What the `/effort` command can set on this entry, with its menu levels and
/// default (Go: `EffortCapabilityForEntry`).
pub fn effort_capability_for_entry(entry: &ProviderEntry) -> EffortCapability {
    let explicit = explicit_reasoning_protocol(entry);
    if explicit == PROTOCOL_NONE {
        return EffortCapability::default();
    }
    if explicit == PROTOCOL_KIMI_K3 {
        return kimi_k3_capability();
    }
    if is_minimax_flash_entry(entry) {
        let mut levels = vec![PROTOCOL_AUTO.to_owned()];
        levels.extend(vendor::MINIMAX_FLASH_EFFORTS.iter().map(|s| s.to_string()));
        return EffortCapability {
            supported: true,
            levels,
            default: "max".to_owned(),
        };
    }
    let supported = normalized_supported_efforts(entry);
    if !supported.is_empty() {
        let mut default = normalize_effort_level(&entry.default_effort);
        if default.is_empty() || !contains_level(&supported, &default) {
            default = supported[0].clone();
        }
        let mut levels = vec![PROTOCOL_AUTO.to_owned()];
        levels.extend(supported);
        return EffortCapability {
            supported: true,
            levels,
            default,
        };
    }
    if let Some(capability) = capability_for_protocol(entry, &explicit) {
        return capability;
    }
    if let Some(ladder) = resolved_model_effort_ladder(entry) {
        return capability_from_ladder(&ladder);
    }
    if let Some(capability) = capability_for_protocol(entry, &reasoning_protocol_for_entry(entry)) {
        return capability;
    }
    if is_minimax_entry(entry) {
        let default = if entry_kind(entry) == "anthropic" {
            "disabled"
        } else {
            "adaptive"
        };
        return EffortCapability {
            supported: true,
            levels: vec![
                PROTOCOL_AUTO.to_owned(),
                "adaptive".to_owned(),
                "disabled".to_owned(),
            ],
            default: default.to_owned(),
        };
    }
    if is_zhipu_entry(entry) {
        return zhipu_effort_capability(entry);
    }
    if is_longcat_entry(entry) {
        return binary_capability("enabled");
    }
    if is_ollama_cloud_entry(entry) {
        return ollama_cloud_capability();
    }
    if entry_kind(entry) == "anthropic" {
        return binary_capability(PROTOCOL_AUTO);
    }
    EffortCapability::default()
}

// ---------------------------------------------------------------------------
// Per-protocol level normalizers (effort.go NormalizeEffort chain).
// ---------------------------------------------------------------------------

fn normalize_binary_thinking(level: &str) -> Result<String, EffortError> {
    match level {
        "enabled" | "disabled" => Ok(level.to_owned()),
        "off" => Ok("disabled".to_owned()),
        "low" | "medium" | "high" | "xhigh" | "max" => Ok("enabled".to_owned()),
        _ => Err(effort_error("usage: /effort auto|enabled|disabled")),
    }
}

fn normalize_openai_reasoning_effort(
    entry: &ProviderEntry,
    level: &str,
) -> Result<String, EffortError> {
    if is_mimo_entry(entry) {
        if ["none", "low", "medium", "high"].contains(&level) {
            return Ok(level.to_owned());
        }
        return Err(effort_error("usage: /effort auto|none|low|medium|high"));
    }
    if ["low", "medium", "high"].contains(&level) {
        Ok(level.to_owned())
    } else {
        Err(effort_error("usage: /effort auto|low|medium|high"))
    }
}

fn normalize_kimi_k3_reasoning_effort(level: &str) -> Result<String, EffortError> {
    if ["low", "high", "max"].contains(&level) {
        Ok(level.to_owned())
    } else {
        Err(effort_error("usage: /effort auto|low|high|max"))
    }
}

fn normalize_deepseek_reasoning_effort(
    entry: &ProviderEntry,
    level: &str,
) -> Result<String, EffortError> {
    let vendor = served_by_vendor(entry, &DEEPSEEK_VENDOR);
    match level {
        "disabled" | "off" => Ok("disabled".to_owned()),
        "low" | "medium" | "high" => Ok("high".to_owned()),
        "max" | "xhigh" => {
            if vendor {
                Ok("max".to_owned())
            } else {
                Ok("high".to_owned())
            }
        }
        _ => {
            if vendor {
                Err(effort_error("usage: /effort auto|disabled|high|max"))
            } else {
                Err(effort_error("usage: /effort auto|disabled|high"))
            }
        }
    }
}

fn normalize_anthropic_effort(level: &str) -> Result<String, EffortError> {
    if ["low", "medium", "high", "xhigh", "max"].contains(&level) {
        Ok(level.to_owned())
    } else {
        Err(effort_error(
            "usage: /effort auto|low|medium|high|xhigh|max",
        ))
    }
}

fn normalize_minimax_binary_effort(level: &str) -> Result<String, EffortError> {
    match level {
        "adaptive" | "disabled" => Ok(level.to_owned()),
        "off" | "xhigh" | "max" => Ok("disabled".to_owned()),
        "low" | "medium" | "high" => Ok("adaptive".to_owned()),
        _ => Err(effort_error("usage: /effort auto|adaptive|disabled")),
    }
}

fn normalize_minimax_flash_effort(level: &str) -> Result<String, EffortError> {
    if vendor::MINIMAX_FLASH_EFFORTS.contains(&level) {
        Ok(level.to_owned())
    } else {
        Err(effort_error(
            "usage: /effort auto|low|medium|high|xhigh|max",
        ))
    }
}

fn normalize_zhipu_effort(entry: &ProviderEntry, level: &str) -> Result<String, EffortError> {
    let capability = zhipu_capability(entry).unwrap_or_else(|| binary_capability("enabled"));
    if contains_level(&capability.levels, level) {
        return Ok(level.to_owned());
    }
    if let Some(menu) = zhipu_menu_contract(entry) {
        return Err(effort_error(format!(
            "usage: /effort auto|{}",
            menu.levels.join("|")
        )));
    }
    Err(effort_error(format!(
        "usage: /effort auto|{}",
        capability.levels.join("|")
    )))
}

fn effort_not_configurable_error(entry: &ProviderEntry) -> EffortError {
    let name = if entry.name.trim().is_empty() {
        "this model"
    } else {
        entry.name.trim()
    };
    let message = if effort_undeclared(entry) {
        format!(
            "provider {name:?}: no effort levels are declared; list the provider's levels as \
             supported_efforts on its [[providers]] entry"
        )
    } else {
        format!("provider {name:?}: effort is not configurable")
    };
    effort_error(message)
}

/// Validates and normalizes a `/effort` choice against the entry's ladder.
/// Every refusal carries the unsupported marker (Go: `NormalizeEffort`).
pub fn normalize_effort(entry: &ProviderEntry, raw: &str) -> Result<String, EffortError> {
    let level = normalize_effort_level(raw);
    if level.is_empty() {
        return Err(effort_error("usage: /effort auto|<level>"));
    }
    if level == PROTOCOL_AUTO {
        return Ok(String::new());
    }
    let explicit = explicit_reasoning_protocol(entry);
    if explicit == PROTOCOL_NONE {
        return Err(effort_not_configurable_error(entry));
    }
    if explicit == PROTOCOL_KIMI_K3 {
        return normalize_kimi_k3_reasoning_effort(&level);
    }
    if is_minimax_flash_entry(entry) {
        return normalize_minimax_flash_effort(&level);
    }
    let supported = normalized_supported_efforts(entry);
    if !supported.is_empty() {
        if contains_level(&supported, &level) {
            return Ok(level);
        }
        return Err(effort_error(format!(
            "usage: /effort auto|{}",
            supported.join("|")
        )));
    }
    if let Some(ladder) = resolved_model_effort_ladder(entry)
        && (explicit.is_empty() || explicit == ladder.protocol)
    {
        if contains_level(&ladder.levels, &level) {
            return Ok(level);
        }
        if let Some(mapped) = ladder_alias(&ladder, &level)
            && contains_level(&ladder.levels, mapped)
        {
            return Ok(mapped.clone());
        }
    }
    if let Some(result) = normalize_by_contract(entry, &level) {
        return result;
    }
    Err(effort_not_configurable_error(entry))
}

/// Which depth normalizer the entry's own contract implies: its reasoning
/// protocol first, then the vendor families that carry no protocol marker.
fn normalize_by_contract(
    entry: &ProviderEntry,
    level: &str,
) -> Option<Result<String, EffortError>> {
    let normalized = match reasoning_protocol_for_entry(entry).as_str() {
        PROTOCOL_DEEPSEEK => normalize_deepseek_reasoning_effort(entry, level),
        PROTOCOL_OPENAI => normalize_openai_reasoning_effort(entry, level),
        PROTOCOL_KIMI_K3 => normalize_kimi_k3_reasoning_effort(level),
        PROTOCOL_GLM => normalize_zhipu_effort(entry, level),
        PROTOCOL_ANTHROPIC => normalize_anthropic_effort(level),
        _ => return normalize_vendor_family(entry, level),
    };
    Some(normalized)
}

/// Vendor families with no reasoning-protocol marker of their own.
fn normalize_vendor_family(
    entry: &ProviderEntry,
    level: &str,
) -> Option<Result<String, EffortError>> {
    if is_minimax_entry(entry) {
        return Some(normalize_minimax_binary_effort(level));
    }
    if is_zhipu_entry(entry) {
        return Some(normalize_zhipu_effort(entry, level));
    }
    if is_longcat_entry(entry) {
        return Some(normalize_binary_thinking(level));
    }
    if is_ollama_cloud_entry(entry) {
        return Some(match level {
            "none" | "disabled" | "off" => Ok("none".to_owned()),
            "low" | "medium" | "high" | "max" => Ok(level.to_owned()),
            "xhigh" => Ok("max".to_owned()),
            _ => Err(effort_error("usage: /effort auto|none|low|medium|high|max")),
        });
    }
    if entry_kind(entry) == "anthropic" {
        return Some(normalize_binary_thinking(level));
    }
    None
}

// ---------------------------------------------------------------------------
// Read-side surface: display, effective, inherited, undeclared, forced thinking.
// ---------------------------------------------------------------------------

/// What the settings UI shows as the current choice (Go: `EffortDisplay`).
pub fn effort_display(entry: &ProviderEntry) -> String {
    if entry.effort.trim().is_empty() {
        return PROTOCOL_AUTO.to_owned();
    }
    let mut effort = zhipu_legacy_stored_effort(entry, &normalize_effort_level(&entry.effort));
    if !effort_in_contract(entry, &effort) {
        effort = PROTOCOL_AUTO.to_owned();
    }
    effort
}

/// The level a request will actually carry after defaults and translations
/// (Go: `EffectiveEffort`).
pub fn effective_effort(entry: &ProviderEntry) -> String {
    let explicit = explicit_reasoning_protocol(entry);
    if explicit == PROTOCOL_NONE {
        return String::new();
    }
    let effort = zhipu_legacy_stored_effort(entry, &normalize_stored_effort(&entry.effort));
    if !effort.is_empty() && effort_in_contract(entry, &effort) {
        return effort;
    }
    if explicit == PROTOCOL_KIMI_K3 {
        return String::new();
    }
    let supported = normalized_supported_efforts(entry);
    if !supported.is_empty() {
        let mut default = normalize_effort_level(&entry.default_effort);
        if default.is_empty() || !contains_level(&supported, &default) {
            default = supported[0].clone();
        }
        return default;
    }
    String::new()
}

/// Accepts an effort chosen on an inherited entry, translating what the
/// provider accepts; reports whether the choice keeps meaning (Go:
/// `NormalizeInheritedEffort`).
pub fn normalize_inherited_effort(entry: &ProviderEntry, raw: &str) -> (String, bool) {
    let level = normalize_effort_level(raw);
    if level.is_empty() {
        return (String::new(), false);
    }
    if level == PROTOCOL_AUTO {
        return (String::new(), true);
    }
    let capability = effort_capability_for_entry(entry);
    if !capability.supported {
        return (String::new(), false);
    }
    if contains_level(&capability.levels, &level) {
        return (level, true);
    }
    if !normalized_supported_efforts(entry).is_empty() {
        return (String::new(), false);
    }
    let explicit = explicit_reasoning_protocol(entry);
    if let Some(row) = resolved_model_row(entry)
        && (explicit.is_empty() || explicit == row.protocol)
        && let Some(mapped) = row
            .aliases
            .iter()
            .find(|(from, _)| from == &level)
            .map(|(_, to)| to)
        && contains_level(&capability.levels, mapped)
    {
        return (mapped.to_string(), true);
    }
    if reasoning_protocol_for_entry(entry) == PROTOCOL_DEEPSEEK
        && let Ok(normalized) = normalize_deepseek_reasoning_effort(entry, &level)
        && normalized != level
        && contains_level(&capability.levels, &normalized)
    {
        if level == "max" {
            return (String::new(), false);
        }
        return (normalized, true);
    }
    (String::new(), false)
}

/// Whether the entry exposes no effort control at all (Go: `EffortUndeclared`).
pub fn effort_undeclared(entry: &ProviderEntry) -> bool {
    explicit_reasoning_protocol(entry) != PROTOCOL_NONE
        && !effort_capability_for_entry(entry).supported
}

/// Whether the stored level belongs to the entry's ladder (Go:
/// `effortInContract`).
fn effort_in_contract(entry: &ProviderEntry, level: &str) -> bool {
    let capability = effort_capability_for_entry(entry);
    if !capability.supported {
        return true;
    }
    contains_level(&capability.levels, level)
}

/// Whether the model runs thinking unconditionally, so even its lowest level
/// thinks (Go: `EffortForcesThinking`).
pub fn effort_forces_thinking(entry: &ProviderEntry) -> bool {
    zhipu_menu_contract(entry).is_some_and(zhipu_forces_thinking)
}

/// The wire vocabulary the request layer sends: the menu levels without the
/// implicit `auto` (Go: `RequestEffortLevels`). None when the entry exposes no
/// effort control.
pub fn request_effort_levels(entry: &ProviderEntry) -> Option<Vec<String>> {
    let capability = effort_capability_for_entry(entry);
    if !capability.supported {
        return None;
    }
    Some(capability.levels[1..].to_vec())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry_for(kind: &str, base_url: &str, model: &str) -> ProviderEntry {
        ProviderEntry {
            kind: kind.to_owned(),
            base_url: base_url.to_owned(),
            model: model.to_owned(),
            ..ProviderEntry::default()
        }
    }

    #[test]
    fn stored_protocol_validates_without_normalizing_typos() {
        assert_eq!(stored_reasoning_protocol(""), (String::new(), true));
        assert_eq!(stored_reasoning_protocol("auto"), (String::new(), true));
        assert_eq!(
            stored_reasoning_protocol("anthropic"),
            ("anthropic".to_owned(), true)
        );
        assert_eq!(
            stored_reasoning_protocol("responses"),
            (String::new(), false)
        );
    }

    #[test]
    fn deepseek_flash_vendor_ladder_and_normalization() {
        let entry = entry_for("openai", "https://api.deepseek.com", "deepseek-flash");
        let cap = effort_capability_for_entry(&entry);
        assert_eq!(cap.levels, ["auto", "disabled", "low", "high", "max"]);
        assert_eq!(cap.default, "high");
        assert_eq!(normalize_effort(&entry, "low").unwrap(), "low");
        assert_eq!(normalize_effort(&entry, "medium").unwrap(), "high");
        assert_eq!(normalize_effort(&entry, "max").unwrap(), "max");
        assert_eq!(normalize_effort(&entry, "xhigh").unwrap(), "high");
        assert_eq!(normalize_effort(&entry, "minimal").unwrap(), "low");
        assert_eq!(normalize_effort(&entry, "ultra").unwrap(), "max");
    }

    #[test]
    fn gpt56_non_vendor_keeps_the_standard_vocabulary_only() {
        let entry = entry_for("openai", "https://relay.example.com", "gpt-5.6");
        let cap = effort_capability_for_entry(&entry);
        assert_eq!(cap.levels, ["auto", "none", "low", "medium", "high"]);
        assert_eq!(cap.default, "medium");
        assert_eq!(normalize_effort(&entry, "minimal").unwrap(), "low");
        // The vendor extensions degrade to the deepest standard level rather
        // than being refused (TestGPT56MinimalDegradesInsteadOfBeingSent).
        assert_eq!(normalize_effort(&entry, "xhigh").unwrap(), "high");
        assert_eq!(normalize_effort(&entry, "max").unwrap(), "high");
        assert!(normalize_effort(&entry, "banana").is_err());
    }

    #[test]
    fn gpt56_vendor_endpoint_keeps_the_full_ladder() {
        let entry = entry_for("openai", "https://api.openai.com", "gpt-5.6");
        let cap = effort_capability_for_entry(&entry);
        assert_eq!(
            cap.levels,
            ["auto", "none", "low", "medium", "high", "xhigh", "max"]
        );
        assert_eq!(normalize_effort(&entry, "xhigh").unwrap(), "xhigh");
        assert_eq!(normalize_effort(&entry, "max").unwrap(), "max");
    }

    #[test]
    fn deepseek_pro_vendor_ladder() {
        let entry = entry_for("openai", "https://api.deepseek.com", "deepseek-v4-pro");
        let cap = effort_capability_for_entry(&entry);
        assert_eq!(cap.levels, ["auto", "disabled", "high", "max"]);
        assert_eq!(cap.default, "high");
        assert_eq!(normalize_effort(&entry, "low").unwrap(), "high");
        assert_eq!(normalize_effort(&entry, "max").unwrap(), "max");
        assert!(normalize_effort(&entry, "minimal").is_err());
    }

    #[test]
    fn zhipu_glm52_depth_contract() {
        let entry = entry_for("openai", "https://open.bigmodel.cn", "glm-5.2");
        let cap = effort_capability_for_entry(&entry);
        assert_eq!(
            cap.levels,
            [
                "auto", "none", "minimal", "low", "medium", "high", "xhigh", "max"
            ]
        );
        assert_eq!(cap.default, "max");
        for level in ["none", "minimal", "low", "medium", "high", "xhigh", "max"] {
            assert_eq!(normalize_effort(&entry, level).unwrap(), level);
        }
        let err = normalize_effort(&entry, "adaptive").unwrap_err();
        assert!(err.is_unsupported());
        assert_eq!(
            err.to_string(),
            "usage: /effort auto|none|minimal|low|medium|high|xhigh|max"
        );
    }

    #[test]
    fn zhipu_glm53_thinks_unconditionally() {
        let entry = entry_for("openai", "https://open.bigmodel.cn", "glm-5.3");
        let cap = effort_capability_for_entry(&entry);
        assert_eq!(cap.levels, ["auto", "low", "high", "max"]);
        assert_eq!(cap.default, "max");
        assert!(effort_forces_thinking(&entry));
        // A stored binary disabled choice lands on the cheapest accepted level.
        assert_eq!(zhipu_legacy_stored_effort(&entry, "disabled"), "low");
        let mut with_supported = entry.clone();
        with_supported.supported_efforts = vec!["low".to_owned(), "high".to_owned()];
        assert!(!effort_forces_thinking(&with_supported));
    }

    #[test]
    fn kimi_k3_fixed_vocabulary() {
        let mut entry = entry_for("openai", "https://relay.example.com", "model");
        entry.reasoning_protocol = "kimi-k3".to_owned();
        let cap = effort_capability_for_entry(&entry);
        assert_eq!(cap.levels, ["auto", "low", "high", "max"]);
        assert_eq!(cap.default, "max");
        assert_eq!(normalize_effort(&entry, "high").unwrap(), "high");
        assert!(normalize_effort(&entry, "adaptive").is_err());
    }

    #[test]
    fn mimo_endpoint_allows_none_alongside_depth() {
        let entry = entry_for("openai", "https://api.xiaomimimo.com", "mimo-7b");
        let cap = effort_capability_for_entry(&entry);
        assert_eq!(cap.levels, ["auto", "none", "low", "medium", "high"]);
        assert_eq!(cap.default, "auto");
        assert_eq!(normalize_effort(&entry, "low").unwrap(), "low");
        assert_eq!(normalize_effort(&entry, "high").unwrap(), "high");
        assert!(normalize_effort(&entry, "max").is_err());
    }

    #[test]
    fn plain_openai_endpoint_uses_the_standard_ladder() {
        let mut entry = entry_for("openai", "https://relay.example.com", "gpt-4o");
        entry.reasoning_protocol = "openai".to_owned();
        let cap = effort_capability_for_entry(&entry);
        assert_eq!(cap.levels, ["auto", "low", "medium", "high"]);
        assert_eq!(cap.default, "auto");
        assert_eq!(normalize_effort(&entry, "medium").unwrap(), "medium");
        assert!(normalize_effort(&entry, "max").is_err());
    }

    #[test]
    fn a_declared_vocabulary_wins_over_the_protocol_table() {
        let mut entry = entry_for("openai", "https://relay.example.com", "model");
        entry.supported_efforts =
            vec!["adaptive".to_owned(), "low".to_owned(), "medium".to_owned()];
        let cap = effort_capability_for_entry(&entry);
        assert_eq!(cap.levels, ["auto", "adaptive", "low", "medium"]);
        assert_eq!(cap.default, "adaptive");
        assert!(normalize_effort(&entry, "high").is_err());
    }

    #[test]
    fn inherited_effort_accepts_and_translates_the_flash_ladder() {
        let flash = entry_for("openai", "https://api.deepseek.com", "deepseek-flash");
        assert_eq!(
            normalize_inherited_effort(&flash, "auto"),
            (String::new(), true)
        );
        assert_eq!(
            normalize_inherited_effort(&flash, "low"),
            ("low".to_owned(), true)
        );
        assert_eq!(
            normalize_inherited_effort(&flash, "minimal"),
            ("low".to_owned(), true)
        );
        assert_eq!(
            normalize_inherited_effort(&flash, "medium"),
            ("high".to_owned(), true)
        );
        assert_eq!(
            normalize_inherited_effort(&flash, "max"),
            ("max".to_owned(), true)
        );
        assert_eq!(
            normalize_inherited_effort(&flash, "unknown"),
            (String::new(), false)
        );
        assert_eq!(
            normalize_inherited_effort(&flash, "ultra"),
            ("max".to_owned(), true)
        );

        let relay = entry_for("openai", "https://relay.example.com", "deepseek-flash");
        // A non-vendor relay drops the `max` extension rather than keeping it.
        assert_eq!(
            normalize_inherited_effort(&relay, "max"),
            (String::new(), false)
        );
        assert_eq!(
            normalize_inherited_effort(&relay, "high"),
            ("high".to_owned(), true)
        );
    }

    #[test]
    fn undeclared_entries_are_unsupported_until_none_is_declared() {
        let relay = entry_for("openai", "https://relay.example.com", "gpt-4o");
        assert!(effort_undeclared(&relay));
        let mut none = relay.clone();
        none.reasoning_protocol = "none".to_owned();
        assert!(!effort_undeclared(&none));
    }

    #[test]
    fn display_falls_back_to_auto_outside_the_binary_menu() {
        // TestAnthropicGatewayEffortDormantOutsideItsMenu: an undeclared
        // Anthropic gateway keeps only the binary toggle, so a depth level
        // stored on it reads back as auto.
        let relay = entry_for(
            "anthropic",
            "https://relay.example.com/anthropic",
            "claude-opus-4-8",
        );
        assert_eq!(effort_display(&relay), "auto");
        let mut stored = relay.clone();
        stored.effort = "max".to_owned();
        assert_eq!(effort_display(&stored), "auto");
        let mut known = relay.clone();
        known.effort = "disabled".to_owned();
        assert_eq!(effort_display(&known), "disabled");
    }

    #[test]
    fn effective_effort_falls_back_to_the_declared_default() {
        let mut relay = entry_for("openai", "https://relay.example.com", "model");
        relay.supported_efforts = vec!["low".to_owned(), "medium".to_owned()];
        // An unset stored effort still resolves to the connection's default.
        assert_eq!(effective_effort(&relay), "low");

        let mut stored = relay.clone();
        stored.effort = "max".to_owned();
        // A stored level outside the menu also runs at the declared default.
        assert_eq!(effective_effort(&stored), "low");

        let mut none = relay.clone();
        none.reasoning_protocol = "none".to_owned();
        assert_eq!(effective_effort(&none), "");

        let mut kimi = entry_for("openai", "https://relay.example.com", "model");
        kimi.reasoning_protocol = "kimi-k3".to_owned();
        assert_eq!(effective_effort(&kimi), "");
    }

    #[test]
    fn unsupported_entries_name_the_declaration_or_the_off_state() {
        let relay = entry_for("openai", "https://relay.example.com", "gpt-4o");
        let err = normalize_effort(&relay, "high").unwrap_err();
        assert!(err.is_unsupported());
        assert!(err.to_string().contains("supported_efforts"));

        let mut off = relay.clone();
        off.reasoning_protocol = "none".to_owned();
        let err = normalize_effort(&off, "high").unwrap_err();
        assert!(!err.to_string().contains("supported_efforts"));
        assert_eq!(
            err.to_string(),
            "provider \"this model\": effort is not configurable"
        );
    }

    #[test]
    fn minimax_binary_and_flash_entries() {
        let binary = entry_for("openai", "https://api.minimaxi.com", "MiniMax-M3");
        let cap = effort_capability_for_entry(&binary);
        assert_eq!(cap.levels, ["auto", "adaptive", "disabled"]);
        assert_eq!(cap.default, "adaptive");
        assert_eq!(normalize_effort(&binary, "off").unwrap(), "disabled");
        assert_eq!(normalize_effort(&binary, "low").unwrap(), "adaptive");
        assert_eq!(normalize_effort(&binary, "xhigh").unwrap(), "disabled");
        assert!(normalize_effort(&binary, "none").is_err());

        let flash = entry_for("openai", "https://api.minimax.io", "MiniMax-M3.1-Flash");
        let cap = effort_capability_for_entry(&flash);
        assert_eq!(
            cap.levels,
            ["auto", "low", "medium", "high", "xhigh", "max"]
        );
        assert_eq!(cap.default, "max");
        assert_eq!(normalize_effort(&flash, "xhigh").unwrap(), "xhigh");
    }

    #[test]
    fn longcat_and_ollama_cloud_endpoints() {
        let longcat = entry_for("openai", "https://api.longcat.chat", "longcat-flash");
        assert_eq!(normalize_effort(&longcat, "low").unwrap(), "enabled");
        assert_eq!(normalize_effort(&longcat, "off").unwrap(), "disabled");
        assert!(normalize_effort(&longcat, "adaptive").is_err());

        let ollama = entry_for("openai", "https://ollama.com", "llama");
        let cap = effort_capability_for_entry(&ollama);
        assert_eq!(cap.levels, ["auto", "none", "low", "medium", "high", "max"]);
        assert_eq!(normalize_effort(&ollama, "xhigh").unwrap(), "max");
        assert!(normalize_effort(&ollama, "banana").is_err());
    }

    #[test]
    fn deepseek_endpoint_is_not_the_anthropic_depth_contract() {
        let entry = entry_for("anthropic", "https://api.deepseek.com", "deepseek-flash");
        assert!(!is_anthropic_depth_entry(&entry));
    }

    #[test]
    fn a_relay_loses_the_vendor_extension_but_keeps_control() {
        let relay = entry_for(
            "openai",
            "https://relay.example.com/v1",
            "deepseek-v4-flash",
        );
        let cap = effort_capability_for_entry(&relay);
        assert!(cap.supported);
        assert!(!cap.levels.contains(&"max".to_owned()));
        assert_eq!(normalize_effort(&relay, "max").unwrap(), "high");
        assert_eq!(reasoning_protocol_for_entry(&relay), PROTOCOL_DEEPSEEK);
    }

    #[test]
    fn request_levels_drop_the_implicit_auto() {
        let mut entry = entry_for("openai", "https://relay.example.com", "gpt-4o");
        entry.reasoning_protocol = "openai".to_owned();
        let capability = effort_capability_for_entry(&entry);
        assert_eq!(
            request_effort_levels(&entry),
            Some(capability.levels[1..].to_vec())
        );
        let unknown = entry_for("openai", "https://relay.example.com", "claude-opus-5");
        assert_eq!(request_effort_levels(&unknown), None);
    }
}
