//! Lifecycle registry (contract §18.14): the component states of one published
//! generation, diagnostic-first — doctor and the UI read it, and only activation
//! advances it.

use crate::component_status::ComponentStatus;
use crate::runtime::ComponentState;
use std::collections::BTreeMap;
use std::sync::Mutex;

/// The registry refused to move a component, naming both states so a reader can
/// tell an out-of-order activation from a typo without matching prose.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IllegalTransition {
    pub id: String,
    pub from: ComponentState,
    pub to: ComponentState,
}

impl std::fmt::Display for IllegalTransition {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "extension: illegal lifecycle transition {}: {} -> {}",
            self.id,
            self.from.as_str(),
            self.to.as_str()
        )
    }
}

impl std::error::Error for IllegalTransition {}

fn legal(from: ComponentState, to: ComponentState) -> bool {
    // §18.14 admits edges §11's frozen machine does not: a component already in
    // the state it is told to enter, an inactive component failing before it
    // ever prepares, and a failed one preparing again. The registry states this
    // delta over the frozen matrix; it does not widen the gate itself.
    from == to
        || (from == ComponentState::Inactive && to == ComponentState::Failed)
        || (from == ComponentState::Failed && to == ComponentState::Preparing)
        || from.can_transition_to(to)
}

/// The component states of one generation. Reads hand out copies, so a
/// diagnostic consumer cannot write a state the kernel never admitted.
#[derive(Debug)]
pub struct LifecycleRegistry {
    generation: u64,
    states: Mutex<BTreeMap<String, ComponentStatus>>,
}

impl LifecycleRegistry {
    /// An empty registry bound to `generation`.
    pub fn new(generation: u64) -> Self {
        Self {
            generation,
            states: Mutex::new(BTreeMap::new()),
        }
    }

    /// The generation whose components are tracked.
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// Registers a component as inactive, leaving a known one untouched.
    pub fn ensure(&self, id: &str) {
        if id.is_empty() {
            return;
        }
        let mut states = self.states.lock().expect("lifecycle registry");
        states
            .entry(id.to_owned())
            .or_insert_with(|| ComponentStatus::inactive(id, self.generation));
    }

    /// Advances a component, recording `diagnostic` when there is one to record.
    /// An unknown component starts inactive for this generation, so its first
    /// move is judged from Inactive rather than admitted unexamined.
    pub fn transition(
        &self,
        id: &str,
        next: ComponentState,
        diagnostic: &str,
    ) -> Result<(), IllegalTransition> {
        let mut states = self.states.lock().expect("lifecycle registry");
        let current = states
            .entry(id.to_owned())
            .or_insert_with(|| ComponentStatus::inactive(id, self.generation));
        if !legal(current.state, next) {
            return Err(IllegalTransition {
                id: id.to_owned(),
                from: current.state,
                to: next,
            });
        }
        current.state = next;
        current.updated_at = crate::effectscope::now_rfc3339();
        if !diagnostic.is_empty() {
            current.diagnostics.push(diagnostic.to_owned());
            if next == ComponentState::Failed {
                current.error = diagnostic.to_owned();
            }
        }
        Ok(())
    }

    /// Marks a component failed with the reason it stopped. A component the
    /// machine will not move to Failed keeps its state.
    pub fn fail(&self, id: &str, reason: Option<&str>) -> Result<(), IllegalTransition> {
        self.transition(id, ComponentState::Failed, reason.unwrap_or_default())
    }

    /// One component's status, as of the last admitted transition.
    pub fn status(&self, id: &str) -> Option<ComponentStatus> {
        self.states
            .lock()
            .expect("lifecycle registry")
            .get(id)
            .cloned()
    }

    /// Every component, ordered by id so two reads of one state agree.
    pub fn all(&self) -> Vec<ComponentStatus> {
        self.states
            .lock()
            .expect("lifecycle registry")
            .values()
            .cloned()
            .collect()
    }

    /// How many components the registry holds.
    pub fn len(&self) -> usize {
        self.states.lock().expect("lifecycle registry").len()
    }

    /// Whether nothing has been registered.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_registered_component_starts_inactive_in_the_bound_generation() {
        let registry = LifecycleRegistry::new(3);
        assert_eq!(registry.generation(), 3);
        assert!(registry.is_empty());
        registry.ensure("plugin/acme");
        registry.ensure("plugin/acme");
        registry.ensure("");
        assert_eq!(
            registry.len(),
            1,
            "an unnameable component is not registered"
        );
        let status = registry.status("plugin/acme").expect("registered");
        assert_eq!(status.state, ComponentState::Inactive);
        assert_eq!(status.generation, 3);
        assert!(status.diagnostics.is_empty());
        assert!(registry.status("never-ensured").is_none());
    }

    #[test]
    fn the_frozen_path_advances_and_an_illegal_move_names_both_states() {
        let registry = LifecycleRegistry::new(9);
        for state in [
            ComponentState::Preparing,
            ComponentState::Active,
            ComponentState::Draining,
            ComponentState::Inactive,
        ] {
            registry.transition("mcp/server", state, "").unwrap();
        }
        assert_eq!(
            registry.status("mcp/server").unwrap().state,
            ComponentState::Inactive
        );
        let err = registry
            .transition("mcp/server", ComponentState::Draining, "")
            .expect_err("inactive does not drain");
        assert_eq!(
            err.to_string(),
            "extension: illegal lifecycle transition mcp/server: Inactive -> Draining"
        );
        assert_eq!(err.from, ComponentState::Inactive);
        assert_eq!(err.to, ComponentState::Draining);
        assert_eq!(
            registry.status("mcp/server").unwrap().state,
            ComponentState::Inactive,
            "a refused move leaves the state where it was"
        );
    }

    #[test]
    fn a_component_already_where_it_is_told_and_a_failed_one_preparing_again() {
        let registry = LifecycleRegistry::new(1);
        registry
            .transition("tool/x", ComponentState::Preparing, "")
            .unwrap();
        registry
            .transition("tool/x", ComponentState::Active, "")
            .unwrap();
        registry
            .transition("tool/x", ComponentState::Active, "")
            .unwrap();
        assert_eq!(
            registry.status("tool/x").unwrap().state,
            ComponentState::Active,
            "the same state twice is not a transition"
        );
        registry.fail("tool/x", Some("handshake refused")).unwrap();
        registry
            .transition("tool/x", ComponentState::Preparing, "")
            .unwrap();
        assert_eq!(
            registry.status("tool/x").unwrap().state,
            ComponentState::Preparing,
            "a failed component is re-prepared, never resumed"
        );
        registry.fail("tool/x", None).unwrap();
        let failed = registry.status("tool/x").unwrap();
        assert_eq!(failed.state, ComponentState::Failed);
        assert_eq!(
            failed.error, "handshake refused",
            "a bare fail keeps the reason"
        );
    }

    #[test]
    fn a_recorded_reason_lands_in_the_error_and_the_diagnostics_together() {
        let registry = LifecycleRegistry::new(2);
        registry
            .transition(
                "sidecar/y",
                ComponentState::Preparing,
                "waiting for readiness",
            )
            .unwrap();
        let preparing = registry.status("sidecar/y").unwrap();
        assert!(preparing.error.is_empty(), "a note is not a failure");
        assert_eq!(
            preparing.diagnostics,
            vec!["waiting for readiness".to_owned()]
        );
        registry.fail("sidecar/y", Some("spawn failed")).unwrap();
        let failed = registry.status("sidecar/y").unwrap();
        assert_eq!(failed.error, "spawn failed");
        assert_eq!(failed.diagnostics.len(), 2);
    }

    #[test]
    fn a_reader_cannot_write_a_state_the_kernel_never_admitted() {
        let registry = LifecycleRegistry::new(5);
        registry.ensure("ui/hub");
        let mut copy = registry.status("ui/hub").unwrap();
        copy.state = ComponentState::Active;
        copy.diagnostics.push("injected".into());
        let reread = registry.status("ui/hub").unwrap();
        assert_eq!(reread.state, ComponentState::Inactive);
        assert!(reread.diagnostics.is_empty());
        assert_eq!(registry.all().len(), 1, "a read hands out a copy");
    }

    #[test]
    fn the_registry_admits_exactly_the_documented_matrix_and_no_more() {
        use ComponentState::*;
        let legal: &[(ComponentState, ComponentState)] = &[
            (Inactive, Preparing),
            (Inactive, Failed),
            (Preparing, Active),
            (Preparing, Failed),
            (Preparing, Inactive),
            (Active, Draining),
            (Active, Failed),
            (Draining, Inactive),
            (Draining, Failed),
            (Failed, Inactive),
            (Failed, Preparing),
            // Same-state is legal from every state.
            (Inactive, Inactive),
            (Preparing, Preparing),
            (Active, Active),
            (Draining, Draining),
            (Failed, Failed),
        ];
        for (index, (from, to)) in legal.iter().enumerate() {
            let registry = LifecycleRegistry::new(1);
            let id = format!("legal/{index}");
            seed(&registry, &id, *from);
            registry
                .transition(&id, *to, "")
                .unwrap_or_else(|err| panic!("{from:?} -> {to:?} should be legal: {err}"));
            assert_eq!(registry.status(&id).unwrap().state, *to);
        }

        let illegal: &[(ComponentState, ComponentState)] = &[
            (Inactive, Active),
            (Inactive, Draining),
            (Preparing, Draining),
            (Active, Inactive),
            (Active, Preparing),
            (Draining, Active),
            (Failed, Active),
            (Failed, Draining),
        ];
        for (index, (from, to)) in illegal.iter().enumerate() {
            let registry = LifecycleRegistry::new(1);
            let id = format!("illegal/{index}");
            seed(&registry, &id, *from);
            let err = registry
                .transition(&id, *to, "")
                .expect_err("the registry does not widen the frozen matrix");
            assert_eq!(err.from, *from);
            assert_eq!(err.to, *to);
            assert_eq!(registry.status(&id).unwrap().state, *from);
        }
    }

    fn seed(registry: &LifecycleRegistry, id: &str, state: ComponentState) {
        use ComponentState::*;
        match state {
            Inactive => {}
            Preparing => {
                registry.transition(id, Preparing, "").unwrap();
            }
            Active => {
                registry.transition(id, Preparing, "").unwrap();
                registry.transition(id, Active, "").unwrap();
            }
            Draining => {
                registry.transition(id, Preparing, "").unwrap();
                registry.transition(id, Active, "").unwrap();
                registry.transition(id, Draining, "").unwrap();
            }
            Failed => {
                registry.transition(id, Preparing, "").unwrap();
                registry.fail(id, None).unwrap();
            }
        }
    }

    #[test]
    fn an_unregistered_component_is_judged_from_inactive_and_left_registered() {
        let registry = LifecycleRegistry::new(7);
        let err = registry
            .transition("never-seen", ComponentState::Active, "")
            .expect_err("no component jumps to active");
        assert_eq!(err.from, ComponentState::Inactive);
        assert_eq!(
            registry.all().len(),
            1,
            "the attempt registered what it judged"
        );
        assert!(
            registry
                .status("never-seen")
                .unwrap()
                .diagnostics
                .is_empty()
        );
    }
}
