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

use crate::effort::{PROTOCOL_DEEPSEEK, PROTOCOL_OPENAI, normalized_effort_levels};
use crate::model::Config;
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

#[allow(clippy::too_many_arguments)]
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

/// Where a curated preset's per-model overrides come from.
enum Overrides {
    Empty,
    KimiK3,
    OpenCodeGo,
    QwenContext,
}

/// Where a curated preset's priced models come from: the vendor rate book's
/// vendor, currency, and the model list billed against it.
enum Prices {
    Empty,
    Vendor(&'static str, &'static str, &'static [&'static str]),
}

/// One curated preset's canonical state, in the order [`canonical_entry`]
/// receives it.
struct CanonicalPreset {
    id: &'static str,
    kind: &'static str,
    base_url: &'static str,
    models: &'static [&'static str],
    vision: &'static [&'static str],
    default_model: &'static str,
    context_window: i64,
    overrides: Overrides,
    prices: Prices,
}

/// The curated catalogue, one row per shipped preset id. An upgrade moves an
/// entry onto the row its id names.
const CANONICAL_PRESETS: &[CanonicalPreset] = &[
    CanonicalPreset {
        id: "kimi-cn",
        kind: "openai",
        base_url: "https://api.moonshot.cn/v1",
        models: KIMI_API_MODELS,
        vision: KIMI_API_MODELS,
        default_model: "kimi-k2.7-code",
        context_window: 262_144,
        overrides: Overrides::KimiK3,
        prices: Prices::Empty,
    },
    CanonicalPreset {
        id: "kimi-global",
        kind: "openai",
        base_url: "https://api.moonshot.ai/v1",
        models: KIMI_API_MODELS,
        vision: KIMI_API_MODELS,
        default_model: "kimi-k2.7-code",
        context_window: 262_144,
        overrides: Overrides::KimiK3,
        prices: Prices::Empty,
    },
    CanonicalPreset {
        id: "glm-cn",
        kind: "openai",
        base_url: "https://open.bigmodel.cn/api/paas/v4",
        models: GLM_API_MODELS,
        vision: GLM_API_VISION,
        default_model: "glm-5.2",
        context_window: 1_000_000,
        overrides: Overrides::Empty,
        prices: Prices::Empty,
    },
    CanonicalPreset {
        id: "zai-global",
        kind: "openai",
        base_url: "https://api.z.ai/api/paas/v4",
        models: GLM_API_MODELS,
        vision: GLM_API_VISION,
        default_model: "glm-5.2",
        context_window: 1_000_000,
        overrides: Overrides::Empty,
        prices: Prices::Empty,
    },
    CanonicalPreset {
        id: "glm-coding-plan-cn",
        kind: "openai",
        base_url: "https://open.bigmodel.cn/api/coding/paas/v4",
        models: GLM_CODING_MODELS,
        vision: &[],
        default_model: "glm-5.2",
        context_window: 1_000_000,
        overrides: Overrides::Empty,
        prices: Prices::Empty,
    },
    CanonicalPreset {
        id: "zai-coding-plan-global",
        kind: "openai",
        base_url: "https://api.z.ai/api/coding/paas/v4",
        models: GLM_CODING_MODELS,
        vision: &[],
        default_model: "glm-5.2",
        context_window: 1_000_000,
        overrides: Overrides::Empty,
        prices: Prices::Empty,
    },
    CanonicalPreset {
        id: "opencode-go",
        kind: "openai",
        base_url: "https://opencode.ai/zen/go/v1",
        models: OPENCODE_GO_MODELS,
        vision: OPENCODE_GO_VISION,
        default_model: "glm-5.2",
        context_window: 128_000,
        overrides: Overrides::OpenCodeGo,
        prices: Prices::Empty,
    },
    CanonicalPreset {
        id: "mimo-api",
        kind: "openai",
        base_url: "https://api.xiaomimimo.com/v1",
        models: MIMO_PAYG_MODELS,
        vision: MIMO_VISION,
        default_model: "mimo-v2.6-pro",
        context_window: MIMO_CONTEXT_WINDOW,
        overrides: Overrides::Empty,
        prices: Prices::Vendor("mimo", "CNY", MIMO_PAYG_MODELS),
    },
    CanonicalPreset {
        id: "mimo-anthropic",
        kind: "anthropic",
        base_url: "https://api.xiaomimimo.com/anthropic",
        models: MIMO_PAYG_MODELS,
        vision: MIMO_VISION,
        default_model: "mimo-v2.6-pro",
        context_window: MIMO_CONTEXT_WINDOW,
        overrides: Overrides::Empty,
        prices: Prices::Vendor("mimo", "CNY", MIMO_PAYG_MODELS),
    },
    CanonicalPreset {
        id: "mimo-token-plan-cn",
        kind: "openai",
        base_url: "https://token-plan-cn.xiaomimimo.com/v1",
        models: MIMO_MODELS,
        vision: MIMO_VISION,
        default_model: "mimo-v2.6-pro",
        context_window: MIMO_CONTEXT_WINDOW,
        overrides: Overrides::Empty,
        prices: Prices::Vendor("mimo", "CNY", MIMO_MODELS),
    },
    CanonicalPreset {
        id: "mimo-token-plan-cn-anthropic",
        kind: "anthropic",
        base_url: "https://token-plan-cn.xiaomimimo.com/anthropic",
        models: MIMO_MODELS,
        vision: MIMO_VISION,
        default_model: "mimo-v2.6-pro",
        context_window: MIMO_CONTEXT_WINDOW,
        overrides: Overrides::Empty,
        prices: Prices::Vendor("mimo", "CNY", MIMO_MODELS),
    },
    CanonicalPreset {
        id: "mimo-token-plan-sgp",
        kind: "openai",
        base_url: "https://token-plan-sgp.xiaomimimo.com/v1",
        models: MIMO_MODELS,
        vision: MIMO_VISION,
        default_model: "mimo-v2.6-pro",
        context_window: MIMO_CONTEXT_WINDOW,
        overrides: Overrides::Empty,
        prices: Prices::Vendor("mimo", "CNY", MIMO_MODELS),
    },
    CanonicalPreset {
        id: "mimo-token-plan-sgp-anthropic",
        kind: "anthropic",
        base_url: "https://token-plan-sgp.xiaomimimo.com/anthropic",
        models: MIMO_MODELS,
        vision: MIMO_VISION,
        default_model: "mimo-v2.6-pro",
        context_window: MIMO_CONTEXT_WINDOW,
        overrides: Overrides::Empty,
        prices: Prices::Vendor("mimo", "CNY", MIMO_MODELS),
    },
    CanonicalPreset {
        id: "mimo-token-plan-ams",
        kind: "openai",
        base_url: "https://token-plan-ams.xiaomimimo.com/v1",
        models: MIMO_MODELS,
        vision: MIMO_VISION,
        default_model: "mimo-v2.6-pro",
        context_window: MIMO_CONTEXT_WINDOW,
        overrides: Overrides::Empty,
        prices: Prices::Vendor("mimo", "CNY", MIMO_MODELS),
    },
    CanonicalPreset {
        id: "mimo-token-plan-ams-anthropic",
        kind: "anthropic",
        base_url: "https://token-plan-ams.xiaomimimo.com/anthropic",
        models: MIMO_MODELS,
        vision: MIMO_VISION,
        default_model: "mimo-v2.6-pro",
        context_window: MIMO_CONTEXT_WINDOW,
        overrides: Overrides::Empty,
        prices: Prices::Vendor("mimo", "CNY", MIMO_MODELS),
    },
    CanonicalPreset {
        id: "longcat-openai",
        kind: "openai",
        base_url: "https://api.longcat.chat/openai/v1",
        models: LONGCAT_20_MODELS,
        vision: &[],
        default_model: "LongCat-2.0",
        context_window: 1_048_576,
        overrides: Overrides::Empty,
        prices: Prices::Vendor("longcat", "CNY", LONGCAT_20_MODELS),
    },
    CanonicalPreset {
        id: "longcat-anthropic",
        kind: "anthropic",
        base_url: "https://api.longcat.chat/anthropic",
        models: LONGCAT_20_MODELS,
        vision: &[],
        default_model: "LongCat-2.0",
        context_window: 1_048_576,
        overrides: Overrides::Empty,
        prices: Prices::Vendor("longcat", "CNY", LONGCAT_20_MODELS),
    },
    CanonicalPreset {
        id: "qwen-cn",
        kind: "openai",
        base_url: "https://dashscope.aliyuncs.com/compatible-mode/v1",
        models: QWEN_API_MODELS,
        vision: QWEN_API_VISION,
        default_model: "qwen3.7-plus",
        context_window: 1_000_000,
        overrides: Overrides::QwenContext,
        prices: Prices::Empty,
    },
    CanonicalPreset {
        id: "qwen-global",
        kind: "openai",
        base_url: "https://dashscope-intl.aliyuncs.com/compatible-mode/v1",
        models: QWEN_API_MODELS,
        vision: QWEN_API_VISION,
        default_model: "qwen3.7-plus",
        context_window: 1_000_000,
        overrides: Overrides::QwenContext,
        prices: Prices::Empty,
    },
    CanonicalPreset {
        id: "qwen-coding-plan-cn",
        kind: "openai",
        base_url: "https://coding.dashscope.aliyuncs.com/v1",
        models: QWEN_PLAN_MODELS,
        vision: QWEN_PLAN_VISION,
        default_model: "qwen3.7-plus",
        context_window: 1_000_000,
        overrides: Overrides::QwenContext,
        prices: Prices::Empty,
    },
    CanonicalPreset {
        id: "qwen-coding-plan-cn-anthropic",
        kind: "anthropic",
        base_url: "https://coding.dashscope.aliyuncs.com/apps/anthropic",
        models: QWEN_PLAN_MODELS,
        vision: QWEN_PLAN_VISION,
        default_model: "qwen3.7-plus",
        context_window: 1_000_000,
        overrides: Overrides::QwenContext,
        prices: Prices::Empty,
    },
    CanonicalPreset {
        id: "qwen-coding-plan-global",
        kind: "openai",
        base_url: "https://coding-intl.dashscope.aliyuncs.com/v1",
        models: QWEN_PLAN_MODELS,
        vision: QWEN_PLAN_VISION,
        default_model: "qwen3.7-plus",
        context_window: 1_000_000,
        overrides: Overrides::QwenContext,
        prices: Prices::Empty,
    },
    CanonicalPreset {
        id: "qwen-coding-plan-global-anthropic",
        kind: "anthropic",
        base_url: "https://coding-intl.dashscope.aliyuncs.com/apps/anthropic",
        models: QWEN_PLAN_MODELS,
        vision: QWEN_PLAN_VISION,
        default_model: "qwen3.7-plus",
        context_window: 1_000_000,
        overrides: Overrides::QwenContext,
        prices: Prices::Empty,
    },
    CanonicalPreset {
        id: "openai",
        kind: "responses",
        base_url: "https://api.openai.com/v1",
        models: OPENAI_MODELS,
        vision: OPENAI_MODELS,
        default_model: "gpt-6-sol",
        context_window: OPENAI_WINDOW,
        overrides: Overrides::Empty,
        prices: Prices::Empty,
    },
];

/// The curated entry a shipped shape moves onto, looked up by preset id.
pub(crate) fn curated_canonical(id: &str) -> Option<ProviderEntry> {
    let preset = CANONICAL_PRESETS.iter().find(|row| row.id == id)?;
    Some(canonical_entry(
        preset.id,
        preset.kind,
        preset.base_url,
        preset.models,
        preset.vision,
        preset.default_model,
        preset.context_window,
        preset_overrides(&preset.overrides),
        preset_prices(&preset.prices),
    ))
}

fn preset_overrides(source: &Overrides) -> BTreeMap<String, ProviderModelOverride> {
    match source {
        Overrides::Empty => BTreeMap::new(),
        Overrides::KimiK3 => BTreeMap::from([("kimi-k3".to_owned(), kimi_k3_override())]),
        Overrides::OpenCodeGo => opencode_go_overrides(),
        Overrides::QwenContext => qwen_context_overrides(),
    }
}

fn preset_prices(source: &Prices) -> BTreeMap<String, Pricing> {
    match source {
        Prices::Empty => BTreeMap::new(),
        Prices::Vendor(vendor, currency, models) => vendor_prices(vendor, currency, models),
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
    #[allow(clippy::too_many_arguments)]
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
        LEGACY_KIMI_API_MODELS,
        false,
        None,
        "",
        "",
        Some(LEGACY_KIMI_API_MODELS),
        true,
    ),
    ShippedPreset::new(
        "kimi-global",
        LEGACY_KIMI_API_MODELS,
        false,
        None,
        "",
        "",
        Some(LEGACY_KIMI_API_MODELS),
        true,
    ),
    ShippedPreset::new(
        "glm-cn",
        LEGACY_GLM_API_MODELS,
        false,
        None,
        "",
        "",
        None,
        true,
    ),
    ShippedPreset::new(
        "zai-global",
        LEGACY_GLM_API_MODELS,
        false,
        None,
        "",
        "",
        None,
        true,
    ),
    ShippedPreset::new(
        "glm-coding-plan-cn",
        LEGACY_GLM_CODING_MODELS,
        false,
        None,
        "",
        "",
        None,
        true,
    ),
    ShippedPreset::new(
        "zai-coding-plan-global",
        LEGACY_GLM_CODING_MODELS,
        false,
        None,
        "",
        "",
        None,
        true,
    ),
    ShippedPreset::new(
        "opencode-go",
        LEGACY_OPENCODE_GO_MODELS,
        false,
        None,
        "",
        "",
        None,
        true,
    ),
    ShippedPreset::new(
        "mimo-api",
        LEGACY_MIMO_MODELS,
        false,
        Some(LEGACY_MIMO_WINDOW),
        LEGACY_MIMO_MODELS[0],
        "",
        Some(LEGACY_MIMO_VISION),
        false,
    ),
    ShippedPreset::new(
        "mimo-anthropic",
        LEGACY_MIMO_MODELS,
        false,
        Some(LEGACY_MIMO_WINDOW),
        LEGACY_MIMO_MODELS[0],
        "",
        Some(LEGACY_MIMO_VISION),
        false,
    ),
    ShippedPreset::new(
        "mimo-token-plan-cn",
        LEGACY_MIMO_MODELS,
        false,
        Some(LEGACY_MIMO_WINDOW),
        LEGACY_MIMO_MODELS[0],
        "",
        Some(LEGACY_MIMO_VISION),
        false,
    ),
    ShippedPreset::new(
        "mimo-token-plan-cn-anthropic",
        LEGACY_MIMO_MODELS,
        false,
        Some(LEGACY_MIMO_WINDOW),
        LEGACY_MIMO_MODELS[0],
        "",
        Some(LEGACY_MIMO_VISION),
        false,
    ),
    ShippedPreset::new(
        "mimo-token-plan-sgp",
        LEGACY_MIMO_MODELS,
        false,
        Some(LEGACY_MIMO_WINDOW),
        LEGACY_MIMO_MODELS[0],
        "",
        Some(LEGACY_MIMO_VISION),
        false,
    ),
    ShippedPreset::new(
        "mimo-token-plan-sgp-anthropic",
        LEGACY_MIMO_MODELS,
        false,
        Some(LEGACY_MIMO_WINDOW),
        LEGACY_MIMO_MODELS[0],
        "",
        Some(LEGACY_MIMO_VISION),
        false,
    ),
    ShippedPreset::new(
        "mimo-token-plan-ams",
        LEGACY_MIMO_MODELS,
        false,
        Some(LEGACY_MIMO_WINDOW),
        LEGACY_MIMO_MODELS[0],
        "",
        Some(LEGACY_MIMO_VISION),
        false,
    ),
    ShippedPreset::new(
        "mimo-token-plan-ams-anthropic",
        LEGACY_MIMO_MODELS,
        false,
        Some(LEGACY_MIMO_WINDOW),
        LEGACY_MIMO_MODELS[0],
        "",
        Some(LEGACY_MIMO_VISION),
        false,
    ),
    ShippedPreset::new(
        "longcat-openai",
        LONGCAT_20_MODELS,
        false,
        Some(LEGACY_LONGCAT_20_WINDOW),
        LONGCAT_20_MODELS[0],
        "",
        None,
        false,
    ),
    ShippedPreset::new(
        "longcat-anthropic",
        LONGCAT_20_MODELS,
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
        if let Some(window) = self.window
            && entry.context_window != window
        {
            return false;
        }
        if !self.default.is_empty() && entry.default != self.default {
            return false;
        }
        true
    }

    /// Move one entry onto the preset. The catalog is replaced — the guard
    /// established the entry still lists what we put there — while the
    /// per-model settings are only filled where they are missing, never over
    /// a value somebody chose.
    fn upgrade(&self, entry: &mut ProviderEntry, canonical: &ProviderEntry) -> bool {
        let added = added_models(&entry.models, &canonical.models);
        let mut changed = false;
        if !self.kind.is_empty()
            && !entry
                .kind
                .trim()
                .eq_ignore_ascii_case(canonical.kind.trim())
        {
            entry.kind = canonical.kind.clone();
            changed = true;
        }
        if entry.models != canonical.models {
            entry.models = canonical.models.clone();
            changed = true;
        }
        // Only a shape that named its window moves one. Where the window was
        // not part of what identified the shape, the number on the entry is the
        // user's: they narrowed a context on purpose and an upgrade may not
        // widen it back.
        if self.window.is_some()
            && canonical.context_window > 0
            && entry.context_window != canonical.context_window
        {
            entry.context_window = canonical.context_window;
            changed = true;
        }
        // The guard held the shipped default, so it moves with the shape; any
        // other default is a choice and stays while its model is still listed.
        let shipped_default = !self.default.is_empty() && entry.default == self.default;
        if !canonical.default.is_empty()
            && entry.default != canonical.default
            && (shipped_default || !entry.has_model(&entry.default))
        {
            entry.default = canonical.default.clone();
            changed = true;
        }
        // Only the models this upgrade adds are marked image-taking, and only
        // where the preset says they are. vision_models narrows; widening it
        // to the preset's whole list would send images to models nobody
        // ticked.
        if let Some(vision) = self.upgraded_vision_models(entry, canonical, &added) {
            entry.vision_models = vision;
            changed = true;
        }
        if merge_missing_model_overrides(entry, &canonical.model_overrides) {
            changed = true;
        }
        if merge_missing_prices(entry, &canonical.prices, &added) {
            changed = true;
        }
        changed
    }

    /// Mark the added models the preset calls image-taking, ordering the
    /// result the way the preset states it so a second pass reads the same as
    /// the first. Anything the user added that the preset does not know keeps
    /// its place after them. An upgrade that adds nothing leaves the list
    /// exactly as it was, reordering included.
    fn upgraded_vision_models(
        &self,
        entry: &ProviderEntry,
        canonical: &ProviderEntry,
        added: &[String],
    ) -> Option<Vec<String>> {
        // A missing list is "never said" and ours to fill; the list we shipped
        // is ours to move. Anything else they chose — an explicitly empty list
        // most of all, which says no model here reads images and must survive —
        // stays. The Rust schema flattens a missing list and an explicit empty
        // list into one Vec; the explicit-empty distinction is a known schema
        // gap the edit-load surface will have to restore.
        if !entry.vision_models.is_empty()
            && !(self
                .vision
                .is_some_and(|shape| string_slices_equal(&entry.vision_models, shape)))
        {
            return None;
        }
        let mut marks = false;
        for model in added {
            if canonical.vision_models.contains(model) && !has_vision_model(entry, model) {
                marks = true;
            }
        }
        if !marks {
            return None;
        }
        let mut out: Vec<String> = Vec::new();
        for model in &canonical.vision_models {
            if has_vision_model(entry, model) || added.contains(model) {
                out.push(model.clone());
            }
        }
        for model in &entry.vision_models {
            if !out.contains(model) {
                out.push(model.clone());
            }
        }
        Some(out)
    }
}

/// Whether `model` reads images, case-insensitively on the trimmed ids
/// (vision.go HasVisionModel).
fn has_vision_model(entry: &ProviderEntry, model: &str) -> bool {
    let model = model.trim();
    if model.is_empty() {
        return false;
    }
    entry
        .vision_models
        .iter()
        .any(|candidate| candidate.trim().eq_ignore_ascii_case(model))
}

/// What the preset lists and the entry did not.
fn added_models(before: &[String], after: &[String]) -> Vec<String> {
    after
        .iter()
        .filter(|model| !before.contains(model))
        .cloned()
        .collect()
}

/// Price the models an upgrade adds, only where the entry holds no price for
/// them. A rate somebody wrote down is theirs to keep.
fn merge_missing_prices(
    entry: &mut ProviderEntry,
    defaults: &BTreeMap<String, Pricing>,
    added: &[String],
) -> bool {
    let mut changed = false;
    for model in added {
        let Some(fallback) = defaults.get(model) else {
            continue;
        };
        if entry.prices.contains_key(model) {
            continue;
        }
        entry.prices.insert(model.clone(), fallback.clone());
        changed = true;
    }
    changed
}

/// Fill in what the preset states and the entry does not — field by field,
/// never over a value already set. An override is where a user says what a
/// model may do, and an upgrade that overwrote one would answer a deliberate
/// narrowing by widening it straight back.
fn merge_missing_model_overrides(
    entry: &mut ProviderEntry,
    defaults: &BTreeMap<String, ProviderModelOverride>,
) -> bool {
    if defaults.is_empty() {
        return false;
    }
    let mut changed = false;
    for (key, fallback) in defaults {
        // Matched case-insensitively against what is already there: a model id
        // spelled differently would otherwise get a second key, and then the
        // model has two answers and no rule for which one wins.
        let target = entry
            .model_overrides
            .keys()
            .find(|existing| existing.trim().eq_ignore_ascii_case(key.as_str()))
            .cloned()
            .unwrap_or_else(|| key.clone());
        let mut override_ = entry
            .model_overrides
            .get(&target)
            .cloned()
            .unwrap_or_default();
        let mut touched = false;
        if override_.reasoning_protocol.trim().is_empty()
            && !fallback.reasoning_protocol.trim().is_empty()
        {
            override_.reasoning_protocol = fallback.reasoning_protocol.clone();
            touched = true;
        }
        if override_.supported_efforts.is_empty() && !fallback.supported_efforts.is_empty() {
            override_.supported_efforts = fallback.supported_efforts.clone();
            touched = true;
        }
        if override_.default_effort.trim().is_empty()
            && !fallback.default_effort.trim().is_empty()
            && normalized_effort_levels(&override_.supported_efforts)
                .contains(&fallback.default_effort)
        {
            override_.default_effort = fallback.default_effort.clone();
            touched = true;
        }
        if override_.context_window <= 0 && fallback.context_window > 0 {
            override_.context_window = fallback.context_window;
            touched = true;
        }
        if override_.max_output_tokens == 0 && fallback.max_output_tokens != 0 {
            override_.max_output_tokens = fallback.max_output_tokens;
            touched = true;
        }
        if override_.vision.is_none() && fallback.vision.is_some() {
            override_.vision = fallback.vision;
            touched = true;
        }
        if !touched {
            continue;
        }
        entry.model_overrides.insert(target, override_);
        changed = true;
    }
    changed
}

/// Bring every provider entry still shaped as a shipped preset forward onto
/// the preset that replaced it. Returns whether any entry changed, so a
/// load-for-edit can persist while a plain load only holds the change in
/// memory.
///
/// This is the preset residual of the startup upgrade chain. The Rust
/// edit-load path that should call it on startup still does not exist
/// (CONFIG-016); until that lands, the call site here is exposed and proven
/// by tests but not wired into a load or edit path.
pub fn upgrade_shipped_presets(config: &mut Config) -> bool {
    let mut changed = false;
    for entry in &mut config.providers {
        for shape in SHIPPED_PRESETS {
            let Some(canonical) = curated_canonical(shape.preset_id) else {
                continue;
            };
            if !shape.matches(entry, &canonical) {
                continue;
            }
            if shape.upgrade(entry, &canonical) {
                changed = true;
            }
            break;
        }
    }
    changed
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

    fn shape_by_id(id: &str) -> &'static ShippedPreset {
        SHIPPED_PRESETS
            .iter()
            .find(|shape| shape.preset_id == id)
            .expect("shipped shape")
    }

    fn legacy_held(
        id: &str,
        models: &[&str],
        mutate: impl FnOnce(&mut ProviderEntry),
    ) -> ProviderEntry {
        let mut entry = curated_canonical(id).expect("canonical preset");
        entry.preset_id = id.to_owned();
        entry.models = models.iter().map(|model| (*model).to_owned()).collect();
        mutate(&mut entry);
        entry
    }

    #[test]
    fn added_models_only_lists_what_the_preset_gained() {
        let before: Vec<String> = LEGACY_MIMO_MODELS.iter().map(|m| m.to_string()).collect();
        let after: Vec<String> = MIMO_PAYG_MODELS.iter().map(|m| m.to_string()).collect();
        assert_eq!(
            added_models(&before, &after),
            vec![
                "mimo-v2.6-pro",
                "mimo-v2.6-flash",
                "mimo-v2.6-pro-ultraspeed"
            ]
        );
    }

    #[test]
    fn opencode_go_upgrade_adds_kimi_k3_but_keeps_held_settings() {
        let shape = shape_by_id("opencode-go");
        let canonical = curated_canonical("opencode-go").expect("opencode-go canonical");
        let mut entry = legacy_held("opencode-go", LEGACY_OPENCODE_GO_MODELS, |entry| {
            entry.api_key_env = "CUSTOM_OPENCODE_GO_KEY".to_owned();
            entry.context_window = 256_000;
            entry.vision_models.clear();
            entry.model_overrides.insert(
                "deepseek-v4-pro".to_owned(),
                ProviderModelOverride {
                    reasoning_protocol: PROTOCOL_DEEPSEEK.to_owned(),
                    supported_efforts: vec!["high".to_owned(), "max".to_owned()],
                    default_effort: "high".to_owned(),
                    ..ProviderModelOverride::default()
                },
            );
        });

        assert!(shape.upgrade(&mut entry, &canonical));
        assert_eq!(entry.models, canonical.models);
        assert!(entry.has_model("kimi-k3"));
        assert!(has_vision_model(&entry, "kimi-k3"));

        let k3 = entry
            .model_overrides
            .get("kimi-k3")
            .expect("kimi-k3 override");
        assert_eq!(k3.reasoning_protocol, PROTOCOL_OPENAI);
        assert_eq!(k3.supported_efforts, vec!["high", "max"]);
        assert_eq!(k3.default_effort, "max");
        assert_eq!(k3.context_window, 1_048_576);

        // The held DeepSeek override, key, key env and window all survive.
        let held = entry
            .model_overrides
            .get("deepseek-v4-pro")
            .expect("held deepseek override");
        assert_eq!(held.reasoning_protocol, PROTOCOL_DEEPSEEK);
        assert_eq!(held.supported_efforts, vec!["high", "max"]);
        assert_eq!(entry.api_key_env, "CUSTOM_OPENCODE_GO_KEY");
        assert_eq!(entry.context_window, 256_000);
    }

    #[test]
    fn mimo_upgrade_moves_catalog_default_window_and_prices_only_for_new_models() {
        let shape = shape_by_id("mimo-api");
        let canonical = curated_canonical("mimo-api").expect("mimo-api canonical");
        let mut entry = legacy_held("mimo-api", LEGACY_MIMO_MODELS, |entry| {
            entry.vision_models = LEGACY_MIMO_VISION.iter().map(|m| (*m).to_owned()).collect();
            entry.default = "mimo-v2.5-pro".to_owned();
            entry.context_window = LEGACY_MIMO_WINDOW;
            entry.prices.insert(
                "mimo-v2.5-pro".to_owned(),
                Pricing {
                    input: 9.0,
                    ..Pricing::default()
                },
            );
        });

        assert!(shape.upgrade(&mut entry, &canonical));
        assert_eq!(entry.models, canonical.models);
        assert_eq!(entry.default, "mimo-v2.6-pro");
        assert_eq!(entry.context_window, MIMO_CONTEXT_WINDOW);
        assert_eq!(entry.vision_models, vec!["mimo-v2.5"]);

        // The held rate stays; the added models take the preset's price book.
        assert_eq!(entry.prices["mimo-v2.5-pro"].input, 9.0);
        let pro = entry.prices.get("mimo-v2.6-pro").expect("v2.6-pro price");
        assert_eq!(pro.input, 3.0);
        assert_eq!(pro.output, 6.0);
        assert_eq!(pro.cache_hit, 0.025);
        assert_eq!(pro.currency, "¥");
        let flash = entry
            .prices
            .get("mimo-v2.6-flash")
            .expect("v2.6-flash price");
        assert_eq!(flash.input, 1.0);
        assert_eq!(flash.output, 2.0);
    }

    #[test]
    fn override_merge_fills_missing_fields_and_keeps_the_entry_key_spelling() {
        let shape = shape_by_id("opencode-go");
        let canonical = curated_canonical("opencode-go").expect("opencode-go canonical");
        let mut entry = legacy_held("opencode-go", LEGACY_OPENCODE_GO_MODELS, |entry| {
            entry.vision_models.clear();
            entry
                .model_overrides
                .insert("Kimi-K2.6".to_owned(), ProviderModelOverride::default());
        });

        shape.upgrade(&mut entry, &canonical);
        assert!(entry.model_overrides.contains_key("Kimi-K2.6"));
        let held = entry
            .model_overrides
            .get("Kimi-K2.6")
            .expect("preserved spelling");
        assert_eq!(held.reasoning_protocol, PROTOCOL_OPENAI);
        assert_eq!(held.supported_efforts, vec!["low", "medium", "high"]);
        assert_eq!(held.default_effort, "high");
    }

    /// Revert a canonical entry to the shape that preset shipped, the same
    /// way an old install still holds it.
    fn legacy_for(shape: &ShippedPreset) -> ProviderEntry {
        let mut entry = curated_canonical(shape.preset_id).expect("canonical preset");
        entry.preset_id = shape.preset_id.to_owned();
        if !shape.current_models {
            entry.models = shape
                .models
                .iter()
                .map(|model| (*model).to_owned())
                .collect();
        }
        match shape.vision {
            Some(vision) => {
                entry.vision_models = vision.iter().map(|model| (*model).to_owned()).collect();
            }
            None => entry.vision_models.clear(),
        }
        if let Some(window) = shape.window {
            entry.context_window = window;
        }
        if !shape.default.is_empty() {
            entry.default = shape.default.to_owned();
        }
        if !shape.kind.is_empty() {
            entry.kind = shape.kind.to_owned();
        }
        entry.model_overrides.clear();
        entry.prices.clear();
        entry
    }

    #[test]
    fn upgrade_moves_every_shipped_shape_forward_then_holds() {
        let providers: Vec<ProviderEntry> = SHIPPED_PRESETS.iter().map(legacy_for).collect();
        let mut config = Config {
            providers,
            ..Config::default()
        };

        assert!(upgrade_shipped_presets(&mut config));
        for entry in &config.providers {
            let canonical = curated_canonical(&entry.preset_id).expect("canonical preset");
            assert_eq!(
                entry.models, canonical.models,
                "catalog for {}",
                entry.preset_id
            );
        }
        // A second pass reads the entries as curated and holds them still.
        assert!(!upgrade_shipped_presets(&mut config));
    }

    #[test]
    fn upgrade_leaves_curated_entries_alone() {
        let mut curated = Vec::new();

        let mut extra = legacy_for(shape_by_id("glm-cn"));
        extra.models.push("private-glm".to_owned());
        curated.push(extra);

        let mut endpoint = legacy_for(shape_by_id("glm-cn"));
        endpoint.base_url = "https://relay.example.com/v1".to_owned();
        curated.push(endpoint);

        let mut single = legacy_for(shape_by_id("glm-cn"));
        single.model = "glm-5.2".to_owned();
        curated.push(single);

        let mut dialect = legacy_for(shape_by_id("glm-cn"));
        dialect.kind = "anthropic".to_owned();
        curated.push(dialect);

        let mut mimo_custom_default = legacy_for(shape_by_id("mimo-api"));
        mimo_custom_default.default = "mimo-v2.5".to_owned();
        curated.push(mimo_custom_default);

        let mut narrowed = legacy_for(shape_by_id("longcat-openai"));
        narrowed.context_window = 200_000;
        curated.push(narrowed);

        let mut unknown = legacy_for(shape_by_id("glm-cn"));
        unknown.preset_id = "private-relay".to_owned();
        curated.push(unknown);

        let before = curated.clone();
        let mut config = Config {
            providers: curated,
            ..Config::default()
        };
        assert!(!upgrade_shipped_presets(&mut config));
        assert_eq!(config.providers, before);
    }

    #[test]
    fn openai_chat_completions_entry_moves_to_the_responses_wire() {
        let mut entry = legacy_for(shape_by_id("openai"));
        entry.supported_efforts = vec![
            "low".to_owned(),
            "medium".to_owned(),
            "high".to_owned(),
            "xhigh".to_owned(),
            "max".to_owned(),
        ];
        entry.default_effort = "high".to_owned();
        let mut config = Config {
            providers: vec![entry],
            ..Config::default()
        };

        assert!(upgrade_shipped_presets(&mut config));
        let moved = &config.providers[0];
        assert_eq!(moved.kind, "responses");
        assert_eq!(moved.default, "gpt-6-sol");
        assert_eq!(moved.context_window, OPENAI_WINDOW);
        assert_eq!(
            moved.models,
            curated_canonical("openai")
                .expect("openai canonical")
                .models
        );
        // The upgrade never widens or rewrites the entry's own effort ladder.
        assert_eq!(
            moved.supported_efforts,
            vec![
                "low".to_owned(),
                "medium".to_owned(),
                "high".to_owned(),
                "xhigh".to_owned(),
                "max".to_owned()
            ]
        );
        assert_eq!(moved.default_effort, "high");
    }

    #[test]
    fn longcat_legacy_window_moves_to_the_preset_window() {
        let mut config = Config {
            providers: vec![legacy_for(shape_by_id("longcat-openai"))],
            ..Config::default()
        };

        assert!(upgrade_shipped_presets(&mut config));
        let moved = &config.providers[0];
        assert_eq!(moved.context_window, 1_048_576);
    }

    #[test]
    fn qwen_zero_window_backfills_the_preset_context_overrides() {
        let mut config = Config {
            providers: vec![legacy_for(shape_by_id("qwen-cn"))],
            ..Config::default()
        };

        assert!(upgrade_shipped_presets(&mut config));
        let moved = &config.providers[0];
        assert_eq!(moved.context_window, 1_000_000);
        let coder = moved
            .model_overrides
            .get("qwen3-coder-next")
            .expect("coder context override");
        assert_eq!(coder.context_window, 262_144);
        let glm5 = moved
            .model_overrides
            .get("glm-5")
            .expect("glm-5 context override");
        assert_eq!(glm5.context_window, 202_752);
    }

    #[test]
    fn catalogue_prices_match_the_vendor_rate_card() {
        let mimo = curated_canonical("mimo-api").expect("mimo-api canonical");
        let pro = mimo.prices.get("mimo-v2.6-pro").expect("v2.6-pro price");
        assert_eq!(pro.input, 3.0);
        assert_eq!(pro.output, 6.0);
        assert_eq!(pro.cache_hit, 0.025);
        assert_eq!(pro.currency, "¥");
        let ultraspeed = mimo
            .prices
            .get("mimo-v2.6-pro-ultraspeed")
            .expect("ultraspeed price");
        assert_eq!(ultraspeed.input, 30.0);
        assert_eq!(ultraspeed.output, 60.0);
        assert_eq!(ultraspeed.cache_hit, 0.25);

        let longcat = curated_canonical("longcat-openai").expect("longcat canonical");
        let price = longcat.prices.get("LongCat-2.0").expect("longcat price");
        assert_eq!(price.input, 2.0);
        assert_eq!(price.output, 8.0);
        assert_eq!(price.cache_hit, 0.04);
        assert_eq!(price.currency, "¥");
    }
}
