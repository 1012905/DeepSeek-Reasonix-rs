//! Capability profiles for the mock adapter.

use std::collections::BTreeSet;

use tui_model::{AdapterError, CapabilitySet, ErrorCode, SessionId, caps};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Profile {
    Full,
    Core,
}

impl Profile {
    pub fn parse(value: &str) -> Result<Self, String> {
        match value {
            "full" => Ok(Self::Full),
            "core" => Ok(Self::Core),
            other => Err(format!("unknown profile `{other}`; use full or core")),
        }
    }

    pub fn id(self) -> &'static str {
        match self {
            Self::Full => "full",
            Self::Core => "core",
        }
    }
}

/// Capabilities the mock actually implements.
pub const FULL_CAPABILITIES: &[&str] = &[
    caps::CHAT_STREAM,
    caps::CHAT_REASONING,
    caps::PROMPT_SEND,
    caps::PROMPT_DELIVERY,
    caps::CHAT_TOOLS,
    caps::CHAT_DIFF,
    caps::INTERACTION_APPROVALS,
    caps::INTERACTION_PERMISSION,
    caps::INTERACTION_QUESTIONS,
    caps::INTERACTION_PLAN_REVIEW,
    caps::INTERACTION_SUSPEND,
    caps::INTERACTION_EXIT,
    caps::MODELS_LIST,
    caps::MODELS_SWITCH,
    caps::MODELS_EFFORT,
    caps::MODELS_EDIT,
    caps::PROVIDERS_LIST,
    caps::PROVIDERS_EDIT,
    caps::PROVIDERS_PROBE,
    caps::AGENTS_LIST,
    caps::AGENTS_SWITCH,
    caps::STATUS_USAGE,
    caps::SESSIONS_LIST,
    caps::SESSIONS_CREATE,
    caps::SESSIONS_INTERRUPT,
    caps::SESSIONS_INTERRUPT_KEEP_QUEUE,
    caps::SESSIONS_PARK,
    caps::SESSIONS_SWITCH_RUNNING,
    caps::SESSIONS_REPLAY,
    caps::SESSIONS_TITLE,
    caps::SESSIONS_DELETE,
    caps::SESSIONS_FORK,
    caps::SESSIONS_REWIND,
    caps::SESSIONS_COMPACT,
    caps::CHAT_IMAGES,
    caps::PROMPT_ATTACHMENTS,
    caps::COMMANDS_INVOKE,
    caps::COMMANDS_LIST,
    caps::SKILLS_INVOKE,
    caps::SKILLS_LIST,
    caps::SKILLS_MANAGE,
    caps::SKILLS_MOUNT,
    caps::MCP_LIST,
    caps::MCP_MANAGE,
    caps::MCP_SESSION,
    caps::FILES_COMPLETE,
    caps::TASKS_TODOS,
    caps::TASKS_SUBAGENTS,
    caps::GOAL_STATE,
    caps::GOAL_CONTROL,
    caps::GOAL_BUDGET,
    caps::STATUS_FIELDS,
    caps::EVENTS_TIMESTAMP,
    caps::CONTEXT_INJECT,
];

/// Minimal single-session conversation.
pub const CORE_CAPABILITIES: &[&str] = &[
    caps::CHAT_STREAM,
    caps::PROMPT_SEND,
    caps::PROMPT_DELIVERY,
    caps::SESSIONS_LIST,
    caps::SESSIONS_CREATE,
    caps::SESSIONS_INTERRUPT,
    caps::SESSIONS_INTERRUPT_KEEP_QUEUE,
];

pub fn capabilities(profile: Profile, disabled: &BTreeSet<String>) -> CapabilitySet {
    let base = match profile {
        Profile::Full => FULL_CAPABILITIES,
        Profile::Core => CORE_CAPABILITIES,
    };
    let mut set = CapabilitySet::new();
    for id in base {
        if !disabled.contains(*id) {
            set.insert(*id);
        }
    }
    set
}

pub fn validate_disable(id: &str) -> Result<(), String> {
    if FULL_CAPABILITIES.contains(&id) {
        Ok(())
    } else {
        Err(format!("unknown capability `{id}`"))
    }
}

pub fn missing_capability(id: &str, session: Option<&SessionId>) -> AdapterError {
    AdapterError {
        code: ErrorCode::Protocol,
        message: format!("capability `{id}` is not advertised"),
        retryable: false,
        session: session.cloned(),
        turn: None,
    }
}

#[cfg(test)]
mod tests {
    use tui_model::ResolvedCapabilities;

    use super::*;

    #[test]
    fn core_profile_is_the_agreed_minimum() {
        let set = capabilities(Profile::Core, &BTreeSet::new());
        assert_eq!(set.len(), CORE_CAPABILITIES.len());
        assert!(set.contains(caps::CHAT_STREAM));
        assert!(!set.contains(caps::CHAT_TOOLS));
        assert!(!set.contains(caps::SESSIONS_REPLAY));
    }

    #[test]
    fn shipped_profiles_resolve_without_issues() {
        for profile in [Profile::Full, Profile::Core] {
            let set = capabilities(profile, &BTreeSet::new());
            let resolved = ResolvedCapabilities::resolve(&set);
            assert!(
                resolved.issues().is_empty(),
                "{}: {:?}",
                profile.id(),
                resolved.issues()
            );
            assert_eq!(
                resolved.effective(),
                &set,
                "{} must be dependency closed",
                profile.id()
            );
            for planned in [caps::SESSIONS_EXPORT, caps::FILES_SHARED] {
                assert!(
                    !set.contains(planned),
                    "{} advertises planned",
                    profile.id()
                );
            }
        }
    }

    #[test]
    fn disabled_capability_is_removed() {
        let mut disabled = BTreeSet::new();
        disabled.insert(caps::INTERACTION_APPROVALS.to_owned());
        let set = capabilities(Profile::Full, &disabled);
        assert!(!set.contains(caps::INTERACTION_APPROVALS));
        assert!(set.contains(caps::INTERACTION_QUESTIONS));
    }
}
