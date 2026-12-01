//! RuntimePlan and subgraph classification (contract §18.3): the old → new
//! generation transition as a deterministic set of component changes, and the
//! narrowest rebuild subgraph it touches.
//!
//! `prefix_changed` and `provider_changed` are observed post-build facts the
//! boot path sets after comparing frozen snapshots; graph diffing alone cannot
//! prove provider-visible byte changes.

use crate::capability::PLUGIN_REF_PREFIX;
use crate::dependency::{ComponentDescriptor, DependencyGraph};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// Which assembly subgraph a plan touches, so rebuild can skip unaffected work
/// (tools/prompt, interceptors, UI, MCP).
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
#[derive(Debug, Clone, Default)]
pub struct RuntimePlan {
    pub from_generation: u64,
    pub to_generation: u64,
    pub added: Vec<String>,
    pub removed: Vec<String>,
    pub reloaded: Vec<String>,
    pub unchanged: Vec<String>,
    /// Activation order taken from the target graph: providers first.
    pub activate_order: Vec<String>,
    /// Removed and reloaded components, in the old graph's reverse drain order.
    pub drain_order: Vec<String>,
    /// Set after a build compares the two frozen prefixes' cache hashes.
    pub prefix_changed: bool,
    /// Whether any changed component provided a provider capability on either
    /// side of the transition; looking at both graphs keeps removal visible.
    pub provider_changed: bool,
    pub kind: SubgraphKind,
    /// The resolved target graph; absent for a pure no-op plan.
    pub graph: Option<DependencyGraph>,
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

/// Compares two graphs and produces a deterministic plan. `from` may be absent
/// (cold start). `prefix_changed` stays false here because graph identity cannot
/// prove provider-visible byte changes; boot observes it after the next snapshot
/// has been frozen.
pub fn diff_runtime_plan(
    from: Option<&DependencyGraph>,
    to: Option<&DependencyGraph>,
    from_gen: u64,
    to_gen: u64,
) -> RuntimePlan {
    let mut plan = RuntimePlan {
        from_generation: from_gen,
        to_generation: to_gen,
        graph: to.cloned(),
        ..Default::default()
    };
    let Some(to) = to else {
        return plan;
    };

    let from_ids: BTreeMap<String, ComponentDescriptor> = from
        .map(|graph| graph.components.clone())
        .unwrap_or_default();

    let mut added = Vec::new();
    let mut removed = Vec::new();
    let mut reloaded = Vec::new();
    let mut unchanged = Vec::new();

    for (id, neo) in &to.components {
        match from_ids.get(id) {
            Some(old) => {
                if component_identity_changed(old, neo) || epochs_changed(from, Some(to), id) {
                    reloaded.push(id.clone());
                } else {
                    unchanged.push(id.clone());
                }
            }
            None => added.push(id.clone()),
        }
    }
    for id in from_ids.keys() {
        if !to.components.contains_key(id) {
            removed.push(id.clone());
        }
    }

    added.sort();
    removed.sort();
    reloaded.sort();
    unchanged.sort();
    plan.added = added;
    plan.removed = removed;
    plan.reloaded = reloaded;
    plan.unchanged = unchanged;

    plan.activate_order = to.activate_order();

    let drain_set: BTreeSet<&String> = plan.removed.iter().chain(plan.reloaded.iter()).collect();
    match from {
        Some(from) => {
            for id in from.drain_order() {
                if drain_set.contains(&id) {
                    plan.drain_order.push(id);
                }
            }
        }
        None => {
            plan.drain_order.extend(plan.removed.iter().cloned());
            plan.drain_order.extend(plan.reloaded.iter().cloned());
        }
    }

    plan.kind = classify_subgraph(&plan, from, Some(to));
    plan.provider_changed = changed_components_provide_kind(&plan, from, Some(to), "provider");
    plan
}

/// Whether two descriptors name the same component identity: same priority and
/// optionality, same source key and version, same intercepts and replaces, and
/// per-entry matching capability and requirement identities.
pub fn component_identity_changed(a: &ComponentDescriptor, b: &ComponentDescriptor) -> bool {
    if a.priority != b.priority || a.optional != b.optional {
        return true;
    }
    if a.source.key() != b.source.key() || a.source.version != b.source.version {
        return true;
    }
    if a.intercepts != b.intercepts || a.replaces != b.replaces {
        return true;
    }
    if a.provides.len() != b.provides.len() || a.requires.len() != b.requires.len() {
        return true;
    }
    for (left, right) in a.provides.iter().zip(b.provides.iter()) {
        if left.canonical_hash() != right.canonical_hash() {
            return true;
        }
    }
    for (left, right) in a.requires.iter().zip(b.requires.iter()) {
        if left.key != right.key
            || left.version != right.version
            || left.version_range != right.version_range
            || left.schema_hash != right.schema_hash
            || left.optional != right.optional
        {
            return true;
        }
    }
    false
}

/// Whether a component's requirement epochs resolved differently between the
/// two graphs, which forces a reload even when the descriptor itself matches.
pub fn epochs_changed(
    from: Option<&DependencyGraph>,
    to: Option<&DependencyGraph>,
    id: &str,
) -> bool {
    let (Some(from), Some(to)) = (from, to) else {
        return false;
    };
    let Some(component) = to.components.get(id) else {
        return false;
    };
    for req in &component.requires {
        let left = from.epoch_for(id, req);
        let right = to.epoch_for(id, req);
        match (left, right) {
            (None, None) => {}
            (Some(_), None) | (None, Some(_)) => return true,
            (Some(left), Some(right)) => {
                if left.as_str() != right.as_str() {
                    return true;
                }
            }
        }
    }
    false
}

/// Classifies the changed components' provides/intercepts into the narrowest
/// rebuild subgraph.
pub fn classify_subgraph(
    plan: &RuntimePlan,
    from: Option<&DependencyGraph>,
    to: Option<&DependencyGraph>,
) -> SubgraphKind {
    if plan.is_no_op() {
        return SubgraphKind::None;
    }

    let mut has_interceptor = false;
    let mut has_provider = false;
    let mut has_ui = false;
    let mut has_mcp = false;
    let mut has_other = false;
    let mut mcp_schema_changed = false;

    let changed: Vec<&String> = plan
        .added
        .iter()
        .chain(plan.removed.iter())
        .chain(plan.reloaded.iter())
        .collect();

    for id in changed {
        let old_desc = from.and_then(|graph| graph.components.get(id));
        let new_desc = to.and_then(|graph| graph.components.get(id));

        mcp_schema_changed |= mcp_capability_schema_changed(old_desc, new_desc);

        let mut component_classified = false;
        for desc in [old_desc, new_desc].into_iter().flatten() {
            if !desc.intercepts.is_empty() || !desc.replaces.is_empty() {
                has_interceptor = true;
                component_classified = true;
            }
            for capability in &desc.provides {
                match capability.key.kind.trim().to_lowercase().as_str() {
                    "provider" => {
                        has_provider = true;
                        component_classified = true;
                    }
                    "ui" | "uiaction" => {
                        has_ui = true;
                        component_classified = true;
                    }
                    "mcp" | "mcpserver" => {
                        has_mcp = true;
                        component_classified = true;
                    }
                    "interceptors" | "strategies" => {
                        has_interceptor = true;
                        component_classified = true;
                    }
                    other if !other.is_empty() => {
                        has_other = true;
                        component_classified = true;
                    }
                    _ => {}
                }
            }
        }
        // Plugin components with empty provides still count as sidecar.
        if id.starts_with(PLUGIN_REF_PREFIX) && !component_classified {
            has_other = true;
        }
    }

    // An MCP backend roll may stay narrow only while its declared schema shape
    // is unchanged. Added/removed/renamed schemas need a full snapshot rebuild
    // so provider-visible tool bytes cannot remain stale.
    if mcp_schema_changed {
        return SubgraphKind::Full;
    }

    let kinds =
        has_interceptor as u8 + has_provider as u8 + has_ui as u8 + has_mcp as u8 + has_other as u8;

    if kinds > 1 {
        return if has_other {
            SubgraphKind::Full
        } else {
            SubgraphKind::Sidecar
        };
    }

    match () {
        _ if has_interceptor => SubgraphKind::InterceptorOnly,
        _ if has_provider => SubgraphKind::ProviderOnly,
        _ if has_ui => SubgraphKind::UiOnly,
        _ if has_mcp => SubgraphKind::McpOnly,
        _ => SubgraphKind::Full,
    }
}

fn graph_component<'a>(
    graph: Option<&'a DependencyGraph>,
    id: &str,
) -> Option<&'a ComponentDescriptor> {
    graph.and_then(|g| g.components.get(id))
}

fn changed_components_provide_kind(
    plan: &RuntimePlan,
    from: Option<&DependencyGraph>,
    to: Option<&DependencyGraph>,
    kind: &str,
) -> bool {
    if plan.is_no_op() {
        return false;
    }
    let changed: Vec<&String> = plan
        .added
        .iter()
        .chain(plan.removed.iter())
        .chain(plan.reloaded.iter())
        .collect();
    for id in changed {
        for desc in [graph_component(from, id), graph_component(to, id)]
            .into_iter()
            .flatten()
        {
            for capability in &desc.provides {
                if capability.key.kind.trim().eq_ignore_ascii_case(kind) {
                    return true;
                }
            }
        }
    }
    false
}

fn mcp_capability_schema_changed(
    old_desc: Option<&ComponentDescriptor>,
    new_desc: Option<&ComponentDescriptor>,
) -> bool {
    let old_shape = mcp_capability_shape(old_desc);
    let new_shape = mcp_capability_shape(new_desc);
    if old_shape.len() != new_shape.len() {
        return !old_shape.is_empty() || !new_shape.is_empty();
    }
    for (key, old_hash) in &old_shape {
        match new_shape.get(key) {
            Some(new_hash) if new_hash == old_hash => {}
            _ => return true,
        }
    }
    false
}

fn mcp_capability_shape(desc: Option<&ComponentDescriptor>) -> BTreeMap<String, String> {
    let Some(desc) = desc else {
        return BTreeMap::new();
    };
    let mut shape = BTreeMap::new();
    for capability in &desc.provides {
        match capability.key.kind.trim().to_lowercase().as_str() {
            "mcp" | "mcpserver" => {
                shape.insert(
                    capability.key.as_str(),
                    capability.schema_hash.trim().to_owned(),
                );
            }
            _ => {}
        }
    }
    shape
}

#[cfg(test)]
mod tests {
    use super::*;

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
