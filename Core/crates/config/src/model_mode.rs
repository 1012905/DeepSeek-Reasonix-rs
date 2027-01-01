//! Optional run modes a model can be asked to carry (Go
//! `contract/config/model_modes.go`): a request parameter declared beside the
//! effort ladder, never a prompt fact. The live request-mode plumbing rides
//! HOST-087; this module is the declaration surface the status read projects.

use crate::effort::{VendorEndpoint, declared_modes, served_by_vendor};
use crate::provider::ProviderEntry;

/// One optional way a model can be asked to run (Go `config.ModelMode`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ModelMode {
    pub id: &'static str,
    /// Names the frontend's strings for the switch.
    pub label_key: &'static str,
    pub hint_key: &'static str,
    /// The Responses reasoning.mode value the mode sends.
    pub reasoning_mode: &'static str,
    /// Marks a mode the vendor documents as spending more per turn.
    pub costlier: bool,
}

/// A mode bound to the wires and the endpoint it was established on (Go
/// `modelModeDecl`): a model's ladder may reach a wire its modes do not.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ModelModeDecl {
    pub(crate) mode: ModelMode,
    pub(crate) kinds: &'static [&'static str],
    pub(crate) vendor: VendorEndpoint,
}

/// GPT-5.6 and GPT-6 take reasoning.mode "pro" on the Responses API only
/// (developers.openai.com/api/docs/guides/reasoning), independent of
/// reasoning.effort, billed at the model's rates for more tokens.
pub(crate) const OPENAI_PRO_MODE: ModelModeDecl = ModelModeDecl {
    mode: ModelMode {
        id: "pro",
        label_key: "model_mode.pro",
        hint_key: "model_mode.pro.hint",
        reasoning_mode: "pro",
        costlier: true,
    },
    kinds: &["responses"],
    vendor: crate::effort::OPENAI_VENDOR,
};

/// The modes a request for this entry may carry: the model table's
/// declarations whose wire and endpoint match the entry in hand (Go
/// `RequestModes`). A relay serving the same model id gets none — nobody has
/// shown it forwards them.
pub fn request_modes(entry: &ProviderEntry) -> Vec<ModelMode> {
    declared_modes(&entry.model.trim().to_ascii_lowercase())
        .iter()
        .filter(|decl| {
            decl.kinds.contains(&entry.kind.as_str()) && served_by_vendor(entry, &decl.vendor)
        })
        .map(|decl| decl.mode.clone())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(model: &str, kind: &str, base_url: &str) -> ProviderEntry {
        ProviderEntry {
            name: "openai".to_owned(),
            kind: kind.to_owned(),
            base_url: base_url.to_owned(),
            model: model.to_owned(),
            ..ProviderEntry::default()
        }
    }

    // Ported: model_modes_test.go TestRequestModesByModelWireAndEndpoint —
    // the Responses wire on the vendor's own endpoint is the one shape that
    // reaches the declaration, and only the declaring models reach it.
    #[test]
    fn request_modes_follow_model_wire_and_endpoint() {
        const OFFICIAL: &str = "https://api.openai.com/v1";
        const CASES: [(&str, &str, &str, bool); 12] = [
            ("gpt-5.6", "responses", OFFICIAL, true),
            ("gpt-5.6-sol", "responses", OFFICIAL, true),
            ("gpt-5.6-terra", "responses", OFFICIAL, true),
            ("gpt-5.6-luna", "responses", OFFICIAL, true),
            ("gpt-6-sol", "responses", OFFICIAL, true),
            ("gpt-6-luna", "responses", OFFICIAL, true),
            // The lookup trims and lowercases the entry's model id.
            ("GPT-6-Astra", "responses", OFFICIAL, true),
            ("gpt-5.6-sol", "openai", OFFICIAL, false),
            (
                "gpt-6-sol",
                "responses",
                "https://relay.example.com/v1",
                false,
            ),
            ("gpt-4.1", "responses", OFFICIAL, false),
            (
                "deepseek-v4-pro",
                "openai",
                "https://api.deepseek.com",
                false,
            ),
            (
                "qwen3.8-max",
                "openai",
                "https://dashscope.aliyuncs.com/compatible-mode/v1",
                false,
            ),
        ];
        for (model, kind, base_url, want_pro) in CASES {
            let modes = request_modes(&entry(model, kind, base_url));
            assert_eq!(
                modes.iter().any(|m| m.id == "pro" && m.costlier),
                want_pro,
                "{model} on {kind} at {base_url}: {modes:?}"
            );
            assert_eq!(
                modes.is_empty(),
                !want_pro,
                "{model}: a non-declaring entry lists no other mode either"
            );
        }
    }
}
