//! Bringing a provider entry still shaped the way the project shipped it up to
//! the preset that replaced that shape (CONFIG-017 residual).
//!
//! Parity target: `internal/contract/config/preset_upgrade.go`. An entry whose
//! catalog, window, default and kind still match a shipped shape is ours to
//! move forward; anything the user curated is theirs, and curation is the one
//! thing an upgrade must never overwrite.
//!
//! The catalogue below is the upgrade's reference copy of the entries it moves
//! onto: only the fields the upgrade reads are carried here. The full curated
//! preset system is a later slice.

use std::collections::BTreeMap;

use reasonix_contract::pricing::amount::currency_symbol;
use reasonix_contract::pricing::rates::{RateCard, current_rate};

use crate::effort::{PROTOCOL_DEEPSEEK, PROTOCOL_OPENAI};
use crate::provider::{Pricing, ProviderEntry, ProviderModelOverride};

// ---------------------------------------------------------------------------
// The legacy catalogs the shapes below shipped with (preset_upgrade.go).
// ---------------------------------------------------------------------------

const LEGACY_KIMI_API_MODELS: &[&str] = &[
    "kimi-k2.7-code",
    "kimi-k2.7-code-highspeed",
    "kimi-k2.6",
    "kimi-k2.5",
];

const LEGACY_GLM_API_MODELS: &[&str] = &[
    "glm-5.2",
    "glm-5.1",
    "glm-5",
    "glm-5-turbo",
    "glm-5v-turbo",
    "glm-4.7",
    "glm-4.7-flash",
    "glm-4.7-flashx",
    "glm-4.6",
    "glm-4.5",
    "glm-4.5-air",
    "glm-4.5-flash",
];

const LEGACY_GLM_CODING_MODELS: &[&str] = &["glm-5.2", "glm-5.1", "glm-5", "glm-4.7"];

const LEGACY_OPENCODE_GO_MODELS: &[&str] = &[
    "glm-5.2",
    "glm-5.1",
    "kimi-k2.7-code",
    "kimi-k2.6",
    "deepseek-v4-pro",
    "deepseek-v4-flash",
    "mimo-v2.5-pro",
    "mimo-v2.5",
];

const LEGACY_MIMO_MODELS: &[&str] = &["mimo-v2.5-pro", "mimo-v2.5"];
const LEGACY_MIMO_VISION: &[&str] = &["mimo-v2.5"];
const LEGACY_MIMO_WINDOW: i64 = 1_048_576;

const LONGCAT_20_MODELS: &[&str] = &["LongCat-2.0"];
const LEGACY_LONGCAT_20_WINDOW: i64 = 131_072;

const OPENAI_WINDOW: i64 = 1_050_000;
const KIND_OPEN_AI: &str = "openai";

// ---------------------------------------------------------------------------
// The catalogs the presets serve today (provider_presets*.go).
// ---------------------------------------------------------------------------

const KIMI_API_MODELS: &[&str] = &[
    "kimi-k3",
    "kimi-k2.7-code",
    "kimi-k2.7-code-highspeed",
    "kimi-k2.6",
    "kimi-k2.5",
];

const GLM_API_MODELS: &[&str] = &[
    "glm-5.3",
    "glm-5.3-flash",
    "glm-5.2",
    "glm-5.1",
    "glm-5",
    "glm-5-turbo",
    "glm-5v-turbo",
    "glm-4.7",
    "glm-4.7-flash",
    "glm-4.7-flashx",
    "glm-4.6",
    "glm-4.5",
    "glm-4.5-air",
    "glm-4.5-flash",
];
const GLM_API_VISION: &[&str] = &["glm-5v-turbo"];

const GLM_CODING_MODELS: &[&str] = &[
    "glm-5.3",
    "glm-5.3-flash",
    "glm-5.2",
    "glm-5.1",
    "glm-5",
    "glm-4.7",
];

const OPENCODE_GO_MODELS: &[&str] = &[
    "glm-5.2",
    "glm-5.1",
    "kimi-k3",
    "kimi-k2.7-code",
    "kimi-k2.6",
    "deepseek-v4-pro",
    "deepseek-v4-flash",
    "mimo-v2.5-pro",
    "mimo-v2.5",
];
const OPENCODE_GO_VISION: &[&str] = &["kimi-k3"];

const MIMO_PAYG_MODELS: &[&str] = &[
    "mimo-v2.6-pro",
    "mimo-v2.6-flash",
    "mimo-v2.6-pro-ultraspeed",
    "mimo-v2.5-pro",
    "mimo-v2.5",
];
const MIMO_MODELS: &[&str] = &[
    "mimo-v2.6-pro",
    "mimo-v2.6-flash",
    "mimo-v2.5-pro",
    "mimo-v2.5",
];
const MIMO_VISION: &[&str] = &["mimo-v2.5"];
const MIMO_CONTEXT_WINDOW: i64 = 1_000_000;

const QWEN_API_MODELS: &[&str] = &[
    "qwen3.7-plus",
    "qwen3.7-max",
    "qwen3.6-plus",
    "qwen3.5-plus",
    "qwen3-max-2026-01-23",
    "qwen3-coder-next",
    "qwen3-coder-plus",
    "glm-5",
    "glm-4.7",
    "kimi-k2.5",
];
const QWEN_API_VISION: &[&str] = &["qwen3.7-plus", "qwen3.6-plus", "qwen3.5-plus", "kimi-k2.5"];

const QWEN_PLAN_MODELS: &[&str] = &[
    "qwen3.7-plus",
    "qwen3.6-plus",
    "kimi-k2.5",
    "glm-5",
    "qwen3.5-plus",
    "qwen3-max-2026-01-23",
    "qwen3-coder-next",
    "qwen3-coder-plus",
    "glm-4.7",
];
const QWEN_PLAN_VISION: &[&str] = &["qwen3.7-plus", "qwen3.6-plus", "qwen3.5-plus", "kimi-k2.5"];

const OPENAI_MODELS: &[&str] = &["gpt-6-sol", "gpt-6-astra", "gpt-6-luna"];

// ---------------------------------------------------------------------------
// Per-model capability copies the preset carries.
// ---------------------------------------------------------------------------

/// The fixed Kimi K3 shape the direct Kimi presets and OpenCode Go carry.
fn kimi_k3_override() -> ProviderModelOverride {
    ProviderModelOverride {
        reasoning_protocol: PROTOCOL_OPENAI.to_owned(),
        supported_efforts: vec!["low".to_owned(), "high".to_owned(), "max".to_owned()],
        default_effort: "max".to_owned(),
        context_window: 1_048_576,
        ..ProviderModelOverride::default()
    }
}

fn opencode_go_overrides() -> BTreeMap<String, ProviderModelOverride> {
    let mut map = BTreeMap::new();
    map.insert(
        "deepseek-v4-flash".to_owned(),
        ProviderModelOverride {
            reasoning_protocol: PROTOCOL_DEEPSEEK.to_owned(),
            supported_efforts: vec!["disabled".to_owned(), "high".to_owned(), "max".to_owned()],
            default_effort: "high".to_owned(),
            ..ProviderModelOverride::default()
        },
    );
    map.insert(
        "deepseek-v4-pro".to_owned(),
        ProviderModelOverride {
            reasoning_protocol: PROTOCOL_DEEPSEEK.to_owned(),
            supported_efforts: vec!["disabled".to_owned(), "high".to_owned(), "max".to_owned()],
            default_effort: "high".to_owned(),
            ..ProviderModelOverride::default()
        },
    );
    for model in ["kimi-k2.6", "kimi-k2.7-code"] {
        map.insert(
            model.to_owned(),
            ProviderModelOverride {
                reasoning_protocol: PROTOCOL_OPENAI.to_owned(),
                supported_efforts: vec!["low".to_owned(), "medium".to_owned(), "high".to_owned()],
                default_effort: "high".to_owned(),
                ..ProviderModelOverride::default()
            },
        );
    }
    map.insert(
        "kimi-k3".to_owned(),
        ProviderModelOverride {
            reasoning_protocol: PROTOCOL_OPENAI.to_owned(),
            supported_efforts: vec!["high".to_owned(), "max".to_owned()],
            default_effort: "max".to_owned(),
            context_window: 1_048_576,
            ..ProviderModelOverride::default()
        },
    );
    map
}

fn qwen_context_overrides() -> BTreeMap<String, ProviderModelOverride> {
    let mut map = BTreeMap::new();
    for (model, window) in [
        ("qwen3-max-2026-01-23", 262_144),
        ("qwen3-coder-next", 262_144),
        ("MiniMax-M2.5", 196_608),
        ("glm-5", 202_752),
        ("glm-4.7", 202_752),
        ("kimi-k2.5", 262_144),
    ] {
        map.insert(
            model.to_owned(),
            ProviderModelOverride {
                context_window: window,
                ..ProviderModelOverride::default()
            },
        );
    }
    map
}

// ---------------------------------------------------------------------------
// Prices: the vendor's current rate, the same rate book the preset constructors
// read (pricing.go officialVendorPrices).
// ---------------------------------------------------------------------------

fn price_from_card(card: &RateCard) -> Pricing {
    Pricing {
        cache_hit: card.cache_hit,
        input: card.input,
        output: card.output,
        currency: currency_symbol(card.currency),
        ..Pricing::default()
    }
}

fn vendor_prices(vendor: &str, currency: &str, models: &[&str]) -> BTreeMap<String, Pricing> {
    let mut prices = BTreeMap::new();
    for model in models {
        let model = model.trim();
        if let Some(card) = current_rate(vendor, model, currency) {
            prices.insert(model.to_owned(), price_from_card(&card));
        }
    }
    prices
}

fn canonical_entry(
    name: &str,
    kind: &str,
    base_url: &str,
    models: &[&str],
    vision: &[&str],
    default: &str,
    context_window: i64,
    overrides: BTreeMap<String, ProviderModelOverride>,
    prices: BTreeMap<String, Pricing>,
) -> ProviderEntry {
    ProviderEntry {
        name: name.to_owned(),
        kind: kind.to_owned(),
        base_url: base_url.to_owned(),
        models: models.iter().map(|model| (*model).to_owned()).collect(),
        vision_models: vision.iter().map(|model| (*model).to_owned()).collect(),
        default: default.to_owned(),
        context_window,
        model_overrides: overrides,
        prices,
        ..ProviderEntry::default()
    }
}

/// The curated entry a shipped shape moves onto, looked up by preset id.
fn curated_canonical(id: &str) -> Option<ProviderEntry> {
    match id {
        "kimi-cn" => Some(canonical_entry(
            "kimi-cn",
            "openai",
            "https://api.moonshot.cn/v1",
            KIMI_API_MODELS,
            KIMI_API_MODELS,
            "kimi-k2.7-code",
            262_144,
            BTreeMap::from([("kimi-k3".to_owned(), kimi_k3_override())]),
            BTreeMap::new(),
        )),
        "kimi-global" => Some(canonical_entry(
            "kimi-global",
            "openai",
            "https://api.moonshot.ai/v1",
            KIMI_API_MODELS,
            KIMI_API_MODELS,
            "kimi-k2.7-code",
            262_144,
            BTreeMap::from([("kimi-k3".to_owned(), kimi_k3_override())]),
            BTreeMap::new(),
        )),
        "glm-cn" => Some(canonical_entry(
            "glm-cn",
            "openai",
            "https://open.bigmodel.cn/api/paas/v4",
            GLM_API_MODELS,
            GLM_API_VISION,
            "glm-5.2",
            1_000_000,
            BTreeMap::new(),
            BTreeMap::new(),
        )),
        "zai-global" => Some(canonical_entry(
            "zai-global",
            "openai",
            "https://api.z.ai/api/paas/v4",
            GLM_API_MODELS,
            GLM_API_VISION,
            "glm-5.2",
            1_000_000,
            BTreeMap::new(),
            BTreeMap::new(),
        )),
        "glm-coding-plan-cn" => Some(canonical_entry(
            "glm-coding-plan-cn",
            "openai",
            "https://open.bigmodel.cn/api/coding/paas/v4",
            GLM_CODING_MODELS,
            &[],
            "glm-5.2",
            1_000_000,
            BTreeMap::new(),
            BTreeMap::new(),
        )),
        "zai-coding-plan-global" => Some(canonical_entry(
            "zai-coding-plan-global",
            "openai",
            "https://api.z.ai/api/coding/paas/v4",
            GLM_CODING_MODELS,
            &[],
            "glm-5.2",
            1_000_000,
            BTreeMap::new(),
            BTreeMap::new(),
        )),
        "opencode-go" => Some(canonical_entry(
            "opencode-go",
            "openai",
            "https://opencode.ai/zen/go/v1",
            OPENCODE_GO_MODELS,
            OPENCODE_GO_VISION,
            "glm-5.2",
            128_000,
            opencode_go_overrides(),
            BTreeMap::new(),
        )),
        "mimo-api" => Some(canonical_entry(
            "mimo-api",
            "openai",
            "https://api.xiaomimimo.com/v1",
            MIMO_PAYG_MODELS,
            MIMO_VISION,
            "mimo-v2.6-pro",
            MIMO_CONTEXT_WINDOW,
            BTreeMap::new(),
            vendor_prices("mimo", "CNY", MIMO_PAYG_MODELS),
        )),
        "mimo-anthropic" => Some(canonical_entry(
            "mimo-anthropic",
            "anthropic",
            "https://api.xiaomimimo.com/anthropic",
            MIMO_PAYG_MODELS,
            MIMO_VISION,
            "mimo-v2.6-pro",
            MIMO_CONTEXT_WINDOW,
            BTreeMap::new(),
            vendor_prices("mimo", "CNY", MIMO_PAYG_MODELS),
        )),
        "mimo-token-plan-cn" => Some(canonical_entry(
            "mimo-token-plan-cn",
            "openai",
            "https://token-plan-cn.xiaomimimo.com/v1",
            MIMO_MODELS,
            MIMO_VISION,
            "mimo-v2.6-pro",
            MIMO_CONTEXT_WINDOW,
            BTreeMap::new(),
            vendor_prices("mimo", "CNY", MIMO_MODELS),
        )),
        "mimo-token-plan-cn-anthropic" => Some(canonical_entry(
            "mimo-token-plan-cn-anthropic",
            "anthropic",
            "https://token-plan-cn.xiaomimimo.com/anthropic",
            MIMO_MODELS,
            MIMO_VISION,
            "mimo-v2.6-pro",
            MIMO_CONTEXT_WINDOW,
            BTreeMap::new(),
            vendor_prices("mimo", "CNY", MIMO_MODELS),
        )),
        "mimo-token-plan-sgp" => Some(canonical_entry(
            "mimo-token-plan-sgp",
            "openai",
            "https://token-plan-sgp.xiaomimimo.com/v1",
            MIMO_MODELS,
            MIMO_VISION,
            "mimo-v2.6-pro",
            MIMO_CONTEXT_WINDOW,
            BTreeMap::new(),
            vendor_prices("mimo", "CNY", MIMO_MODELS),
        )),
        "mimo-token-plan-sgp-anthropic" => Some(canonical_entry(
            "mimo-token-plan-sgp-anthropic",
            "anthropic",
            "https://token-plan-sgp.xiaomimimo.com/anthropic",
            MIMO_MODELS,
            MIMO_VISION,
            "mimo-v2.6-pro",
            MIMO_CONTEXT_WINDOW,
            BTreeMap::new(),
            vendor_prices("mimo", "CNY", MIMO_MODELS),
        )),
        "mimo-token-plan-ams" => Some(canonical_entry(
            "mimo-token-plan-ams",
            "openai",
            "https://token-plan-ams.xiaomimimo.com/v1",
            MIMO_MODELS,
            MIMO_VISION,
            "mimo-v2.6-pro",
            MIMO_CONTEXT_WINDOW,
            BTreeMap::new(),
            vendor_prices("mimo", "CNY", MIMO_MODELS),
        )),
        "mimo-token-plan-ams-anthropic" => Some(canonical_entry(
            "mimo-token-plan-ams-anthropic",
            "anthropic",
            "https://token-plan-ams.xiaomimimo.com/anthropic",
            MIMO_MODELS,
            MIMO_VISION,
            "mimo-v2.6-pro",
            MIMO_CONTEXT_WINDOW,
            BTreeMap::new(),
            vendor_prices("mimo", "CNY", MIMO_MODELS),
        )),
        "longcat-openai" => Some(canonical_entry(
            "longcat-openai",
            "openai",
            "https://api.longcat.chat/openai/v1",
            LONGCAT_20_MODELS,
            &[],
            "LongCat-2.0",
            1_048_576,
            BTreeMap::new(),
            vendor_prices("longcat", "CNY", LONGCAT_20_MODELS),
        )),
        "longcat-anthropic" => Some(canonical_entry(
            "longcat-anthropic",
            "anthropic",
            "https://api.longcat.chat/anthropic",
            LONGCAT_20_MODELS,
            &[],
            "LongCat-2.0",
            1_048_576,
            BTreeMap::new(),
            vendor_prices("longcat", "CNY", LONGCAT_20_MODELS),
        )),
        "qwen-cn" => Some(canonical_entry(
            "qwen-cn",
            "openai",
            "https://dashscope.aliyuncs.com/compatible-mode/v1",
            QWEN_API_MODELS,
            QWEN_API_VISION,
            "qwen3.7-plus",
            1_000_000,
            qwen_context_overrides(),
            BTreeMap::new(),
        )),
        "qwen-global" => Some(canonical_entry(
            "qwen-global",
            "openai",
            "https://dashscope-intl.aliyuncs.com/compatible-mode/v1",
            QWEN_API_MODELS,
            QWEN_API_VISION,
            "qwen3.7-plus",
            1_000_000,
            qwen_context_overrides(),
            BTreeMap::new(),
        )),
        "qwen-coding-plan-cn" => Some(canonical_entry(
            "qwen-coding-plan-cn",
            "openai",
            "https://coding.dashscope.aliyuncs.com/v1",
            QWEN_PLAN_MODELS,
            QWEN_PLAN_VISION,
            "qwen3.7-plus",
            1_000_000,
            qwen_context_overrides(),
            BTreeMap::new(),
        )),
        "qwen-coding-plan-cn-anthropic" => Some(canonical_entry(
            "qwen-coding-plan-cn-anthropic",
            "anthropic",
            "https://coding.dashscope.aliyuncs.com/apps/anthropic",
            QWEN_PLAN_MODELS,
            QWEN_PLAN_VISION,
            "qwen3.7-plus",
            1_000_000,
            qwen_context_overrides(),
            BTreeMap::new(),
        )),
        "qwen-coding-plan-global" => Some(canonical_entry(
            "qwen-coding-plan-global",
            "openai",
            "https://coding-intl.dashscope.aliyuncs.com/v1",
            QWEN_PLAN_MODELS,
            QWEN_PLAN_VISION,
            "qwen3.7-plus",
            1_000_000,
            qwen_context_overrides(),
            BTreeMap::new(),
        )),
        "qwen-coding-plan-global-anthropic" => Some(canonical_entry(
            "qwen-coding-plan-global-anthropic",
            "anthropic",
            "https://coding-intl.dashscope.aliyuncs.com/apps/anthropic",
            QWEN_PLAN_MODELS,
            QWEN_PLAN_VISION,
            "qwen3.7-plus",
            1_000_000,
            qwen_context_overrides(),
            BTreeMap::new(),
        )),
        "openai" => Some(canonical_entry(
            "openai",
            "responses",
            "https://api.openai.com/v1",
            OPENAI_MODELS,
            OPENAI_MODELS,
            "gpt-6-sol",
            OPENAI_WINDOW,
            BTreeMap::new(),
            BTreeMap::new(),
        )),
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// The shipped shapes (preset_upgrade.go shippedPresets).
// ---------------------------------------------------------------------------

/// A shape this project once shipped. An entry matching one is ours to bring
/// forward; anything else its user curated, and curation is the one thing an
/// upgrade must never overwrite.
struct ShippedPreset {
    /// The preset this shape became.
    preset_id: &'static str,
    /// The list the shape shipped with. Unused when `current_models` is set.
    models: &'static [&'static str],
    /// The shape shipped the list the preset still has; what moved was another
    /// field, and the untouched list still identifies the entry.
    current_models: bool,
    /// Window that identifies the shape; `None` does not check one. Zero is a
    /// value one shape shipped, so only a pointer tells "not checked" from
    /// "checked against nothing set".
    window: Option<i64>,
    /// Default that has to match too; empty does not check it.
    default: &'static str,
    /// Wire the shape shipped on; empty identifies on the preset's own.
    kind: &'static str,
    /// Vision list the shape shipped. `None` is "never said".
    vision: Option<&'static [&'static str]>,
    /// Admit an entry written before presets carried an id, matched on its name.
    by_name: bool,
}

impl ShippedPreset {
    const fn new(
        preset_id: &'static str,
        models: &'static [&'static str],
        current_models: bool,
        window: Option<i64>,
        default: &'static str,
        kind: &'static str,
        vision: Option<&'static [&'static str]>,
        by_name: bool,
    ) -> Self {
        Self {
            preset_id,
            models,
            current_models,
            window,
            default,
            kind,
            vision,
            by_name,
        }
    }
}

/// Every shape a curated preset has had. Adding one is how a preset change
/// reaches the installs that already have the old shape.
const SHIPPED_PRESETS: &[ShippedPreset] = &[
    ShippedPreset::new(
        "kimi-cn",
        &LEGACY_KIMI_API_MODELS,
        false,
        None,
        "",
        "",
        Some(&LEGACY_KIMI_API_MODELS),
        true,
    ),
    ShippedPreset::new(
        "kimi-global",
        &LEGACY_KIMI_API_MODELS,
        false,
        None,
        "",
        "",
        Some(&LEGACY_KIMI_API_MODELS),
        true,
    ),
    ShippedPreset::new(
        "glm-cn",
        &LEGACY_GLM_API_MODELS,
        false,
        None,
        "",
        "",
        None,
        true,
    ),
    ShippedPreset::new(
        "zai-global",
        &LEGACY_GLM_API_MODELS,
        false,
        None,
        "",
        "",
        None,
        true,
    ),
    ShippedPreset::new(
        "glm-coding-plan-cn",
        &LEGACY_GLM_CODING_MODELS,
        false,
        None,
        "",
        "",
        None,
        true,
    ),
    ShippedPreset::new(
        "zai-coding-plan-global",
        &LEGACY_GLM_CODING_MODELS,
        false,
        None,
        "",
        "",
        None,
        true,
    ),
    ShippedPreset::new(
        "opencode-go",
        &LEGACY_OPENCODE_GO_MODELS,
        false,
        None,
        "",
        "",
        None,
        true,
    ),
    ShippedPreset::new(
        "mimo-api",
        &LEGACY_MIMO_MODELS,
        false,
        Some(LEGACY_MIMO_WINDOW),
        LEGACY_MIMO_MODELS[0],
        "",
        Some(&LEGACY_MIMO_VISION),
        false,
    ),
    ShippedPreset::new(
        "mimo-anthropic",
        &LEGACY_MIMO_MODELS,
        false,
        Some(LEGACY_MIMO_WINDOW),
        LEGACY_MIMO_MODELS[0],
        "",
        Some(&LEGACY_MIMO_VISION),
        false,
    ),
    ShippedPreset::new(
        "mimo-token-plan-cn",
        &LEGACY_MIMO_MODELS,
        false,
        Some(LEGACY_MIMO_WINDOW),
        LEGACY_MIMO_MODELS[0],
        "",
        Some(&LEGACY_MIMO_VISION),
        false,
    ),
    ShippedPreset::new(
        "mimo-token-plan-cn-anthropic",
        &LEGACY_MIMO_MODELS,
        false,
        Some(LEGACY_MIMO_WINDOW),
        LEGACY_MIMO_MODELS[0],
        "",
        Some(&LEGACY_MIMO_VISION),
        false,
    ),
    ShippedPreset::new(
        "mimo-token-plan-sgp",
        &LEGACY_MIMO_MODELS,
        false,
        Some(LEGACY_MIMO_WINDOW),
        LEGACY_MIMO_MODELS[0],
        "",
        Some(&LEGACY_MIMO_VISION),
        false,
    ),
    ShippedPreset::new(
        "mimo-token-plan-sgp-anthropic",
        &LEGACY_MIMO_MODELS,
        false,
        Some(LEGACY_MIMO_WINDOW),
        LEGACY_MIMO_MODELS[0],
        "",
        Some(&LEGACY_MIMO_VISION),
        false,
    ),
    ShippedPreset::new(
        "mimo-token-plan-ams",
        &LEGACY_MIMO_MODELS,
        false,
        Some(LEGACY_MIMO_WINDOW),
        LEGACY_MIMO_MODELS[0],
        "",
        Some(&LEGACY_MIMO_VISION),
        false,
    ),
    ShippedPreset::new(
        "mimo-token-plan-ams-anthropic",
        &LEGACY_MIMO_MODELS,
        false,
        Some(LEGACY_MIMO_WINDOW),
        LEGACY_MIMO_MODELS[0],
        "",
        Some(&LEGACY_MIMO_VISION),
        false,
    ),
    ShippedPreset::new(
        "longcat-openai",
        &LONGCAT_20_MODELS,
        false,
        Some(LEGACY_LONGCAT_20_WINDOW),
        LONGCAT_20_MODELS[0],
        "",
        None,
        false,
    ),
    ShippedPreset::new(
        "longcat-anthropic",
        &LONGCAT_20_MODELS,
        false,
        Some(LEGACY_LONGCAT_20_WINDOW),
        LONGCAT_20_MODELS[0],
        "",
        None,
        false,
    ),
    ShippedPreset::new("qwen-cn", &[], true, Some(0), "", "", None, true),
    ShippedPreset::new("qwen-global", &[], true, Some(0), "", "", None, true),
    ShippedPreset::new(
        "qwen-coding-plan-cn",
        &[],
        true,
        Some(0),
        "",
        "",
        None,
        true,
    ),
    ShippedPreset::new(
        "qwen-coding-plan-cn-anthropic",
        &[],
        true,
        Some(0),
        "",
        "",
        None,
        true,
    ),
    ShippedPreset::new(
        "qwen-coding-plan-global",
        &[],
        true,
        Some(0),
        "",
        "",
        None,
        true,
    ),
    ShippedPreset::new(
        "qwen-coding-plan-global-anthropic",
        &[],
        true,
        Some(0),
        "",
        "",
        None,
        true,
    ),
    ShippedPreset::new(
        "openai",
        &[],
        true,
        Some(OPENAI_WINDOW),
        "gpt-6-sol",
        KIND_OPEN_AI,
        None,
        false,
    ),
];

// ---------------------------------------------------------------------------
// Matching.
// ---------------------------------------------------------------------------

fn string_slices_equal(a: &[String], b: &[&str]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(left, right)| left == right)
}

/// Trim space and a trailing slash, the address comparison the migration uses
/// (load.go normalizedBaseURLForMigration).
fn normalized_base_url(raw: &str) -> String {
    raw.trim().trim_end_matches('/').to_owned()
}

impl ShippedPreset {
    /// Whether the entry is this shape's own: its preset id, else — for the
    /// presets that admit it — its name, from before entries carried an id.
    fn identifies(&self, entry: &ProviderEntry) -> bool {
        let preset_id = entry.preset_id.trim();
        if !preset_id.is_empty() {
            return preset_id == self.preset_id;
        }
        self.by_name && entry.name.trim() == self.preset_id
    }

    /// Whether the entry is still the shape this preset shipped, returning the
    /// preset it would be brought up to.
    fn matches(&self, entry: &ProviderEntry, canonical: &ProviderEntry) -> bool {
        if !self.identifies(entry) {
            return false;
        }
        let models: Vec<&str> = if self.current_models {
            // The shape shipped the list the preset still has; what moved was
            // another field, and the untouched list identifies it all the same.
            canonical.models.iter().map(String::as_str).collect()
        } else {
            self.models.to_vec()
        };
        let kind = if self.kind.is_empty() {
            canonical.kind.as_str()
        } else {
            self.kind
        };
        // A single model in `model` rather than `models` is a shape nothing
        // here shipped, and replacing its catalog would answer a narrowing
        // with a list.
        if !kind.eq_ignore_ascii_case(entry.kind.trim()) {
            return false;
        }
        if normalized_base_url(&entry.base_url) != normalized_base_url(&canonical.base_url) {
            return false;
        }
        if !string_slices_equal(&entry.models, &models) {
            return false;
        }
        if !entry.model.trim().is_empty() {
            return false;
        }
        if let Some(window) = self.window {
            if entry.context_window != window {
                return false;
            }
        }
        if !self.default.is_empty() && entry.default != self.default {
            return false;
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry_with(id: &str, mutate: impl FnOnce(&mut ProviderEntry)) -> ProviderEntry {
        let mut entry = curated_canonical(id).expect("canonical preset");
        mutate(&mut entry);
        entry
    }

    #[test]
    fn the_catalogue_covers_every_shipped_shape() {
        for shape in SHIPPED_PRESETS {
            assert!(
                curated_canonical(shape.preset_id).is_some(),
                "shipped shape {} has no canonical preset",
                shape.preset_id
            );
        }
        assert_eq!(SHIPPED_PRESETS.len(), 24);
    }

    #[test]
    fn identifies_by_preset_id_or_by_name_for_the_admitted_presets() {
        let shape = SHIPPED_PRESETS
            .iter()
            .find(|shape| shape.preset_id == "kimi-cn")
            .expect("kimi-cn shape");
        let mut entry = entry_with("kimi-cn", |entry| {
            entry.preset_id = "kimi-cn".to_owned();
        });
        assert!(shape.identifies(&entry));

        entry.preset_id.clear();
        entry.name = "my-kimi".to_owned();
        assert!(!shape.identifies(&entry));
        entry.name = "kimi-cn".to_owned();
        assert!(shape.identifies(&entry));

        // The mimo shapes never admitted a name match.
        let mimo = SHIPPED_PRESETS
            .iter()
            .find(|shape| shape.preset_id == "mimo-api")
            .expect("mimo-api shape");
        let mut mimo_entry = entry_with("mimo-api", |entry| entry.preset_id.clear());
        assert!(!mimo.identifies(&mimo_entry));
        mimo_entry.name = "mimo-api".to_owned();
        assert!(!mimo.identifies(&mimo_entry));
    }

    #[test]
    fn a_shipped_shape_still_on_the_preset_address_matches() {
        let shape = SHIPPED_PRESETS
            .iter()
            .find(|shape| shape.preset_id == "glm-cn")
            .expect("glm-cn shape");
        let canonical = curated_canonical("glm-cn").expect("glm-cn canonical");
        let legacy = entry_with("glm-cn", |entry| {
            entry.models = LEGACY_GLM_API_MODELS
                .iter()
                .map(|model| (*model).to_owned())
                .collect();
            entry.preset_id = "glm-cn".to_owned();
        });
        assert!(shape.matches(&legacy, &canonical));
    }

    #[test]
    fn a_curated_entry_on_any_one_field_does_not_match() {
        let shape = SHIPPED_PRESETS
            .iter()
            .find(|shape| shape.preset_id == "glm-cn")
            .expect("glm-cn shape");
        let canonical = curated_canonical("glm-cn").expect("glm-cn canonical");
        let legacy = || {
            entry_with("glm-cn", |entry| {
                entry.models = LEGACY_GLM_API_MODELS
                    .iter()
                    .map(|model| (*model).to_owned())
                    .collect();
                entry.preset_id = "glm-cn".to_owned();
            })
        };

        let mut endpoint = legacy();
        endpoint.base_url = "https://relay.example.com/v1".to_owned();
        assert!(!shape.matches(&endpoint, &canonical));

        let mut catalog = legacy();
        catalog.models.push("private-glm".to_owned());
        assert!(!shape.matches(&catalog, &canonical));

        let mut dialect = legacy();
        dialect.kind = "anthropic".to_owned();
        assert!(!shape.matches(&dialect, &canonical));

        let mut single = legacy();
        single.model = "glm-5.2".to_owned();
        assert!(!shape.matches(&single, &canonical));
    }

    #[test]
    fn the_openai_shape_identifies_on_the_chat_completions_wire() {
        let shape = SHIPPED_PRESETS
            .iter()
            .find(|shape| shape.preset_id == "openai")
            .expect("openai shape");
        let canonical = curated_canonical("openai").expect("openai canonical");
        let mut chat = curated_canonical("openai").expect("openai canonical");
        chat.preset_id = "openai".to_owned();
        chat.kind = KIND_OPEN_AI.to_owned();
        assert!(shape.matches(&chat, &canonical));

        let mut responses = curated_canonical("openai").expect("openai canonical");
        responses.preset_id = "openai".to_owned();
        responses.kind = "responses".to_owned();
        assert!(!shape.matches(&responses, &canonical));
    }
}
