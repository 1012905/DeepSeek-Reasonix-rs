//! The dependency graph (contract §18.4): the resolved capability graph of one
//! generation, and the deterministic orders activation and drain read from it.

use crate::capability::{Capability, CapabilityKey, Requirement};
use crate::replace::Slot;
use crate::source::{ContributionSource, Scope};
use std::collections::BTreeMap;

/// Why a graph was refused, named by the reason the caller must act on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GraphReason {
    InvalidComponent,
    DuplicateComponent,
    InvalidCapability,
    InvalidRequirement,
    DependencyUnsatisfied,
    DuplicateProvider,
    DependencyCycle,
}

impl GraphReason {
    /// The stable reason token carried in the rendered message.
    pub fn as_str(self) -> &'static str {
        match self {
            GraphReason::InvalidComponent => "invalid_component",
            GraphReason::DuplicateComponent => "duplicate_component",
            GraphReason::InvalidCapability => "invalid_capability",
            GraphReason::InvalidRequirement => "invalid_requirement",
            GraphReason::DependencyUnsatisfied => "dependency_unsatisfied",
            GraphReason::DuplicateProvider => "duplicate_provider",
            GraphReason::DependencyCycle => "dependency_cycle",
        }
    }
}

/// A hard dependency resolution failure. A cycle carries its path; other
/// reasons carry a detail, and the two render differently.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GraphError {
    pub reason: GraphReason,
    pub cycle: Vec<String>,
    pub detail: String,
}

impl GraphError {
    /// A failure naming its detail.
    pub fn new(reason: GraphReason, detail: impl Into<String>) -> Self {
        Self {
            reason,
            cycle: Vec::new(),
            detail: detail.into(),
        }
    }

    /// A failure naming the cycle that caused it.
    pub fn cycle(cycle: Vec<String>) -> Self {
        Self {
            reason: GraphReason::DependencyCycle,
            cycle,
            detail: String::new(),
        }
    }
}

impl std::fmt::Display for GraphError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if !self.cycle.is_empty() {
            return write!(
                f,
                "extension: {}: {}",
                self.reason.as_str(),
                self.cycle.join(" -> ")
            );
        }
        if !self.detail.is_empty() {
            return write!(f, "extension: {}: {}", self.reason.as_str(), self.detail);
        }
        write!(f, "extension: {}", self.reason.as_str())
    }
}

impl std::error::Error for GraphError {}

/// The immutable description of one component; it carries no live handles.
#[derive(Debug, Clone, PartialEq)]
pub struct ComponentDescriptor {
    pub id: String,
    pub source: ContributionSource,
    pub requires: Vec<Requirement>,
    pub provides: Vec<Capability>,
    /// The interception points the component registers at.
    pub intercepts: Vec<String>,
    /// The replacement seams the component claims.
    pub replaces: Vec<Slot>,
    /// Participates in deterministic activation ordering.
    pub priority: i32,
    /// Non-blocking when the component cannot activate.
    pub optional: bool,
}

impl ComponentDescriptor {
    /// A component named by its ID and provenance.
    pub fn new(id: impl Into<String>, source: ContributionSource) -> Self {
        Self {
            id: id.into(),
            source,
            requires: Vec::new(),
            provides: Vec::new(),
            intercepts: Vec::new(),
            replaces: Vec::new(),
            priority: 0,
            optional: false,
        }
    }

    /// A component under one plugin's provenance.
    pub fn plugin(plugin_id: &str) -> Self {
        Self::new(
            format!("plugin/{plugin_id}"),
            ContributionSource::plugin(plugin_id, "1.0.0"),
        )
    }
}

/// The dependency identity that forces a consumer to reload: a fiber UID alone
/// cannot say whether the provider behind a capability changed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ComponentEpoch {
    pub capability_key: CapabilityKey,
    pub provider_component_id: String,
    pub provider_version: String,
    pub provider_schema_hash: String,
}

impl ComponentEpoch {
    /// The stable fingerprint compared across generations.
    pub fn as_str(&self) -> String {
        format!(
            "{}|{}|{}|{}",
            self.capability_key.as_str(),
            self.provider_component_id,
            self.provider_version,
            self.provider_schema_hash
        )
    }
}

/// The resolved capability graph of one generation.
#[derive(Debug, Clone, Default)]
pub struct DependencyGraph {
    pub components: BTreeMap<String, ComponentDescriptor>,
    /// consumer → the providers it depends on.
    pub edges: BTreeMap<String, Vec<String>>,
    /// capability key → the components providing it.
    pub providers: BTreeMap<String, Vec<String>>,
    pub diagnostics: Vec<String>,
}

/// Validates descriptors, resolves requirements, detects required cycles, and
/// records optional-missing diagnostics.
pub fn build_dependency_graph(
    components: &[ComponentDescriptor],
) -> Result<DependencyGraph, GraphError> {
    let mut graph = DependencyGraph::default();
    for c in components {
        if c.id.is_empty() {
            return Err(GraphError::new(
                GraphReason::InvalidComponent,
                "empty component id",
            ));
        }
        if graph.components.contains_key(&c.id) {
            return Err(GraphError::new(
                GraphReason::DuplicateComponent,
                c.id.clone(),
            ));
        }
        for provided in &c.provides {
            provided
                .validate()
                .map_err(|err| GraphError::new(GraphReason::InvalidCapability, err.to_string()))?;
            graph
                .providers
                .entry(provided.key.as_str())
                .or_default()
                .push(c.id.clone());
        }
        for req in &c.requires {
            req.validate()
                .map_err(|err| GraphError::new(GraphReason::InvalidRequirement, err.to_string()))?;
        }
        graph.components.insert(c.id.clone(), c.clone());
    }
    for ids in graph.providers.values_mut() {
        ids.sort();
    }

    for c in components {
        for req in &c.requires {
            let key = req.key.as_str();
            let candidates = graph.providers.get(&key).cloned().unwrap_or_default();
            let matched: Vec<String> = candidates
                .into_iter()
                .filter(|pid| {
                    graph
                        .components
                        .get(pid)
                        .map(|prov| prov.provides.iter().any(|cap| req.satisfied_by(cap)))
                        .unwrap_or(false)
                })
                .collect();
            if matched.is_empty() {
                if req.optional {
                    graph.diagnostics.push(format!(
                        "optional dependency unsatisfied: {} requires {key}",
                        c.id
                    ));
                    continue;
                }
                return Err(GraphError::new(
                    GraphReason::DependencyUnsatisfied,
                    format!("{} requires {key}", c.id),
                ));
            }
            if matched.len() > 1 {
                return Err(GraphError::new(
                    GraphReason::DuplicateProvider,
                    format!("{key}: providers {}", matched.join(", ")),
                ));
            }
            graph
                .edges
                .entry(c.id.clone())
                .or_default()
                .push(matched[0].clone());
        }
        if let Some(edges) = graph.edges.get_mut(&c.id) {
            edges.sort();
        }
    }

    if let Some(cycle) = detect_required_cycle(&graph) {
        return Err(GraphError::cycle(cycle));
    }
    graph.diagnostics.sort();
    Ok(graph)
}

impl DependencyGraph {
    /// The deterministic topological activation order: providers first.
    pub fn activate_order(&self) -> Vec<String> {
        self.topo_order(false)
    }

    /// The reverse topological drain order.
    pub fn drain_order(&self) -> Vec<String> {
        self.topo_order(true)
    }

    /// The epoch a consumer should pin for one requirement.
    pub fn epoch_for(&self, consumer: &str, req: &Requirement) -> Option<ComponentEpoch> {
        for pid in self.edges.get(consumer).map(Vec::as_slice).unwrap_or(&[]) {
            let Some(cap) = self
                .components
                .get(pid)
                .and_then(|prov| prov.provides.iter().find(|cap| req.satisfied_by(cap)))
            else {
                continue;
            };
            return Some(ComponentEpoch {
                capability_key: cap.key.clone(),
                provider_component_id: pid.clone(),
                provider_version: cap.version.clone(),
                provider_schema_hash: cap.schema_hash.clone(),
            });
        }
        None
    }

    fn topo_order(&self, reverse: bool) -> Vec<String> {
        let mut indegree: BTreeMap<&str, usize> =
            self.components.keys().map(|id| (id.as_str(), 0)).collect();
        let mut consumers_of: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
        for (consumer, providers) in &self.edges {
            if let Some(slot) = indegree.get_mut(consumer.as_str()) {
                *slot = providers.len();
            }
            for provider in providers {
                consumers_of
                    .entry(provider.as_str())
                    .or_default()
                    .push(consumer.as_str());
            }
        }
        for list in consumers_of.values_mut() {
            list.sort_unstable();
            list.dedup();
        }

        let mut ready: Vec<&str> = indegree
            .iter()
            .filter(|(_, degree)| **degree == 0)
            .map(|(id, _)| *id)
            .collect();
        ready.sort_by(|a, b| self.component_less(a, b));

        let mut order: Vec<String> = Vec::new();
        while !ready.is_empty() {
            let node = ready.remove(0);
            order.push(node.to_owned());
            let mut became_ready = false;
            if let Some(dependents) = consumers_of.get(node) {
                for dependent in dependents.iter().copied() {
                    if let Some(slot) = indegree.get_mut(dependent) {
                        if *slot > 0 {
                            *slot -= 1;
                        }
                        if *slot == 0 {
                            ready.push(dependent);
                            became_ready = true;
                        }
                    }
                }
            }
            if became_ready {
                ready.sort_by(|a, b| self.component_less(a, b));
            }
        }
        if reverse {
            order.reverse();
        }
        order
    }

    /// The fixed component order: dependency depth, then scope rank, then
    /// priority, then the canonical ID, so the result cannot depend on input
    /// order.
    fn component_less(&self, a: &str, b: &str) -> std::cmp::Ordering {
        let rank_a = self.dependency_rank(a);
        let rank_b = self.dependency_rank(b);
        if rank_a != rank_b {
            return rank_a.cmp(&rank_b);
        }
        let scope_a = self.scope_rank(a);
        let scope_b = self.scope_rank(b);
        if scope_a != scope_b {
            return scope_b.cmp(&scope_a);
        }
        let priority_a = self.priority(a);
        let priority_b = self.priority(b);
        if priority_a != priority_b {
            return priority_b.cmp(&priority_a);
        }
        a.cmp(b)
    }

    fn descriptor(&self, id: &str) -> Option<&ComponentDescriptor> {
        self.components.get(id)
    }

    fn scope_rank(&self, id: &str) -> i32 {
        self.descriptor(id)
            .map(|c| c.source.scope.tier_rank())
            .unwrap_or_else(|| Scope::default().tier_rank())
    }

    fn priority(&self, id: &str) -> i32 {
        self.descriptor(id).map(|c| c.priority).unwrap_or(0)
    }

    /// The depth of a component's transitive providers.
    fn dependency_rank(&self, id: &str) -> i32 {
        let mut seen: Vec<&str> = Vec::new();
        self.rank_walk(id, &mut seen)
    }

    fn rank_walk<'a>(&'a self, id: &'a str, seen: &mut Vec<&'a str>) -> i32 {
        if seen.contains(&id) {
            return 0;
        }
        seen.push(id);
        let mut depth = 0;
        for provider in self.edges.get(id).map(Vec::as_slice).unwrap_or(&[]) {
            let next = self.rank_walk(provider, seen) + 1;
            if next > depth {
                depth = next;
            }
        }
        seen.pop();
        depth
    }
}

/// The first cycle found by a DFS over sorted node ids, as its path.
fn detect_required_cycle(graph: &DependencyGraph) -> Option<Vec<String>> {
    #[derive(PartialEq)]
    enum Mark {
        White,
        Gray,
        Black,
    }
    let mut color: BTreeMap<&str, Mark> = graph
        .components
        .keys()
        .map(|id| (id.as_str(), Mark::White))
        .collect();
    let mut stack: Vec<&str> = Vec::new();

    fn dfs<'a>(
        graph: &'a DependencyGraph,
        node: &'a str,
        color: &mut BTreeMap<&'a str, Mark>,
        stack: &mut Vec<&'a str>,
    ) -> Option<Vec<String>> {
        color.insert(node, Mark::Gray);
        stack.push(node);
        for next in graph.edges.get(node).map(Vec::as_slice).unwrap_or(&[]) {
            match color.get(next.as_str()) {
                Some(Mark::Gray) => {
                    let mut cycle: Vec<String> = Vec::new();
                    for id in stack.iter().rev() {
                        cycle.insert(0, (*id).to_owned());
                        if *id == *next {
                            break;
                        }
                    }
                    cycle.push((*next).to_owned());
                    return Some(cycle);
                }
                Some(Mark::White) | None => {
                    if let Some(cycle) = dfs(graph, next, color, stack) {
                        return Some(cycle);
                    }
                }
                Some(Mark::Black) => {}
            }
        }
        stack.pop();
        color.insert(node, Mark::Black);
        None
    }

    for id in graph.components.keys() {
        if color.get(id.as_str()) == Some(&Mark::White)
            && let Some(cycle) = dfs(graph, id.as_str(), &mut color, &mut stack)
        {
            return Some(cycle);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capability::CapabilityKey;

    fn source(scope: &str) -> ContributionSource {
        ContributionSource::new(Scope::new(scope), "unit")
    }

    fn capability(namespace: &str, kind: &str, id: &str) -> Capability {
        Capability {
            schema_hash: if crate::capability::kind_requires_schema_hash(kind) {
                format!("sha256:{id}")
            } else {
                String::new()
            },
            ..Capability::new(CapabilityKey::new(namespace, kind, id), "1.0.0")
        }
    }

    #[test]
    fn an_empty_or_duplicate_component_id_is_refused_by_name() {
        let err =
            build_dependency_graph(&[ComponentDescriptor::new("", source("project"))]).unwrap_err();
        assert_eq!(err.reason, GraphReason::InvalidComponent);
        assert_eq!(
            err.to_string(),
            "extension: invalid_component: empty component id"
        );

        let dup = build_dependency_graph(&[
            ComponentDescriptor::new("a", source("project")),
            ComponentDescriptor::new("a", source("global")),
        ])
        .unwrap_err();
        assert_eq!(dup, GraphError::new(GraphReason::DuplicateComponent, "a"));
        assert_eq!(dup.to_string(), "extension: duplicate_component: a");
    }

    #[test]
    fn a_malformed_capability_or_requirement_fails_before_resolution() {
        let mut no_version = capability("acme", "hook", "h");
        no_version.version = "not.a.version".into();
        let provider = ComponentDescriptor {
            provides: vec![no_version],
            ..ComponentDescriptor::new("acme", source("plugin"))
        };
        let err = build_dependency_graph(&[provider]).unwrap_err();
        assert_eq!(err.reason, GraphReason::InvalidCapability);
        assert_eq!(
            err.to_string(),
            "extension: invalid_capability: capability acme/hook/h: invalid version \"not.a.version\""
        );

        let consumer = ComponentDescriptor {
            requires: vec![Requirement {
                key: CapabilityKey::new("acme", "hook", " "),
                ..Default::default()
            }],
            ..ComponentDescriptor::new("consumer", source("project"))
        };
        assert_eq!(
            build_dependency_graph(&[consumer]).unwrap_err().reason,
            GraphReason::InvalidRequirement
        );
    }

    #[test]
    fn a_required_dependency_must_be_met_and_an_optional_one_is_a_note() {
        let provider = ComponentDescriptor {
            provides: vec![capability("acme", "tool", "run")],
            ..ComponentDescriptor::plugin("acme")
        };
        let mut required = Requirement::new(CapabilityKey::new("acme", "tool", "run"));
        required.version = "2.0.0".into();
        let consumer = ComponentDescriptor {
            requires: vec![required.clone()],
            ..ComponentDescriptor::new("consumer", source("project"))
        };
        let err = build_dependency_graph(&[provider.clone(), consumer.clone()]).unwrap_err();
        assert_eq!(err.reason, GraphReason::DependencyUnsatisfied);
        assert_eq!(
            err.to_string(),
            "extension: dependency_unsatisfied: consumer requires acme/tool/run"
        );

        required.optional = true;
        let relaxed = ComponentDescriptor {
            requires: vec![required],
            ..consumer
        };
        let graph = build_dependency_graph(&[provider, relaxed]).unwrap();
        assert_eq!(
            graph.diagnostics,
            vec!["optional dependency unsatisfied: consumer requires acme/tool/run"]
        );
        assert!(
            graph
                .edges
                .get("consumer")
                .map(Vec::is_empty)
                .unwrap_or(true)
        );
    }

    #[test]
    fn two_providers_of_one_key_without_selection_is_refused() {
        let one = ComponentDescriptor {
            provides: vec![capability("acme", "tool", "run")],
            ..ComponentDescriptor::new("one", source("plugin"))
        };
        let two = ComponentDescriptor {
            provides: vec![capability("acme", "tool", "run")],
            ..ComponentDescriptor::new("two", source("plugin"))
        };
        let consumer = ComponentDescriptor {
            requires: vec![Requirement::new(CapabilityKey::new("acme", "tool", "run"))],
            ..ComponentDescriptor::new("consumer", source("project"))
        };
        let err = build_dependency_graph(&[one, two, consumer]).unwrap_err();
        assert_eq!(err.reason, GraphReason::DuplicateProvider);
        assert_eq!(
            err.to_string(),
            "extension: duplicate_provider: acme/tool/run: providers one, two"
        );
    }

    #[test]
    fn a_cycle_names_its_path() {
        let key_a = CapabilityKey::new("acme", "tool", "a");
        let key_b = CapabilityKey::new("acme", "tool", "b");
        let first = ComponentDescriptor {
            provides: vec![capability("acme", "tool", "a")],
            requires: vec![Requirement::new(key_b.clone())],
            ..ComponentDescriptor::new("first", source("plugin"))
        };
        let second = ComponentDescriptor {
            provides: vec![capability("acme", "tool", "b")],
            requires: vec![Requirement::new(key_a)],
            ..ComponentDescriptor::new("second", source("plugin"))
        };
        let err = build_dependency_graph(&[first, second]).unwrap_err();
        assert_eq!(err.reason, GraphReason::DependencyCycle);
        assert_eq!(
            err.to_string(),
            "extension: dependency_cycle: first -> second -> first"
        );
    }

    #[test]
    fn the_order_is_stable_across_runs_and_reversed_for_drain() {
        let core = ComponentDescriptor {
            provides: vec![capability("acme", "tool", "run")],
            ..ComponentDescriptor::new("core", source("builtin"))
        };
        let bridge = ComponentDescriptor {
            provides: vec![capability("acme", "tool", "bridge")],
            requires: vec![Requirement::new(CapabilityKey::new("acme", "tool", "run"))],
            ..ComponentDescriptor::new("bridge", source("plugin"))
        };
        let edge = ComponentDescriptor {
            requires: vec![Requirement::new(CapabilityKey::new(
                "acme", "tool", "bridge",
            ))],
            ..ComponentDescriptor::new("edge", source("project"))
        };
        let forward =
            build_dependency_graph(&[core.clone(), bridge.clone(), edge.clone()]).unwrap();
        let shuffled = build_dependency_graph(&[edge, bridge, core]).unwrap();
        assert_eq!(forward.activate_order(), vec!["core", "bridge", "edge"]);
        assert_eq!(forward.activate_order(), shuffled.activate_order());
        assert_eq!(forward.drain_order(), vec!["edge", "bridge", "core"]);
    }

    #[test]
    fn a_deeper_component_waits_and_higher_scope_wins_the_ties() {
        let deep = ComponentDescriptor {
            provides: vec![capability("acme", "tool", "run")],
            ..ComponentDescriptor::new("deep", source("plugin"))
        };
        let mut high_priority = ComponentDescriptor {
            requires: vec![Requirement::new(CapabilityKey::new("acme", "tool", "run"))],
            priority: 40,
            ..ComponentDescriptor::new("high", source("global"))
        };
        let low = ComponentDescriptor {
            requires: vec![Requirement::new(CapabilityKey::new("acme", "tool", "run"))],
            priority: 10,
            ..ComponentDescriptor::new("low", source("global"))
        };
        high_priority.source.scope = Scope::new("project");
        let graph = build_dependency_graph(&[deep, high_priority, low]).unwrap();
        assert_eq!(graph.activate_order()[0], "deep");
        assert_eq!(
            graph.activate_order()[1..],
            ["high", "low"],
            "project outranks global, and priority breaks the remaining ties"
        );
    }

    #[test]
    fn the_epoch_names_the_provider_version_and_schema_behind_a_requirement() {
        let provided = Capability {
            schema_hash: "sha256:abc".into(),
            ..capability("acme", "tool", "run")
        };
        let provider = ComponentDescriptor {
            provides: vec![provided],
            ..ComponentDescriptor::plugin("acme")
        };
        let consumer = ComponentDescriptor {
            requires: vec![Requirement::new(CapabilityKey::new("acme", "tool", "run"))],
            ..ComponentDescriptor::new("consumer", source("project"))
        };
        let graph = build_dependency_graph(&[provider, consumer]).unwrap();
        let epoch = graph
            .epoch_for(
                "consumer",
                &Requirement::new(CapabilityKey::new("acme", "tool", "run")),
            )
            .expect("the provider is pinned");
        assert_eq!(epoch.as_str(), "acme/tool/run|plugin/acme|1.0.0|sha256:abc");
        assert!(
            graph
                .epoch_for(
                    "consumer",
                    &Requirement::new(CapabilityKey::new("acme", "tool", "gone"))
                )
                .is_none()
        );
    }
}
