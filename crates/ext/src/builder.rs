//! The builder pipeline (contract §18.1): Discover → Parse → Validate →
//! Resolve → Assemble → Freeze → Activate, linear so every contributor sees
//! the same rules and every consumer reads the same frozen result.

use crate::capability::split_provider_ref;
use crate::catalog::{
    Catalog, ConflictError, Contribution, ContributionKind, KIND_INTERCEPTOR, KIND_PROVIDER,
    KIND_TOOL, MCP_NAME_PREFIX, Payload, ToolSchema, split_mcp_name,
};
use crate::contributor::Contributor;
use crate::intercept::{known_interceptor_point, sort_interceptors, validate_priority};
use crate::replace::{ClaimError, ReplaceClaims, Slot};
use crate::runtimeset::RuntimeSet;
use crate::snapshot::RuntimeSnapshot;
use crate::source::ContributionSource;
use std::collections::BTreeMap;

/// How resolution treats a same-tier canonical ID claimed by distinct sources.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ConflictPolicy {
    /// A dispute aborts the build: a package must never silently override
    /// another package's capability.
    #[default]
    Fail,
    /// The deterministic winner is kept and the dispute is recorded on the
    /// snapshot's diagnostics. Malformed contributions still fail validation,
    /// and slot disputes still fail resolution, under both policies.
    Collect,
}

/// Binds live resources to a freshly frozen snapshot. An activator observes the
/// snapshot; it may not mutate it.
pub type Activator = Box<dyn FnMut(&RuntimeSnapshot) -> Result<Option<RuntimeSet>, String> + Send>;

/// Why a contribution was rejected, in the terms a manifest author can act on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ValidationReason {
    UnknownKind,
    EmptyId,
    IdContainsWhitespace,
    UnknownScope(String),
    ToolIdNotLowercase,
    MalformedMcpName,
    McpOutsideNamespace,
    /// The payload is none of the shapes the assembler can render.
    UnrenderableToolPayload,
    NotAProviderRef,
    UnknownInterceptorPoint,
    /// The priority is outside the frozen window, carrying the checked value.
    PriorityOutOfRange(i32),
}

impl ValidationReason {
    fn message(&self) -> String {
        match self {
            ValidationReason::UnknownKind => "unknown kind".into(),
            ValidationReason::EmptyId => "empty ID".into(),
            ValidationReason::IdContainsWhitespace => "ID contains whitespace".into(),
            ValidationReason::UnknownScope(scope) => format!("unknown scope {scope:?}"),
            ValidationReason::ToolIdNotLowercase => "tool IDs must be lowercase".into(),
            ValidationReason::MalformedMcpName => {
                "malformed MCP tool name, want mcp__<server>__<tool>".into()
            }
            ValidationReason::McpOutsideNamespace => "MCP tool IDs must start with mcp__".into(),
            ValidationReason::UnrenderableToolPayload => {
                "payload must be tool.Tool, tool.ContractEntry, or provider.ToolSchema".into()
            }
            ValidationReason::NotAProviderRef => "provider ID must be a <name>/<model> ref".into(),
            ValidationReason::UnknownInterceptorPoint => "unknown interceptor point".into(),
            ValidationReason::PriorityOutOfRange(p) => validate_priority(*p)
                .expect_err("the priority was recorded because it is out of range")
                .to_string(),
        }
    }
}

/// One malformed contribution.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidationError {
    pub kind: ContributionKind,
    pub id: String,
    pub reason: ValidationReason,
}

impl std::fmt::Display for ValidationError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.id.is_empty() {
            return write!(
                f,
                "extension: invalid {} contribution: {}",
                self.kind.as_str(),
                self.reason.message()
            );
        }
        write!(
            f,
            "extension: invalid {} {:?}: {}",
            self.kind.as_str(),
            self.id,
            self.reason.message()
        )
    }
}

impl std::error::Error for ValidationError {}

/// Why a build stopped. Each variant is a different thing to do next: fix a
/// contributor, fix the manifest, resolve a dispute, or handle activation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BuildError {
    /// One contributor's own discovery pass failed.
    Contributor { name: String, detail: String },
    /// Every malformed contribution, collected in one pass.
    Validation(Vec<ValidationError>),
    /// Same-tier shadowing disputes, with the slot claims that collided.
    Resolve {
        conflicts: Vec<ConflictError>,
        claims: Vec<ClaimError>,
    },
    /// The activator refused the frozen snapshot.
    Activate { generation: u64, detail: String },
}

impl std::fmt::Display for BuildError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            BuildError::Contributor { name, detail } => {
                write!(f, "extension: contributor {name:?}: {detail}")
            }
            BuildError::Validation(errors) => {
                let joined: Vec<String> = errors.iter().map(ToString::to_string).collect();
                f.write_str(&joined.join("\n"))
            }
            BuildError::Resolve { conflicts, claims } => {
                let mut lines: Vec<String> = conflicts.iter().map(ToString::to_string).collect();
                lines.extend(claims.iter().map(ToString::to_string));
                f.write_str(&lines.join("\n"))
            }
            BuildError::Activate { generation, detail } => {
                write!(f, "extension: activate generation {generation}: {detail}")
            }
        }
    }
}

impl std::error::Error for BuildError {}

/// Assembles a snapshot from registered contributors.
#[derive(Default)]
pub struct Builder {
    contributors: Vec<Box<dyn Contributor>>,
    generation: u64,
    system_prompt: String,
    activator: Option<Activator>,
    conflict_policy: ConflictPolicy,
}

impl Builder {
    /// An empty builder at generation 0, failing on conflicts.
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers contributors. Registration order never influences the
    /// snapshot, so callers may register in any order.
    pub fn add_contributor(mut self, contributors: Vec<Box<dyn Contributor>>) -> Self {
        self.contributors.extend(contributors);
        self
    }

    /// Sets the snapshot generation, which pairs with stale cleanup.
    pub fn with_generation(mut self, generation: u64) -> Self {
        self.generation = generation;
        self
    }

    /// Sets the assembled prompt. It participates in the cache hash because it
    /// is part of the provider-visible request prefix.
    pub fn with_system_prompt(mut self, prompt: impl Into<String>) -> Self {
        self.system_prompt = prompt.into();
        self
    }

    /// Installs the activation seam; the default binds an empty set.
    pub fn with_activator(mut self, activator: Activator) -> Self {
        self.activator = Some(activator);
        self
    }

    /// Sets how same-tier multi-source duplicates are treated.
    pub fn with_conflict_policy(mut self, policy: ConflictPolicy) -> Self {
        self.conflict_policy = policy;
        self
    }

    /// Runs the whole pipeline. Any validation, conflict, or activation error
    /// aborts the build: publishing half-resolved state would let a losing
    /// contribution leak into the runtime.
    pub fn build(mut self) -> Result<(RuntimeSnapshot, RuntimeSet), BuildError> {
        let raw = self.discover()?;
        let parsed = parse_contributions(raw);
        validate_contributions(&parsed).map_err(BuildError::Validation)?;
        let resolved = resolve_contributions(&parsed, self.conflict_policy)
            .map_err(|(conflicts, claims)| BuildError::Resolve { conflicts, claims })?;
        let snapshot = self.assemble(resolved);
        let set = self.activate(&snapshot)?;
        Ok((snapshot, set))
    }

    /// Asks every contributor for its offerings and stamps the per-contributor
    /// registration sequence. An empty origin defaults to the contributor name
    /// so a conflict report always has something meaningful to say.
    fn discover(&mut self) -> Result<Vec<Contribution>, BuildError> {
        let mut out = Vec::new();
        for contributor in &mut self.contributors {
            let contribs = contributor
                .contribute()
                .map_err(|detail| BuildError::Contributor {
                    name: contributor.name().to_owned(),
                    detail,
                })?;
            for (index, mut ct) in contribs.into_iter().enumerate() {
                ct.order = index;
                if ct.source.origin.is_empty() {
                    ct.source.origin = contributor.name().to_owned();
                }
                out.push(ct);
            }
        }
        Ok(out)
    }

    /// Freezes the resolved set: schemas rendered and ordered, chains grouped
    /// and ordered, claims copied, disputes recorded in pipeline order.
    fn assemble(&self, resolved: Resolved) -> RuntimeSnapshot {
        let mut catalog = Catalog::new();
        catalog.add(resolved.contributions);

        let schemas: Vec<ToolSchema> = catalog
            .by_kind(ContributionKind::new(KIND_TOOL))
            .iter()
            .filter_map(tool_schema_of)
            .collect();
        // The frozen slice carries the name-sorted order the snapshot accessor
        // answers in; the cache hash normalizes again, but the stored list must
        // already match it (Go builder.go: normalizeToolSchemas before freeze).
        let schemas = crate::snapshot::normalize_tool_schemas(&schemas);

        let mut chains: BTreeMap<String, Vec<Contribution>> = BTreeMap::new();
        for ct in catalog.by_kind(ContributionKind::new(KIND_INTERCEPTOR)) {
            chains.entry(ct.id.clone()).or_default().push(ct);
        }
        for chain in chains.values_mut() {
            *chain = sort_interceptors(chain);
        }

        let diagnostics: Vec<String> = resolved.conflicts.iter().map(ToString::to_string).collect();
        catalog.freeze();
        RuntimeSnapshot::frozen(
            self.generation,
            catalog,
            self.system_prompt.clone(),
            schemas,
            chains,
            resolved.replacements,
            diagnostics,
        )
    }

    /// Binds resources through the configured activator, or an empty set.
    fn activate(&mut self, snapshot: &RuntimeSnapshot) -> Result<RuntimeSet, BuildError> {
        let Some(activator) = self.activator.as_mut() else {
            return Ok(RuntimeSet::new(snapshot.generation()));
        };
        match activator(snapshot) {
            Ok(Some(set)) => Ok(set),
            Ok(None) => Ok(RuntimeSet::new(snapshot.generation())),
            Err(detail) => Err(BuildError::Activate {
                generation: snapshot.generation(),
                detail,
            }),
        }
    }
}

/// One external tool a frozen snapshot contributes to a runtime registry:
/// the namespaced contribution ID plus the rendered schema the provider
/// shows. This is the ext-side view of the tools crate's
/// `ExternalToolDescriptor`; the production constructor maps one onto the
/// other before merging.
#[derive(Debug, Clone)]
pub struct SnapshotToolDescriptor {
    pub name: String,
    pub description: String,
    pub schema: serde_json::Value,
}

/// Reads every tool contribution the frozen snapshot offers, in the
/// catalog's deterministic order. Plain package tools and MCP-backed tools
/// share one shape; the `mcp__` namespace prefix distinguishes the latter.
pub fn snapshot_tool_descriptors(snapshot: &RuntimeSnapshot) -> Vec<SnapshotToolDescriptor> {
    snapshot
        .catalog()
        .by_kind(ContributionKind::new(KIND_TOOL))
        .into_iter()
        .map(|contribution| {
            let (description, schema) = match &contribution.payload {
                Payload::Tool(definition) => (
                    definition.description.clone(),
                    definition.parameters.clone(),
                ),
                Payload::Schema(schema) => (schema.description.clone(), schema.parameters.clone()),
                Payload::Strategy(_) | Payload::Value(_) => {
                    (String::new(), serde_json::json!({"type": "object"}))
                }
            };
            SnapshotToolDescriptor {
                name: contribution.id,
                description,
                schema,
            }
        })
        .collect()
}

/// Normalizes raw contributions: ID hygiene only, so a manifest format can
/// slot in without reordering the pipeline.
pub fn parse_contributions(incoming: Vec<Contribution>) -> Vec<Contribution> {
    incoming
        .into_iter()
        .map(|mut ct| {
            ct.id = ct.id.trim().to_owned();
            ct
        })
        .collect()
}

/// Rejects malformed contributions before any winner rule runs, so resolution
/// never has to guess what an invalid entry meant. Every problem is reported.
pub fn validate_contributions(contribs: &[Contribution]) -> Result<(), Vec<ValidationError>> {
    let mut errors = Vec::new();
    for ct in contribs {
        if !ct.kind.is_known() {
            errors.push(invalid(ct, ValidationReason::UnknownKind));
            continue;
        }
        if ct.id.is_empty() {
            errors.push(invalid(ct, ValidationReason::EmptyId));
            continue;
        }
        if ct.id.chars().any(|c| matches!(c, ' ' | '\t' | '\n')) {
            errors.push(invalid(ct, ValidationReason::IdContainsWhitespace));
        }
        if !ct.source.scope.is_known() {
            errors.push(invalid(
                ct,
                ValidationReason::UnknownScope(ct.source.scope.as_str().to_owned()),
            ));
        }
        match ct.kind.as_str() {
            KIND_TOOL => validate_tool_contribution(ct, &mut errors),
            KIND_PROVIDER => {
                if split_provider_ref(&ct.id).is_none() {
                    errors.push(invalid(ct, ValidationReason::NotAProviderRef));
                }
            }
            KIND_INTERCEPTOR => {
                if !known_interceptor_point(&ct.id) {
                    errors.push(invalid(ct, ValidationReason::UnknownInterceptorPoint));
                }
                if validate_priority(ct.priority).is_err() {
                    errors.push(invalid(
                        ct,
                        ValidationReason::PriorityOutOfRange(ct.priority),
                    ));
                }
            }
            _ => {}
        }
    }
    if errors.is_empty() {
        return Ok(());
    }
    Err(errors)
}

fn invalid(ct: &Contribution, reason: ValidationReason) -> ValidationError {
    ValidationError {
        kind: ct.kind.clone(),
        id: ct.id.clone(),
        reason,
    }
}

fn validate_tool_contribution(ct: &Contribution, errors: &mut Vec<ValidationError>) {
    if ct.id != ct.id.to_lowercase() {
        errors.push(invalid(ct, ValidationReason::ToolIdNotLowercase));
    }
    if ct.id.starts_with(MCP_NAME_PREFIX) {
        if split_mcp_name(&ct.id).is_none() {
            errors.push(invalid(ct, ValidationReason::MalformedMcpName));
        }
    } else if matches!(&ct.payload, Payload::Tool(definition) if definition.mcp_server.is_some()) {
        errors.push(invalid(ct, ValidationReason::McpOutsideNamespace));
    }
    if tool_schema_of(ct).is_none() {
        errors.push(invalid(ct, ValidationReason::UnrenderableToolPayload));
    }
}

/// Renders a tool contribution's payload into a provider schema. Parameters are
/// canonicalized here, once, so every consumer including the cache hash sees
/// identical bytes regardless of how the contributor marshaled them.
pub fn tool_schema_of(ct: &Contribution) -> Option<ToolSchema> {
    match &ct.payload {
        Payload::Tool(definition) => Some(ToolSchema::render(
            &definition.name,
            &definition.description,
            &definition.parameters,
        )),
        Payload::Schema(schema) => Some(ToolSchema::render(
            &schema.name,
            &schema.description,
            &schema.parameters,
        )),
        _ => None,
    }
}

/// What one group of (kind, ID) contributions resolves to.
pub(crate) struct Resolved {
    pub(crate) contributions: Vec<Contribution>,
    pub(crate) replacements: BTreeMap<Slot, ContributionSource>,
    pub(crate) conflicts: Vec<ConflictError>,
}

/// Applies the winner rules: the highest tier wins a shadowed canonical ID, a
/// tie between distinct sources is a conflict, and additive kinds all survive.
pub(crate) fn resolve_contributions(
    contribs: &[Contribution],
    policy: ConflictPolicy,
) -> Result<Resolved, (Vec<ConflictError>, Vec<ClaimError>)> {
    let mut conflicts = Vec::new();
    let mut failures = Vec::new();
    let mut resolved: Vec<Contribution> = Vec::new();

    let mut groups: Vec<(&ContributionKind, &str, Vec<Contribution>)> = Vec::new();
    for ct in contribs {
        match groups
            .iter_mut()
            .find(|(kind, id, _)| *kind == &ct.kind && *id == ct.id)
        {
            Some((_, _, group)) => group.push(ct.clone()),
            None => groups.push((&ct.kind, ct.id.as_str(), vec![ct.clone()])),
        }
    }
    for (kind, id, group) in &groups {
        if kind.is_additive() {
            resolved.extend(group.iter().cloned());
            continue;
        }
        let (winner, disputed) = resolve_group(group);
        if let Some(sources) = disputed {
            let conflict = ConflictError {
                kind: (*kind).clone(),
                id: (*id).to_owned(),
                sources,
            };
            if policy == ConflictPolicy::Collect {
                conflicts.push(conflict);
                resolved.push(winner);
                continue;
            }
            failures.push(conflict);
            continue;
        }
        resolved.push(winner);
    }

    let mut claims = ReplaceClaims::new();
    let mut claim_errors = Vec::new();
    for ct in contribs {
        let Some(slots) = ct.payload.replacement_slots() else {
            continue;
        };
        for slot in slots {
            if let Err(err) = claims.claim(slot, ct.source.clone()) {
                claim_errors.push(err);
            }
        }
    }
    if !failures.is_empty() || !claim_errors.is_empty() {
        return Err((failures, claim_errors));
    }
    Ok(Resolved {
        contributions: resolved,
        replacements: claims.claims(),
        conflicts,
    })
}

/// The first registration among the highest-tier entries, plus the sources tied
/// there when more than one source sits at the top tier.
fn resolve_group(group: &[Contribution]) -> (Contribution, Option<Vec<ContributionSource>>) {
    let best = group
        .iter()
        .map(|ct| ct.source.scope.tier_rank())
        .max()
        .unwrap_or(-1);
    let winner = group
        .iter()
        .filter(|ct| ct.source.scope.tier_rank() == best)
        .min_by_key(|ct| ct.order)
        .cloned()
        .unwrap_or_else(|| group[0].clone());
    let disputed = crate::catalog::conflicting_sources(group);
    (winner, disputed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::valid_tool_id;
    use crate::catalog::{
        KIND_COMMAND, KIND_HOOK, KIND_SKILL, KIND_STRATEGY, KIND_THEME, KIND_TOOL, ToolDefinition,
    };
    use crate::contributor::ContributorFunc;
    use crate::replace::SLOT_SYSTEM_PROMPT;
    use crate::source::Scope;
    use crate::source::{SCOPE_BUILTIN, SCOPE_PLUGIN, SCOPE_PROJECT};
    use serde_json::json;
    use std::sync::{Arc, Mutex};

    fn source(plugin: &str, scope: &str) -> ContributionSource {
        ContributionSource {
            plugin_id: plugin.into(),
            origin: if plugin.is_empty() {
                "unit".into()
            } else {
                "plugin".into()
            },
            scope: Scope::new(scope),
            ..Default::default()
        }
    }

    fn tool(id: &str, scope: &str, plugin: &str) -> Contribution {
        Contribution::tool(
            id,
            source(plugin, scope),
            ToolDefinition::new(id, json!({"type": "object"})),
        )
    }

    // A contributor hands its list over once, the way a discovery pass does.
    fn contributor(name: &str, contribs: Vec<Contribution>) -> Box<dyn Contributor> {
        let mut remaining = Some(contribs);
        Box::new(ContributorFunc::new(name.to_owned(), move || {
            Ok(remaining.take().unwrap_or_default())
        }))
    }

    fn interceptor(id: &str, priority: i32, plugin: &str, order: usize) -> Contribution {
        let scope = if plugin.is_empty() {
            SCOPE_PROJECT
        } else {
            SCOPE_PLUGIN
        };
        let mut ct = Contribution::new(
            ContributionKind::new(KIND_INTERCEPTOR),
            id,
            source(plugin, scope),
        );
        ct.priority = priority;
        ct.order = order;
        ct
    }

    #[test]
    fn registration_order_never_moves_the_snapshot() {
        let first = vec![
            tool("read", SCOPE_PROJECT, "acme"),
            tool("write", "global", "other"),
        ];
        let second = vec![tool("alpha", "builtin", "")];
        let one = Builder::new()
            .with_generation(4)
            .with_system_prompt("sys")
            .add_contributor(vec![
                contributor("a", first.clone()),
                contributor("b", second.clone()),
            ])
            .build()
            .unwrap();
        let other = Builder::new()
            .with_generation(4)
            .with_system_prompt("sys")
            .add_contributor(vec![contributor("b", second), contributor("a", first)])
            .build()
            .unwrap();
        assert_eq!(one.0.cache_hash(), other.0.cache_hash());
        assert_eq!(one.0.generation(), 4);
        assert_eq!(
            one.0
                .catalog()
                .all()
                .iter()
                .map(|ct| ct.id.as_str())
                .collect::<Vec<_>>(),
            vec!["read", "write", "alpha"],
            "tiers order the effective set, not arrival"
        );
    }

    #[test]
    fn snapshot_descriptors_carry_the_namespaced_mcp_tool_names() {
        // The production registry merge reads tool contributions off the frozen
        // snapshot; the MCP-backed contribution must surface under its
        // `mcp__<server>__<tool>` ID, paired with its rendered schema.
        let mcp = Contribution::tool(
            "mcp__filesystem__read_file",
            source("filesystem", SCOPE_PLUGIN),
            ToolDefinition::mcp("filesystem", "read_file", json!({"type": "object"})),
        );
        let plain = tool("search", SCOPE_PLUGIN, "acme");
        let (snapshot, _set) = Builder::new()
            .add_contributor(vec![contributor("fake", vec![mcp, plain])])
            .build()
            .unwrap();

        let descriptors = snapshot_tool_descriptors(&snapshot);
        let names: Vec<&str> = descriptors.iter().map(|d| d.name.as_str()).collect();
        assert!(names.contains(&"mcp__filesystem__read_file"));
        assert!(names.contains(&"search"));
        let mcp_desc = descriptors
            .iter()
            .find(|d| d.name == "mcp__filesystem__read_file")
            .expect("the MCP contribution has a descriptor");
        assert_eq!(mcp_desc.schema, json!({"type": "object"}));
    }

    #[test]
    fn two_builds_over_the_same_state_freeze_identical_snapshots() {
        let records: Vec<(&str, Vec<Contribution>)> = vec![
            (
                "tools-builtin",
                vec![
                    tool("read_file", SCOPE_BUILTIN, ""),
                    tool("write_file", SCOPE_BUILTIN, ""),
                ],
            ),
            (
                "tools-project",
                vec![
                    tool("read_file", SCOPE_PROJECT, ""),
                    tool("grep", SCOPE_PROJECT, ""),
                ],
            ),
            (
                "skills",
                vec![Contribution::new(
                    ContributionKind::new(KIND_SKILL),
                    "review",
                    source("", SCOPE_PROJECT),
                )],
            ),
            (
                "hooks",
                vec![
                    Contribution::new(
                        ContributionKind::new(KIND_HOOK),
                        "PreToolUse#0",
                        source("", SCOPE_PROJECT),
                    ),
                    Contribution::new(
                        ContributionKind::new(KIND_HOOK),
                        "PreToolUse#1",
                        source("", "global"),
                    ),
                ],
            ),
            (
                "interceptors-a",
                vec![
                    interceptor("tool.before", 10, "plug-b", 0),
                    interceptor("tool.before", -5, "plug-a", 1),
                ],
            ),
            (
                "interceptors-b",
                vec![
                    interceptor("tool.before", -5, "plug-a", 3),
                    interceptor("provider.request", 0, "", 1),
                ],
            ),
        ];

        let build = |order: &[usize]| {
            let mut builder = Builder::new()
                .with_generation(7)
                .with_system_prompt("system prompt v1");
            for &idx in order {
                let (name, contribs) = &records[idx];
                builder = builder.add_contributor(vec![contributor(name, contribs.clone())]);
            }
            builder.build().unwrap()
        };

        let forward: Vec<usize> = (0..records.len()).collect();
        let mut reversed = forward.clone();
        reversed.reverse();

        let (one, _) = build(&forward);
        let (two, _) = build(&reversed);

        assert_eq!(one.catalog().all(), two.catalog().all());
        assert_eq!(one.tool_schemas(), two.tool_schemas());
        assert_eq!(one.interceptor_chain(), two.interceptor_chain());
        assert_eq!(one.cache_hash(), two.cache_hash());
        let read_winner = one
            .catalog()
            .get(ContributionKind::new(KIND_TOOL), "read_file");
        assert_eq!(read_winner[0].source.scope.as_str(), SCOPE_PROJECT);
    }

    #[test]
    fn a_disputed_id_aborts_the_build_and_collect_keeps_the_deterministic_winner() {
        let group = vec![
            tool("read", SCOPE_PROJECT, "acme"),
            tool("read", SCOPE_PROJECT, "other"),
        ];
        let fail = Builder::new()
            .add_contributor(vec![contributor("a", group.clone())])
            .build()
            .unwrap_err();
        match &fail {
            BuildError::Resolve { conflicts, claims } => {
                assert_eq!(conflicts.len(), 1);
                assert!(claims.is_empty());
            }
            other => panic!("expected a conflict, got {other:?}"),
        }
        assert_eq!(
            fail.to_string(),
            "extension: conflicting tool \"read\" claimed by [plugin acme plugin other]"
        );

        let (snapshot, _) = Builder::new()
            .with_conflict_policy(ConflictPolicy::Collect)
            .add_contributor(vec![contributor("a", group)])
            .build()
            .unwrap();
        assert_eq!(
            snapshot
                .catalog()
                .by_kind(ContributionKind::new(KIND_TOOL))
                .len(),
            1
        );
        assert_eq!(snapshot.diagnostics().len(), 1);
        assert_eq!(
            snapshot.diagnostics()[0],
            "extension: conflicting tool \"read\" claimed by [plugin acme plugin other]"
        );
    }

    #[test]
    fn validation_reports_every_malformed_contribution_in_one_pass() {
        let broken = vec![
            Contribution::new(ContributionKind::new("widget"), "x", source("", "project")),
            tool("UPPER", "project", "acme"),
            tool("mcp__acme__", "project", "acme"),
            Contribution::tool(
                "plain",
                source("acme", "project"),
                ToolDefinition::mcp("acme", "read", json!({"type": "object"})),
            ),
            Contribution {
                kind: ContributionKind::new(KIND_TOOL),
                id: "opaque".into(),
                source: source("", "project"),
                priority: 0,
                payload: Payload::Value(json!({"raw": true})),
                order: 0,
            },
            Contribution::new(
                ContributionKind::new(KIND_PROVIDER),
                "just-a-name",
                source("", "project"),
            ),
            Contribution::new(
                ContributionKind::new(KIND_INTERCEPTOR),
                "tool.pre",
                source("", "project"),
            ),
            Contribution {
                priority: 5000,
                ..Contribution::new(
                    ContributionKind::new(KIND_INTERCEPTOR),
                    "tool.before",
                    source("", "project"),
                )
            },
            Contribution::new(
                ContributionKind::new(KIND_COMMAND),
                " spaced",
                source("", "project"),
            ),
            Contribution::new(
                ContributionKind::new(KIND_THEME),
                "dark",
                source("", "martian"),
            ),
        ];
        let err = Builder::new()
            .add_contributor(vec![contributor("a", broken)])
            .build()
            .unwrap_err();
        let BuildError::Validation(errors) = &err else {
            panic!("expected validation failures, got {err:?}");
        };
        let reasons: Vec<String> = errors.iter().map(ToString::to_string).collect();
        assert_eq!(reasons.len(), 9, "{reasons:#?}");
        assert_eq!(reasons[0], "extension: invalid widget \"x\": unknown kind");
        assert_eq!(
            reasons[1],
            "extension: invalid tool \"UPPER\": tool IDs must be lowercase"
        );
        assert_eq!(
            reasons[2],
            "extension: invalid tool \"mcp__acme__\": malformed MCP tool name, want mcp__<server>__<tool>"
        );
        assert_eq!(
            reasons[3],
            "extension: invalid tool \"plain\": MCP tool IDs must start with mcp__"
        );
        assert_eq!(
            reasons[4],
            "extension: invalid tool \"opaque\": payload must be tool.Tool, tool.ContractEntry, or provider.ToolSchema"
        );
        assert_eq!(
            reasons[5],
            "extension: invalid provider \"just-a-name\": provider ID must be a <name>/<model> ref"
        );
        assert_eq!(
            reasons[6],
            "extension: invalid interceptor \"tool.pre\": unknown interceptor point"
        );
        assert_eq!(
            reasons[7],
            "extension: invalid interceptor \"tool.before\": extension: interceptor priority 5000 out of range [-1000, 1000]"
        );
        assert_eq!(
            reasons[8],
            "extension: invalid theme \"dark\": unknown scope \"martian\""
        );
        let whitespace = Contribution::new(
            ContributionKind::new(KIND_COMMAND),
            " spaced",
            source("", "project"),
        );
        assert_eq!(
            validate_contributions(&[whitespace]).unwrap_err()[0].to_string(),
            "extension: invalid command \" spaced\": ID contains whitespace"
        );
    }

    #[test]
    fn an_empty_id_and_an_unknown_scope_are_named_by_their_kind() {
        let empty = Contribution::new(
            ContributionKind::new(KIND_COMMAND),
            "",
            source("", "project"),
        );
        let errors = validate_contributions(&[empty]).unwrap_err();
        assert_eq!(
            errors[0].to_string(),
            "extension: invalid command contribution: empty ID"
        );
        let scope = Contribution::new(
            ContributionKind::new(KIND_THEME),
            "dark",
            source("", "martian"),
        );
        assert_eq!(
            validate_contributions(&[scope]).unwrap_err()[0].to_string(),
            "extension: invalid theme \"dark\": unknown scope \"martian\""
        );
    }

    #[test]
    fn hooks_and_interceptors_are_additive_so_nothing_conflicts() {
        let contribs = vec![
            Contribution::new(
                ContributionKind::new(KIND_HOOK),
                "h#0",
                source("acme", "plugin"),
            ),
            Contribution::new(
                ContributionKind::new(KIND_HOOK),
                "h#0",
                source("other", "plugin"),
            ),
            Contribution::new(
                ContributionKind::new(KIND_INTERCEPTOR),
                "tool.before",
                source("acme", "plugin"),
            ),
            Contribution::new(
                ContributionKind::new(KIND_INTERCEPTOR),
                "tool.before",
                source("other", "plugin"),
            ),
        ];
        let (snapshot, _) = Builder::new()
            .add_contributor(vec![contributor("a", contribs)])
            .build()
            .unwrap();
        assert_eq!(
            snapshot
                .catalog()
                .by_kind(ContributionKind::new(KIND_HOOK))
                .len(),
            2
        );
        let chain = snapshot
            .interceptor_chain()
            .get("tool.before")
            .cloned()
            .unwrap();
        assert_eq!(
            chain.len(),
            2,
            "shadowing a hook would disable another package's hook"
        );
        assert!(snapshot.diagnostics().is_empty());
    }

    #[test]
    fn a_losing_contribution_cannot_keep_a_slot_it_declared() {
        let slot = Slot::new(SLOT_SYSTEM_PROMPT);
        let strategy = |plugin: &str, order: usize| Contribution {
            kind: ContributionKind::new(KIND_STRATEGY),
            id: format!("strategy/{plugin}"),
            source: source(plugin, "plugin"),
            priority: 0,
            payload: Payload::Strategy(vec![slot.clone()]),
            order,
        };
        for policy in [ConflictPolicy::Fail, ConflictPolicy::Collect] {
            let err = Builder::new()
                .with_conflict_policy(policy)
                .add_contributor(vec![contributor(
                    "a",
                    vec![strategy("acme", 0), strategy("other", 1)],
                )])
                .build()
                .unwrap_err();
            let BuildError::Resolve { conflicts, claims } = &err else {
                panic!("expected a slot dispute under {policy:?}, got {err:?}");
            };
            assert_eq!(*conflicts, Vec::new(), "distinct IDs do not shadow");
            assert_eq!(claims.len(), 1);
            assert_eq!(
                err.to_string(),
                "extension: replacement slot \"system_prompt\" claimed by [plugin acme plugin other]"
            );
        }
    }

    #[test]
    fn a_slot_claim_is_validated_before_it_is_recorded() {
        let contribs = vec![Contribution {
            kind: ContributionKind::new(KIND_STRATEGY),
            id: "strategy/acme".into(),
            source: source("acme", "plugin"),
            priority: 0,
            payload: Payload::Strategy(vec![Slot::new("persona")]),
            order: 0,
        }];
        let err = Builder::new()
            .add_contributor(vec![contributor("a", contribs)])
            .build()
            .unwrap_err();
        assert_eq!(err.to_string(), "extension: unknown slot \"persona\"");
    }

    #[test]
    fn the_activator_observes_the_frozen_snapshot_and_a_nil_set_becomes_empty() {
        let log = Arc::new(Mutex::new(Vec::new()));
        let observed = Arc::clone(&log);
        let builder = Builder::new()
            .with_generation(7)
            .add_contributor(vec![contributor(
                "a",
                vec![tool("read", SCOPE_PROJECT, "acme")],
            )])
            .with_activator(Box::new(move |snapshot: &RuntimeSnapshot| {
                observed.lock().expect("log lock").push((
                    snapshot.generation(),
                    snapshot.cache_hash().to_owned(),
                    snapshot.catalog().frozen(),
                ));
                Ok(None)
            }));
        let (snapshot, set) = builder.build().unwrap();
        let observed = log.lock().expect("log lock").clone();
        assert_eq!(observed.len(), 1);
        assert_eq!(observed[0].0, 7);
        assert_eq!(observed[0].1, snapshot.cache_hash());
        assert!(
            observed[0].2,
            "the activator only ever sees a frozen catalog"
        );
        assert_eq!(set.generation(), 7);
        assert!(set.is_empty());

        let failing = Builder::new()
            .with_generation(2)
            .with_activator(Box::new(|_| Err("sidecar launch refused".into())))
            .build()
            .unwrap_err();
        assert_eq!(
            failing.to_string(),
            "extension: activate generation 2: sidecar launch refused"
        );
    }

    #[test]
    fn a_contributor_failure_names_the_contributor_that_failed() {
        let err = Builder::new()
            .add_contributor(vec![Box::new(ContributorFunc::new("skills", || {
                Err("unreadable root".into())
            }))])
            .build()
            .unwrap_err();
        assert_eq!(
            err,
            BuildError::Contributor {
                name: "skills".into(),
                detail: "unreadable root".into()
            }
        );
        assert_eq!(
            err.to_string(),
            "extension: contributor \"skills\": unreadable root"
        );
    }

    #[test]
    fn the_contributor_name_is_the_default_origin_and_the_order_is_per_contributor() {
        let mut unstamped = tool("read", SCOPE_PROJECT, "acme");
        unstamped.source.origin = String::new();
        let mut authored = tool("write", SCOPE_PROJECT, "acme");
        authored.source.origin = "manifest.json".into();
        let pdf = Contribution::new(
            ContributionKind::new(KIND_SKILL),
            "pdf",
            source("acme", SCOPE_PLUGIN),
        );
        let (snap, _) = Builder::new()
            .add_contributor(vec![
                contributor("tools", vec![unstamped, authored]),
                contributor("skills", vec![pdf]),
            ])
            .build()
            .unwrap();
        let catalog = snap.catalog();
        let read = &catalog.get(ContributionKind::new(KIND_TOOL), "read")[0];
        assert_eq!(
            read.source.origin, "tools",
            "a conflict report never has to say where an unnamed contribution came from"
        );
        let write = &catalog.get(ContributionKind::new(KIND_TOOL), "write")[0];
        assert_eq!(
            write.source.origin, "manifest.json",
            "a source that named itself keeps its name"
        );
        assert_eq!((read.order, write.order), (0, 1));
        let pdf = &catalog.get(ContributionKind::new(KIND_SKILL), "pdf")[0];
        assert_eq!(
            pdf.order, 0,
            "the sequence restarts per contributor, so one list cannot push another's order"
        );
    }

    #[test]
    fn the_schema_bytes_are_the_same_whatever_order_the_contributor_marshaled_in() {
        let forward = ToolDefinition::new(
            "patch",
            json!({"type":"object","required":["path"],"properties":{"path":{"type":"string"},"dry":{"type":"boolean"}}}),
        );
        let backward = ToolDefinition::new(
            "patch",
            json!({"properties":{"dry":{"type":"boolean"},"path":{"type":"string"}},"required":["path"],"type":"object"}),
        );
        let (first, _) = Builder::new()
            .with_system_prompt("sys")
            .add_contributor(vec![contributor(
                "a",
                vec![Contribution::tool(
                    "patch",
                    source("acme", SCOPE_PROJECT),
                    forward,
                )],
            )])
            .build()
            .unwrap();
        let (second, _) = Builder::new()
            .with_system_prompt("sys")
            .add_contributor(vec![contributor(
                "a",
                vec![Contribution::tool(
                    "patch",
                    source("acme", SCOPE_PROJECT),
                    backward,
                )],
            )])
            .build()
            .unwrap();
        assert_eq!(
            first.tool_schemas()[0].parameters,
            json!({"properties": {"dry": {"type": "boolean"}, "path": {"type": "string"}}, "required": ["path"], "type": "object"})
        );
        assert_eq!(first.cache_hash(), second.cache_hash());
        assert_eq!(
            serde_json::to_string(&first.tool_schemas()).unwrap(),
            serde_json::to_string(&second.tool_schemas()).unwrap()
        );
    }

    #[test]
    fn the_stored_schema_slice_is_name_sorted_regardless_of_arrival_order() {
        let contribs = vec![
            tool("zeta", SCOPE_PROJECT, "acme"),
            tool("alpha", SCOPE_PROJECT, "other"),
            tool("mid", "global", ""),
        ];
        let (snap, _) = Builder::new()
            .add_contributor(vec![contributor("a", contribs)])
            .build()
            .unwrap();
        let schemas = snap.tool_schemas();
        let names = schemas
            .iter()
            .map(|schema| schema.name.as_str())
            .collect::<Vec<_>>();
        assert_eq!(names, vec!["alpha", "mid", "zeta"]);
    }

    #[test]
    fn the_exported_id_rule_covers_only_the_id_shape_half() {
        assert!(valid_tool_id("read"));
        assert!(valid_tool_id("mcp__acme__read"));
        assert!(!valid_tool_id("Read"));
        assert!(!valid_tool_id("mcp__acme__"));
        assert!(!valid_tool_id("mcp____read"));
    }
}
