//! Runtime v2 model vocabulary (contract §11): component states, the published
//! generation gate, and the plan's subgraph classification.
//!
//! These are the words every later runtime type uses; the builder, publish
//! pipeline, and receipts build on them.

use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::sync::Mutex;

/// The fixed component lifecycle state machine.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub enum ComponentState {
    Inactive,
    Preparing,
    Active,
    Draining,
    Failed,
}

impl ComponentState {
    /// Every state, in lifecycle order.
    pub const ALL: &'static [Self] = &[
        Self::Inactive,
        Self::Preparing,
        Self::Active,
        Self::Draining,
        Self::Failed,
    ];

    /// The wire spelling used in status documents.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Inactive => "Inactive",
            Self::Preparing => "Preparing",
            Self::Active => "Active",
            Self::Draining => "Draining",
            Self::Failed => "Failed",
        }
    }

    /// Whether the machine may move from this state to `next`.
    ///
    /// The graph is Inactive → Preparing → Active → Draining → Inactive, with
    /// Failed reachable from any working state and only Inactive on the way
    /// back out; a failed component is replaced, never resumed.
    pub fn can_transition_to(self, next: Self) -> bool {
        matches!(
            (self, next),
            (Self::Inactive, Self::Preparing)
                | (Self::Preparing, Self::Active)
                | (Self::Preparing, Self::Failed)
                | (Self::Preparing, Self::Inactive)
                | (Self::Active, Self::Draining)
                | (Self::Active, Self::Failed)
                | (Self::Draining, Self::Inactive)
                | (Self::Draining, Self::Failed)
                | (Self::Failed, Self::Inactive)
        )
    }

    /// Whether the component currently serves traffic.
    pub fn is_live(self) -> bool {
        matches!(self, Self::Active)
    }
}

/// Why a component refused a lifecycle transition.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("component cannot move from {from:?} to {to:?}")]
pub struct TransitionError {
    pub from: ComponentState,
    pub to: ComponentState,
}

/// One component's live lifecycle position.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Component {
    id: String,
    state: ComponentState,
    generation: u64,
}

impl Component {
    /// A component that has not started.
    pub fn new(id: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            state: ComponentState::Inactive,
            generation: 0,
        }
    }

    /// The component's identity.
    pub fn id(&self) -> &str {
        &self.id
    }

    /// The current state.
    pub fn state(&self) -> ComponentState {
        self.state
    }

    /// The generation the current state belongs to.
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// Moves the machine one legal step, stamping the generation.
    pub fn transition(
        &mut self,
        next: ComponentState,
        generation: u64,
    ) -> Result<(), TransitionError> {
        if !self.state.can_transition_to(next) {
            return Err(TransitionError {
                from: self.state,
                to: next,
            });
        }
        self.state = next;
        self.generation = generation;
        Ok(())
    }
}

/// Whether a message from `message_gen` must be dropped because a newer
/// generation is published. Zero on either side means "unknown", never stale.
pub fn stale_generation(message_gen: u64, published_gen: u64) -> bool {
    message_gen != 0 && published_gen != 0 && message_gen < published_gen
}

#[derive(Debug, Default)]
struct GateState {
    published: u64,
    draining: BTreeSet<u64>,
}

/// Enforces the activate → publish → drain order across generations.
///
/// Only one generation is published at a time; older generations are draining,
/// their late traffic is dropped, and they refuse new work. A gate with no
/// published generation admits everything, which is the pre-boot case.
#[derive(Debug, Default)]
pub struct PublishGate {
    state: Mutex<GateState>,
}

impl PublishGate {
    /// A gate with no generation published yet.
    pub fn new() -> Self {
        Self::default()
    }

    /// The currently published generation; 0 means none.
    pub fn published(&self) -> u64 {
        self.state.lock().expect("publish gate mutex").published
    }

    /// Publishes `generation`, moving the previous one into draining.
    pub fn publish(&self, generation: u64) {
        if generation == 0 {
            return;
        }
        let mut state = self.state.lock().expect("publish gate mutex");
        if state.published == generation {
            return;
        }
        let previous = state.published;
        if previous != 0 {
            state.draining.insert(previous);
        }
        state.draining.remove(&generation);
        state.published = generation;
    }

    /// Marks a generation draining without moving the published pointer, for an
    /// activation that failed before it was ever published.
    pub fn begin_drain(&self, generation: u64) {
        if generation == 0 {
            return;
        }
        self.state
            .lock()
            .expect("publish gate mutex")
            .draining
            .insert(generation);
    }

    /// Whether `generation` is recorded as draining.
    pub fn is_draining(&self, generation: u64) -> bool {
        generation != 0
            && self
                .state
                .lock()
                .expect("publish gate mutex")
                .draining
                .contains(&generation)
    }

    /// Whether a message from `generation` belongs to a superseded generation.
    pub fn is_stale(&self, generation: u64) -> bool {
        stale_generation(generation, self.published())
    }

    /// Whether new work may be admitted for `generation`.
    pub fn admit_new_work(&self, generation: u64) -> bool {
        let state = self.state.lock().expect("publish gate mutex");
        state.published == 0 || generation == state.published
    }
}

/// Which assembly subgraph a plan touches.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SubgraphKind {
    /// No component identity changed.
    None,
    /// Only interceptor contributions moved.
    InterceptorOnly,
    /// Only provider capabilities moved.
    ProviderOnly,
    /// Only UI capabilities moved.
    UiOnly,
    /// Only MCP-related components moved.
    McpOnly,
    /// Native runtime packages changed without a single kind.
    Sidecar,
    /// Mixed or host-wide changes; a full rebuild is required.
    Full,
}

#[allow(clippy::derivable_impls)]
impl Default for SubgraphKind {
    fn default() -> Self {
        Self::None
    }
}

/// One old → new generation transition as a set of component changes.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RuntimePlan {
    pub from_generation: u64,
    pub to_generation: u64,
    pub added: Vec<String>,
    pub removed: Vec<String>,
    pub reloaded: Vec<String>,
    pub unchanged: Vec<String>,
    /// Set after a build compares the two frozen prefixes' cache hashes.
    pub prefix_changed: bool,
    /// Whether any changed component provided a provider capability.
    pub provider_changed: bool,
    pub kind: SubgraphKind,
}

impl RuntimePlan {
    /// Whether the plan changes no component at all.
    pub fn is_no_op(&self) -> bool {
        self.added.is_empty() && self.removed.is_empty() && self.reloaded.is_empty()
    }

    /// The conservative pre-build signal for prefix work; interceptor-only and
    /// UI-only plans do not change the cache hash by contract.
    pub fn may_change_prefix(&self) -> bool {
        if self.is_no_op() {
            return false;
        }
        !matches!(
            self.kind,
            SubgraphKind::InterceptorOnly | SubgraphKind::UiOnly
        )
    }

    /// Whether a native runtime package must start or drain.
    pub fn affects_sidecars(&self) -> bool {
        !self.is_no_op()
    }

    /// Whether the interceptor chain must be rebuilt.
    pub fn affects_interceptors(&self) -> bool {
        !self.is_no_op()
            && matches!(
                self.kind,
                SubgraphKind::InterceptorOnly | SubgraphKind::Full | SubgraphKind::Sidecar
            )
    }

    /// Whether the extension UI hub must rebind.
    pub fn affects_ui(&self) -> bool {
        !self.is_no_op()
            && matches!(
                self.kind,
                SubgraphKind::UiOnly | SubgraphKind::Full | SubgraphKind::Sidecar
            )
    }

    /// Whether extension-hosted providers must be re-merged.
    pub fn affects_providers(&self) -> bool {
        !self.is_no_op()
            && (self.provider_changed
                || matches!(
                    self.kind,
                    SubgraphKind::ProviderOnly | SubgraphKind::Full | SubgraphKind::Sidecar
                ))
    }

    /// Whether the transition is a true subgraph patch — no `BuildRuntime`, and
    /// the old controller pointer is reused rather than closed.
    pub fn patches_in_place(&self) -> bool {
        matches!(
            self.kind,
            SubgraphKind::None
                | SubgraphKind::InterceptorOnly
                | SubgraphKind::UiOnly
                | SubgraphKind::ProviderOnly
                | SubgraphKind::McpOnly
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn component_states_follow_the_frozen_machine() {
        assert_eq!(ComponentState::ALL.len(), 5);
        for state in ComponentState::ALL {
            let wire = serde_json::to_string(state).unwrap();
            assert_eq!(wire, format!("\"{}\"", state.as_str()));
            assert_eq!(
                serde_json::from_str::<ComponentState>(&wire).unwrap(),
                *state
            );
        }
        assert!(ComponentState::Inactive.can_transition_to(ComponentState::Preparing));
        assert!(ComponentState::Preparing.can_transition_to(ComponentState::Active));
        assert!(ComponentState::Active.can_transition_to(ComponentState::Draining));
        assert!(ComponentState::Draining.can_transition_to(ComponentState::Inactive));
        assert!(ComponentState::Active.can_transition_to(ComponentState::Failed));
        assert!(ComponentState::Failed.can_transition_to(ComponentState::Inactive));
        assert!(!ComponentState::Failed.can_transition_to(ComponentState::Active));
        assert!(!ComponentState::Inactive.can_transition_to(ComponentState::Draining));
        assert!(!ComponentState::Active.can_transition_to(ComponentState::Preparing));
    }

    #[test]
    fn component_transitions_stamp_the_generation() {
        let mut component = Component::new("plugin/acme");
        assert_eq!(component.state(), ComponentState::Inactive);
        component.transition(ComponentState::Preparing, 4).unwrap();
        component.transition(ComponentState::Active, 4).unwrap();
        assert!(component.state().is_live());
        assert_eq!(component.generation(), 4);
        let err = component
            .transition(ComponentState::Preparing, 5)
            .unwrap_err();
        assert_eq!(err.from, ComponentState::Active);
        assert_eq!(component.state(), ComponentState::Active);
    }

    #[test]
    fn publish_gate_tracks_draining_generations() {
        let gate = PublishGate::new();
        assert_eq!(gate.published(), 0);
        assert!(gate.admit_new_work(7));
        gate.publish(2);
        assert_eq!(gate.published(), 2);
        gate.publish(3);
        assert!(gate.is_draining(2));
        assert!(!gate.is_draining(3));
        assert!(!gate.admit_new_work(2));
        assert!(gate.admit_new_work(3));
        gate.publish(3);
        assert_eq!(gate.published(), 3);
        gate.begin_drain(4);
        assert!(gate.is_draining(4));
        assert_eq!(gate.published(), 3);
    }

    #[test]
    fn stale_messages_are_only_older_generations() {
        assert!(stale_generation(2, 3));
        assert!(!stale_generation(3, 3));
        assert!(!stale_generation(4, 3));
        assert!(!stale_generation(0, 3));
        assert!(!stale_generation(3, 0));
        let gate = PublishGate::new();
        gate.publish(5);
        assert!(gate.is_stale(4));
        assert!(!gate.is_stale(5));
        assert!(!gate.is_stale(6));
    }

    fn plan(kind: SubgraphKind) -> RuntimePlan {
        RuntimePlan {
            from_generation: 1,
            to_generation: 2,
            added: vec!["plugin/acme".into()],
            kind,
            ..Default::default()
        }
    }

    #[test]
    fn plan_predicates_classify_each_subgraph() {
        let no_op = RuntimePlan {
            from_generation: 1,
            to_generation: 1,
            kind: SubgraphKind::None,
            ..Default::default()
        };
        assert!(no_op.is_no_op());
        assert!(no_op.patches_in_place());
        assert!(!no_op.may_change_prefix());
        assert!(!no_op.affects_sidecars());

        let interceptor = plan(SubgraphKind::InterceptorOnly);
        assert!(interceptor.patches_in_place());
        assert!(!interceptor.may_change_prefix());
        assert!(interceptor.affects_interceptors());
        assert!(!interceptor.affects_ui());

        let ui = plan(SubgraphKind::UiOnly);
        assert!(ui.patches_in_place());
        assert!(!ui.may_change_prefix());
        assert!(ui.affects_ui());
        assert!(!ui.affects_interceptors());

        for kind in [
            SubgraphKind::ProviderOnly,
            SubgraphKind::McpOnly,
            SubgraphKind::Sidecar,
            SubgraphKind::Full,
        ] {
            assert!(plan(kind).may_change_prefix(), "{kind:?}");
        }
        assert!(!plan(SubgraphKind::Sidecar).patches_in_place());
        assert!(!plan(SubgraphKind::Full).patches_in_place());
    }

    #[test]
    fn provider_backend_roll_keeps_the_prefix_byte_stable() {
        let roll = RuntimePlan {
            provider_changed: true,
            kind: SubgraphKind::ProviderOnly,
            ..plan(SubgraphKind::ProviderOnly)
        };
        assert!(!roll.prefix_changed);
        assert!(roll.provider_changed);
        assert!(roll.affects_providers());
        assert!(roll.patches_in_place());
    }
}
