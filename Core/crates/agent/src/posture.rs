//! The session posture dials the loop carries onto each request (Go:
//! `agentPreset` + `sess.effort`). Both ride the request, never the
//! cache-stable prefix: a changed depth or role moves the next call's
//! bytes, not the prompt that keeps the provider's prefix cache warm.

use reasonix_contract::agentpreset;

use crate::run::Agent;

/// The two session-scoped postures one runtime answers to. One lock groups
/// them because a switch carries both to the replacement controller.
#[derive(Debug, Default)]
pub(crate) struct Posture {
    /// The role setting for subsequent turns (Go `agentPreset`).
    preset: String,
    /// The depth later requests carry over the built one; empty means the
    /// provider's built effort (Go `sess.effort`).
    request_effort: String,
}

impl Posture {
    pub(crate) fn balanced() -> Self {
        Self {
            preset: agentpreset::BALANCED.to_owned(),
            request_effort: String::new(),
        }
    }
}

impl Agent {
    /// Updates the role setting without rebuilding providers, tools, or
    /// history (Go `Agent.SetAgentPreset`): the stored value is canonical.
    pub fn set_agent_preset(&self, preset: &str) {
        let normalized = agentpreset::normalize(preset).to_owned();
        self.posture.lock().expect("posture lock").preset = normalized;
    }

    /// The current session role setting (Go `Agent.AgentPreset`).
    pub fn agent_preset(&self) -> String {
        self.posture.lock().expect("posture lock").preset.clone()
    }

    /// Makes later main requests carry the level; empty returns to the
    /// provider's built effort (Go `Agent.SetRequestEffort`). The transport
    /// re-checks the level against the endpoint's vocabulary.
    pub fn set_request_effort(&self, level: &str) {
        let level = level.trim().to_ascii_lowercase();
        self.posture.lock().expect("posture lock").request_effort = level;
    }

    /// The depth the next request carries over the built one, "" when none
    /// (Go `Agent.RequestEffort`).
    pub fn request_effort(&self) -> String {
        self.posture
            .lock()
            .expect("posture lock")
            .request_effort
            .clone()
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use reasonix_provider::config::{ClientConfig, build_client};
    use reasonix_state::sessionstore::Session;
    use reasonix_tools::Registry;

    use crate::config::AgentConfig;
    use crate::run::Agent;
    use crate::sink::Discard;

    fn agent() -> Agent {
        let client = build_client(&ClientConfig::new("test", "http://127.0.0.1:1", "m"))
            .expect("relay-less client build");
        Agent::new(
            AgentConfig::default(),
            Arc::new(client),
            Arc::new(Registry::new()),
            Arc::new(Session::new("")),
            Arc::new(Discard),
        )
    }

    #[test]
    fn preset_storage_is_canonical_and_effort_normalizes_case() {
        let agent = agent();
        assert_eq!(agent.agent_preset(), "balanced", "the default posture");
        agent.set_agent_preset(" Delivery ");
        assert_eq!(agent.agent_preset(), "delivery");
        agent.set_agent_preset("economy");
        assert_eq!(agent.agent_preset(), "balanced", "retired names normalize");
        agent.set_request_effort(" HIGH ");
        assert_eq!(agent.request_effort(), "high");
        agent.set_request_effort("");
        assert_eq!(agent.request_effort(), "");
    }
}
