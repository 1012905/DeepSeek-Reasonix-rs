//! The curated model sources a profile can install by id.
//!
//! The entries themselves come from the upgrade catalogue, so a preset the
//! window installs and a shipped shape the upgrade moves onto are the same
//! entry rather than two tables that drift. Labels and vendors are declared
//! here because the wire needs them and the entry does not carry them.

use crate::preset_upgrade::curated_canonical;
use crate::provider::ProviderEntry;

/// One installable source: what the window shows, and the entry it installs.
#[derive(Debug, Clone, PartialEq)]
pub struct ProviderPreset {
    pub id: &'static str,
    pub label: &'static str,
    pub vendor: &'static str,
    pub entry: ProviderEntry,
}

/// Every curated source, in the order the window lists them.
pub fn provider_presets() -> Vec<ProviderPreset> {
    DECLARED
        .iter()
        .filter_map(|(id, label, vendor)| {
            let mut entry = curated_canonical(id)?;
            entry.preset_id = (*id).to_owned();
            Some(ProviderPreset {
                id,
                label,
                vendor,
                entry,
            })
        })
        .collect()
}

/// One curated source by id.
pub fn provider_preset(id: &str) -> Option<ProviderPreset> {
    provider_presets()
        .into_iter()
        .find(|preset| preset.id == id)
}

/// `(id, label, vendor)`. An id whose canonical entry is missing is dropped by
/// `provider_presets`, which the tests hold to an empty drop set.
const DECLARED: &[(&str, &str, &str)] = &[
    ("kimi-cn", "Kimi (China)", "moonshot"),
    ("kimi-global", "Kimi (Global)", "moonshot"),
    ("glm-cn", "GLM (China)", "zhipu"),
    ("zai-global", "Z.ai (Global)", "zhipu"),
    ("glm-coding-plan-cn", "GLM Coding Plan (China)", "zhipu"),
    (
        "zai-coding-plan-global",
        "Z.ai Coding Plan (Global)",
        "zhipu",
    ),
    ("opencode-go", "OpenCode Go", "opencode"),
    ("mimo-api", "MiMo API", "xiaomi"),
    ("mimo-anthropic", "MiMo (Anthropic)", "xiaomi"),
    ("mimo-token-plan-cn", "MiMo Token Plan (China)", "xiaomi"),
    (
        "mimo-token-plan-cn-anthropic",
        "MiMo Token Plan (China, Anthropic)",
        "xiaomi",
    ),
    (
        "mimo-token-plan-sgp",
        "MiMo Token Plan (Singapore)",
        "xiaomi",
    ),
    (
        "mimo-token-plan-sgp-anthropic",
        "MiMo Token Plan (Singapore, Anthropic)",
        "xiaomi",
    ),
    (
        "mimo-token-plan-ams",
        "MiMo Token Plan (Amsterdam)",
        "xiaomi",
    ),
    (
        "mimo-token-plan-ams-anthropic",
        "MiMo Token Plan (Amsterdam, Anthropic)",
        "xiaomi",
    ),
    ("longcat-openai", "LongCat (OpenAI)", "longcat"),
    ("longcat-anthropic", "LongCat (Anthropic)", "longcat"),
    ("qwen-cn", "Qwen (China)", "alibaba"),
    ("qwen-global", "Qwen (Global)", "alibaba"),
    ("qwen-coding-plan-cn", "Qwen Coding Plan (China)", "alibaba"),
    (
        "qwen-coding-plan-cn-anthropic",
        "Qwen Coding Plan (China, Anthropic)",
        "alibaba",
    ),
    (
        "qwen-coding-plan-global",
        "Qwen Coding Plan (Global)",
        "alibaba",
    ),
    (
        "qwen-coding-plan-global-anthropic",
        "Qwen Coding Plan (Global, Anthropic)",
        "alibaba",
    ),
    ("openai", "OpenAI", "openai"),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_declared_id_resolves_to_a_canonical_entry() {
        for (id, _, _) in DECLARED {
            assert!(
                curated_canonical(id).is_some(),
                "{id} has no canonical entry"
            );
        }
        assert_eq!(provider_presets().len(), DECLARED.len());
    }

    #[test]
    fn a_preset_entry_carries_its_own_id_and_a_default_model() {
        let preset = provider_preset("glm-cn").expect("declared");
        assert_eq!(preset.entry.preset_id, "glm-cn");
        assert!(!preset.entry.default_model().is_empty());
        assert!(!preset.entry.base_url.is_empty());
        assert!(!preset.entry.kind.is_empty());
    }

    #[test]
    fn an_unknown_id_has_no_preset() {
        assert!(provider_preset("not-a-preset").is_none());
    }
}
