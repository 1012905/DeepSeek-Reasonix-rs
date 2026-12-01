//! Replacement slots (contract §18.11): the runtime seams a contribution may
//! take over. Unlike additive contributions a slot has exactly one owner, so a
//! second claimant is refused rather than silently preferred.

use crate::capability::{split_provider_ref, PLUGIN_REF_PREFIX};
use crate::source::ContributionSource;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Names one replaceable runtime seam.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Slot(String);

pub const SLOT_SYSTEM_PROMPT: &str = "system_prompt";
pub const SLOT_CONTEXT: &str = "context";
pub const SLOT_PROVIDER_REQUEST: &str = "provider_request";
pub const SLOT_PROVIDER_RESPONSE: &str = "provider_response";
pub const SLOT_COMPACTION: &str = "compaction";
pub const SLOT_SESSION_POLICY: &str = "session_policy";
pub const SLOT_PERMISSION: &str = "permission";
pub const SLOT_FRONTEND_EVENTS: &str = "frontend_events";

/// The closed set of bare slot names. A slot is a seam the kernel knows how to
/// honour, so inventing one in a manifest must fail loudly.
pub const NAMED_SLOTS: [&str; 8] = [
    SLOT_SYSTEM_PROMPT,
    SLOT_CONTEXT,
    SLOT_PROVIDER_REQUEST,
    SLOT_PROVIDER_RESPONSE,
    SLOT_COMPACTION,
    SLOT_SESSION_POLICY,
    SLOT_PERMISSION,
    SLOT_FRONTEND_EVENTS,
];

const SLOT_TOOL_PREFIX: &str = "tool:";
const SLOT_PROVIDER_PREFIX: &str = "provider:";

impl Slot {
    /// A slot named by its wire spelling; validity is checked at claim time.
    pub fn new(wire: impl Into<String>) -> Self {
        Self(wire.into())
    }

    /// The per-tool replacement seam, e.g. `tool:bash`.
    pub fn tool(name: &str) -> Self {
        Self(format!("{SLOT_TOOL_PREFIX}{name}"))
    }

    /// The per-provider-ref replacement seam, e.g. `provider:openai/gpt-5`.
    pub fn provider_ref(ref_: &str) -> Self {
        Self(format!("{SLOT_PROVIDER_PREFIX}{ref_}"))
    }

    /// The wire spelling.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Why a slot string names no seam the kernel can honour.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SlotError {
    #[error("extension: invalid tool slot {0:?}: empty or whitespace tool name")]
    BadToolName(String),
    #[error(
        "extension: invalid provider slot {0:?}: want provider:<name>/<model> or provider:plugin/<plugin>/<name>/<model>"
    )]
    BadProviderTarget(String),
    #[error("extension: unknown slot {0:?}")]
    Unknown(String),
}

/// Validates a slot string: a bare name from the closed set, or a namespaced
/// form carrying a well-formed target.
pub fn parse_slot(raw: &str) -> Result<Slot, SlotError> {
    if NAMED_SLOTS.contains(&raw) {
        return Ok(Slot(raw.to_owned()));
    }
    if let Some(rest) = raw.strip_prefix(SLOT_TOOL_PREFIX) {
        if rest.is_empty() || rest.chars().any(|c| matches!(c, ' ' | '\t' | '\n')) {
            return Err(SlotError::BadToolName(raw.to_owned()));
        }
        return Ok(Slot(raw.to_owned()));
    }
    if let Some(rest) = raw.strip_prefix(SLOT_PROVIDER_PREFIX) {
        if !valid_provider_target(rest) {
            return Err(SlotError::BadProviderTarget(raw.to_owned()));
        }
        return Ok(Slot(raw.to_owned()));
    }
    Err(SlotError::Unknown(raw.to_owned()))
}

/// Whether a ref may be the target of a provider replacement claim: an ordinary
/// `<name>/<model>`, or the extension-hosted `plugin/<p>/<name>/<model>`.
pub fn valid_provider_target(ref_: &str) -> bool {
    if split_provider_ref(ref_).is_some() {
        return true;
    }
    let Some(rest) = ref_.strip_prefix(PLUGIN_REF_PREFIX) else {
        return false;
    };
    let Some((plugin_id, name_model)) = rest.split_once('/') else {
        return false;
    };
    if plugin_id.is_empty() || plugin_id.chars().any(|c| matches!(c, ' ' | '\t' | '\n')) {
        return false;
    }
    split_provider_ref(name_model).is_some()
}

/// Whether a ref is a kernel-shaped provider ID, so an assembler wrapping a
/// legacy catalog can pre-filter instead of failing the whole build.
pub fn is_provider_ref(ref_: &str) -> bool {
    split_provider_ref(ref_).is_some()
}

/// Reports a second claimant for an already-owned slot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SlotConflictError {
    pub slot: Slot,
    pub owners: Vec<ContributionSource>,
}

impl std::fmt::Display for SlotConflictError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let labels: Vec<String> = self.owners.iter().map(ContributionSource::label).collect();
        write!(
            f,
            "extension: replacement slot {:?} claimed by [{}]",
            self.slot.as_str(),
            labels.join(" ")
        )
    }
}

/// Why a claim was refused: the slot names nothing, or someone owns it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClaimError {
    Invalid(SlotError),
    Conflict(SlotConflictError),
}

impl std::fmt::Display for ClaimError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ClaimError::Invalid(err) => write!(f, "{err}"),
            ClaimError::Conflict(conflict) => write!(f, "{conflict}"),
        }
    }
}

impl std::error::Error for ClaimError {}

/// Per-build slot ownership, frozen into the snapshot's replacement map.
#[derive(Debug, Clone, Default)]
pub struct ReplaceClaims {
    owners: BTreeMap<Slot, ContributionSource>,
}

impl ReplaceClaims {
    /// An empty claim table.
    pub fn new() -> Self {
        Self::default()
    }

    /// Records `source` as the slot's owner. A second claimant is told both
    /// owners, never quietly overridden.
    pub fn claim(&mut self, slot: &Slot, source: ContributionSource) -> Result<(), ClaimError> {
        parse_slot(slot.as_str()).map_err(ClaimError::Invalid)?;
        if let Some(owner) = self.owners.get(slot) {
            return Err(ClaimError::Conflict(SlotConflictError {
                slot: slot.clone(),
                owners: vec![owner.clone(), source],
            }));
        }
        self.owners.insert(slot.clone(), source);
        Ok(())
    }

    /// The current owner of a slot.
    pub fn owner(&self, slot: &Slot) -> Option<&ContributionSource> {
        self.owners.get(slot)
    }

    /// The ownership table, in slot order.
    pub fn claims(&self) -> BTreeMap<Slot, ContributionSource> {
        self.owners.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::source::Scope;

    fn source(plugin: &str) -> ContributionSource {
        ContributionSource {
            plugin_id: plugin.into(),
            scope: Scope::new("plugin"),
            origin: "plugin".into(),
            ..Default::default()
        }
    }

    #[test]
    fn the_eight_named_slots_are_a_closed_set() {
        assert_eq!(NAMED_SLOTS.len(), 8);
        for name in NAMED_SLOTS {
            assert_eq!(parse_slot(name).unwrap().as_str(), name);
        }
        assert_eq!(
            parse_slot("system prompt"),
            Err(SlotError::Unknown("system prompt".into()))
        );
    }

    #[test]
    fn a_namespaced_slot_needs_a_target_of_its_own_kind() {
        assert_eq!(parse_slot("tool:bash").unwrap().as_str(), "tool:bash");
        assert_eq!(
            parse_slot("tool: "),
            Err(SlotError::BadToolName("tool: ".into()))
        );
        assert!(parse_slot("tool:").is_err());
        assert_eq!(
            parse_slot("provider:openai"),
            Err(SlotError::BadProviderTarget("provider:openai".into()))
        );
        assert!(parse_slot("provider:openai/gpt-5").is_ok());
        assert!(parse_slot("provider:plugin/acme/openai/gpt-5").is_ok());
        assert!(parse_slot("provider:plugin//openai/gpt-5").is_err());
        assert!(parse_slot("provider:plugin/acme/openai/gpt/5").is_err());
    }

    #[test]
    fn a_second_claimant_names_both_owners_and_keeps_the_first() {
        let mut claims = ReplaceClaims::new();
        let slot = parse_slot(SLOT_SYSTEM_PROMPT).unwrap();
        claims.claim(&slot, source("acme")).unwrap();
        let err = claims
            .claim(&slot, source("other"))
            .expect_err("the slot has one owner");
        assert_eq!(
            err.to_string(),
            "extension: replacement slot \"system_prompt\" claimed by [plugin acme plugin other]"
        );
        assert_eq!(claims.owner(&slot).unwrap().plugin_id, "acme");
    }

    #[test]
    fn claiming_an_unknown_slot_is_refused_for_the_same_reason_parse_rejects_it() {
        let mut claims = ReplaceClaims::new();
        let err = claims
            .claim(&Slot("persona".into()), source("acme"))
            .unwrap_err();
        assert_eq!(
            err,
            ClaimError::Invalid(SlotError::Unknown("persona".into()))
        );
        assert!(claims.claims().is_empty());
    }

    #[test]
    fn the_go_valid_and_invalid_slot_lists_are_pinned() {
        let valid = [
            "system_prompt",
            "context",
            "provider_request",
            "provider_response",
            "compaction",
            "session_policy",
            "permission",
            "frontend_events",
            "tool:bash",
            "tool:read_file",
            "provider:openai/gpt-5",
            "provider:deepseek/deepseek-chat",
            "provider:plugin/demo/fake/x",
        ];
        for s in valid {
            assert!(parse_slot(s).is_ok(), "{s}");
        }
        let invalid = [
            "",
            "bogus",
            "SYSTEM_PROMPT",
            "tool:",
            "tool:a b",
            "provider:",
            "provider:openai",
            "provider:openai/x/y",
            "tool",
            "provider",
            "provider:plugin/demo/fake",
            "provider:plugin//fake/x",
            "provider:plugin/ /fake/x",
        ];
        for s in invalid {
            assert!(parse_slot(s).is_err(), "{s}");
        }
    }

    #[test]
    fn parse_slot_errors_keep_the_go_wording() {
        assert_eq!(
            parse_slot("tool:a b").unwrap_err().to_string(),
            "extension: invalid tool slot \"tool:a b\": empty or whitespace tool name"
        );
        assert_eq!(
            parse_slot("provider:openai").unwrap_err().to_string(),
            "extension: invalid provider slot \"provider:openai\": want provider:<name>/<model> or provider:plugin/<plugin>/<name>/<model>"
        );
        assert_eq!(
            parse_slot("bogus").unwrap_err().to_string(),
            "extension: unknown slot \"bogus\""
        );
    }

    #[test]
    fn a_provider_target_is_one_name_one_model_or_a_plugin_hosted_ref() {
        assert!(valid_provider_target("deepseek/deepseek-chat"));
        assert!(valid_provider_target("plugin/acme/deepseek/deepseek-chat"));
        assert!(!valid_provider_target("deepseek"));
        assert!(!valid_provider_target("plugin/acme/deepseek"));
        assert!(!valid_provider_target("plugin/ac me/deepseek/chat"));
        assert!(valid_provider_target("plugin/acme"));
        assert!(is_provider_ref("a/b"));
        assert!(is_provider_ref("plugin/acme"));
        assert!(!is_provider_ref("plugin/acme/deepseek/chat"));
    }
}
