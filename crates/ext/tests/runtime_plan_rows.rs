//! Runtime plan diffing and subgraph classification (contract §18.3), row
//! EXT-020: two frozen graphs compared component by component, with the narrowest
//! rebuild subgraph the change touches.

use reasonix_ext::capability::{Capability, CapabilityKey, Requirement};
use reasonix_ext::dependency::{ComponentDescriptor, DependencyGraph, build_dependency_graph};
use reasonix_ext::runtimeplan::{SubgraphKind, diff_runtime_plan};
use reasonix_ext::source::{ContributionSource, Scope};

fn capability(ns: &str, kind: &str, id: &str, version: &str, hash: &str) -> Capability {
    Capability {
        key: CapabilityKey::new(ns, kind, id),
        version: version.into(),
        schema_hash: hash.into(),
    }
}

fn requirement(ns: &str, kind: &str, id: &str, range: &str, optional: bool) -> Requirement {
    Requirement {
        key: CapabilityKey::new(ns, kind, id),
        version_range: range.into(),
        optional,
        ..Default::default()
    }
}

fn plugin_source(plugin_id: &str, version: &str) -> ContributionSource {
    ContributionSource {
        scope: Scope::new("plugin"),
        plugin_id: plugin_id.into(),
        version: version.into(),
        ..Default::default()
    }
}

fn graph(components: &[ComponentDescriptor]) -> DependencyGraph {
    build_dependency_graph(components).expect("the test descriptors resolve")
}

#[test]
fn an_unchanged_graph_is_a_no_op_plan() {
    let g = graph(&[ComponentDescriptor {
        provides: vec![capability("reasonix", "provider", "p", "1.0.0", "sha256:p")],
        ..ComponentDescriptor::new("host", ContributionSource::default())
    }]);
    let plan = diff_runtime_plan(Some(&g), Some(&g), 1, 2);
    assert!(plan.is_no_op());
    assert!(!plan.prefix_changed);
    assert!(!plan.provider_changed);
    assert!(!plan.may_change_prefix());
    assert_eq!(plan.unchanged, vec!["host".to_owned()]);
    assert_eq!(plan.kind, SubgraphKind::None);
}

#[test]
fn a_provider_version_bump_reloads_the_provider_and_its_consumer() {
    let from = graph(&[
        ComponentDescriptor {
            provides: vec![capability("reasonix", "provider", "p", "1.0.0", "sha256:a")],
            ..ComponentDescriptor::new("host", ContributionSource::default())
        },
        ComponentDescriptor {
            requires: vec![requirement("reasonix", "provider", "p", ">=1.0.0", false)],
            ..ComponentDescriptor::new("consumer", ContributionSource::default())
        },
    ]);
    let to = graph(&[
        ComponentDescriptor {
            provides: vec![capability("reasonix", "provider", "p", "1.1.0", "sha256:b")],
            ..ComponentDescriptor::new("host", ContributionSource::default())
        },
        ComponentDescriptor {
            requires: vec![requirement("reasonix", "provider", "p", ">=1.0.0", false)],
            ..ComponentDescriptor::new("consumer", ContributionSource::default())
        },
    ]);
    let plan = diff_runtime_plan(Some(&from), Some(&to), 1, 2);
    assert!(!plan.is_no_op());
    assert!(
        !plan.prefix_changed,
        "graph diff cannot report an observed prefix change"
    );
    assert!(plan.provider_changed);
    assert!(plan.may_change_prefix());
    assert!(plan.reloaded.contains(&"host".to_owned()));
    assert!(plan.reloaded.contains(&"consumer".to_owned()));
}

#[test]
fn a_removed_provider_is_still_visible_to_provider_diagnostics() {
    let from = graph(&[ComponentDescriptor {
        provides: vec![capability("plugin/p", "provider", "x", "1.0.0", "sha256:a")],
        ..ComponentDescriptor::new("plugin/p", ContributionSource::default())
    }]);
    let to = graph(&[]);
    let plan = diff_runtime_plan(Some(&from), Some(&to), 1, 2);
    assert_eq!(plan.kind, SubgraphKind::ProviderOnly);
    assert!(plan.provider_changed);
    assert!(!plan.prefix_changed);
}

#[test]
fn an_mcp_schema_change_forces_a_full_rebuild() {
    let from = graph(&[ComponentDescriptor {
        provides: vec![capability("plugin/m", "mcp", "server", "1.0.0", "sha256:a")],
        ..ComponentDescriptor::new("plugin/m", ContributionSource::default())
    }]);
    let to = graph(&[ComponentDescriptor {
        provides: vec![capability("plugin/m", "mcp", "server", "1.0.0", "sha256:b")],
        ..ComponentDescriptor::new("plugin/m", ContributionSource::default())
    }]);
    let plan = diff_runtime_plan(Some(&from), Some(&to), 1, 2);
    assert_eq!(plan.kind, SubgraphKind::Full);
    assert!(!plan.provider_changed);
}

#[test]
fn an_mcp_backend_roll_with_the_same_schema_stays_narrow() {
    let from = graph(&[ComponentDescriptor {
        source: plugin_source("m", "1.0.0"),
        provides: vec![capability(
            "plugin/m",
            "mcp",
            "server",
            "1.0.0",
            "sha256:stable",
        )],
        ..ComponentDescriptor::new("plugin/m", ContributionSource::default())
    }]);
    let to = graph(&[ComponentDescriptor {
        source: plugin_source("m", "1.0.1"),
        provides: vec![capability(
            "plugin/m",
            "mcp",
            "server",
            "1.0.0",
            "sha256:stable",
        )],
        ..ComponentDescriptor::new("plugin/m", ContributionSource::default())
    }]);
    let plan = diff_runtime_plan(Some(&from), Some(&to), 1, 2);
    assert_eq!(plan.kind, SubgraphKind::McpOnly);
    assert!(!plan.prefix_changed);
    assert!(!plan.provider_changed);
}

#[test]
fn added_and_removed_components_are_sorted_lists() {
    let from = graph(&[ComponentDescriptor::new("a", ContributionSource::default())]);
    let to = graph(&[ComponentDescriptor::new("b", ContributionSource::default())]);
    let plan = diff_runtime_plan(Some(&from), Some(&to), 1, 2);
    assert_eq!(plan.added, vec!["b".to_owned()]);
    assert_eq!(plan.removed, vec!["a".to_owned()]);
}

#[test]
fn only_interceptor_contributions_moving_is_an_interceptor_only_plan() {
    let from = graph(&[ComponentDescriptor {
        intercepts: vec!["tool.before".into()],
        ..ComponentDescriptor::new("plugin/a", ContributionSource::default())
    }]);
    let to = graph(&[ComponentDescriptor {
        intercepts: vec!["tool.before".into(), "tool.after".into()],
        provides: vec![Capability::new(
            CapabilityKey::new("plugin/a", "interceptors", "default"),
            "1.0.0",
        )],
        ..ComponentDescriptor::new("plugin/a", ContributionSource::default())
    }]);
    let plan = diff_runtime_plan(Some(&from), Some(&to), 1, 2);
    assert_eq!(plan.kind, SubgraphKind::InterceptorOnly);
    assert!(!plan.may_change_prefix());
    assert!(plan.affects_interceptors());
}

#[test]
fn a_provider_capability_moving_is_a_provider_only_plan() {
    let from = graph(&[ComponentDescriptor {
        provides: vec![capability("plugin/p", "provider", "x", "1.0.0", "sha256:a")],
        ..ComponentDescriptor::new("plugin/p", ContributionSource::default())
    }]);
    let to = graph(&[ComponentDescriptor {
        provides: vec![capability("plugin/p", "provider", "x", "1.1.0", "sha256:b")],
        ..ComponentDescriptor::new("plugin/p", ContributionSource::default())
    }]);
    let plan = diff_runtime_plan(Some(&from), Some(&to), 1, 2);
    assert_eq!(plan.kind, SubgraphKind::ProviderOnly);
    assert!(plan.affects_providers());
    assert!(plan.may_change_prefix());
    assert!(plan.provider_changed);
    assert!(!plan.prefix_changed);
}

#[test]
fn activation_order_follows_the_target_graph_and_drain_order_the_old_one() {
    let provider = ComponentDescriptor {
        provides: vec![capability("acme", "tool", "run", "1.0.0", "sha256:t")],
        ..ComponentDescriptor::new("core", ContributionSource::default())
    };
    let consumer = ComponentDescriptor {
        requires: vec![requirement("acme", "tool", "run", "", false)],
        ..ComponentDescriptor::new("edge", ContributionSource::default())
    };
    let from = graph(&[provider.clone(), consumer.clone()]);
    let to = graph(&[provider.clone()]);
    let plan = diff_runtime_plan(Some(&from), Some(&to), 1, 2);
    assert_eq!(plan.activate_order, vec!["core".to_owned()]);
    assert_eq!(plan.drain_order, vec!["edge".to_owned()]);
    assert_eq!(plan.removed, vec!["edge".to_owned()]);
}
