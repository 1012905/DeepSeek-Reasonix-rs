//! The contribution catalog (contract §18.6): one capability kind, its
//! canonical ID, its provenance, and the total order that makes resolution and
//! display independent of registration order.

use crate::source::{ContributionSource, Scope};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeSet;

/// Names one category of runtime capability. Wire names are stable for the
/// same reason as Scope's, so an undeclared name is a validation failure.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ContributionKind(String);

pub const KIND_TOOL: &str = "tool";
pub const KIND_SKILL: &str = "skill";
pub const KIND_COMMAND: &str = "command";
pub const KIND_PROMPT: &str = "prompt";
pub const KIND_HOOK: &str = "hook";
pub const KIND_MCP_SERVER: &str = "mcp_server";
pub const KIND_PROVIDER: &str = "provider";
pub const KIND_THEME: &str = "theme";
pub const KIND_UI_ACTION: &str = "ui_action";
pub const KIND_INTERCEPTOR: &str = "interceptor";
pub const KIND_STRATEGY: &str = "strategy";

/// The eleven declared kinds.
pub const KNOWN_KINDS: [&str; 11] = [
    KIND_COMMAND,
    KIND_HOOK,
    KIND_INTERCEPTOR,
    KIND_MCP_SERVER,
    KIND_PROMPT,
    KIND_PROVIDER,
    KIND_SKILL,
    KIND_STRATEGY,
    KIND_THEME,
    KIND_TOOL,
    KIND_UI_ACTION,
];

impl ContributionKind {
    /// A kind named by its wire spelling.
    pub fn new(wire: impl Into<String>) -> Self {
        Self(wire.into())
    }

    /// The wire spelling.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Whether the name is declared; a misspelled manifest kind must not
    /// silently drop a capability.
    pub fn is_known(&self) -> bool {
        KNOWN_KINDS.contains(&self.as_str())
    }

    /// Whether every contribution of this kind survives resolution. Shadowing
    /// a hook would let one package disable another package's safety hook.
    pub fn is_additive(&self) -> bool {
        self.as_str() == KIND_HOOK || self.as_str() == KIND_INTERCEPTOR
    }
}

/// A tool definition contributed as a callable tool.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolDefinition {
    pub name: String,
    pub description: String,
    pub parameters: Value,
    /// The MCP server whose metadata produced this tool, when it did.
    pub mcp_server: Option<String>,
}

impl ToolDefinition {
    /// A tool contributed directly by a package.
    pub fn new(name: impl Into<String>, parameters: Value) -> Self {
        Self {
            name: name.into(),
            description: String::new(),
            parameters,
            mcp_server: None,
        }
    }

    /// An MCP-backed tool, which must live in the `mcp__` namespace.
    pub fn mcp(server: impl Into<String>, name: impl Into<String>, parameters: Value) -> Self {
        Self {
            name: name.into(),
            description: String::new(),
            parameters,
            mcp_server: Some(server.into()),
        }
    }
}

/// A provider-visible tool schema: the bytes the request prefix carries.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolSchema {
    pub name: String,
    pub description: String,
    pub parameters: Value,
}

impl ToolSchema {
    /// Renders a schema with its parameters canonicalized, so every consumer —
    /// the cache hash included — sees identical bytes regardless of how the
    /// contributor marshaled them.
    pub fn render(
        name: impl Into<String>,
        description: impl Into<String>,
        parameters: &Value,
    ) -> Self {
        Self {
            name: name.into(),
            description: description.into(),
            parameters: canonicalize_parameters(parameters),
        }
    }
}

/// The strict empty-object schema a missing or null parameter set becomes.
pub fn empty_object_schema() -> Value {
    json!({"properties": {}, "required": [], "type": "object"})
}

/// Stabilizes a JSON Schema so one logical schema yields one byte form: object
/// keys sort by construction, `required` sorts, and the root declares the
/// object shape a provider requires.
pub fn canonicalize_parameters(raw: &Value) -> Value {
    if raw.is_null() {
        return empty_object_schema();
    }
    let mut out = raw.clone();
    canonicalize_value(&mut out);
    ensure_root_object(&mut out);
    out
}

fn canonicalize_value(value: &mut Value) {
    match value {
        Value::Object(map) => {
            for (_, v) in map.iter_mut() {
                canonicalize_value(v);
            }
        }
        Value::Array(items) => {
            for item in items.iter_mut() {
                canonicalize_value(item);
            }
        }
        _ => {}
    }
}

fn ensure_root_object(value: &mut Value) {
    let Value::Object(map) = value else {
        return;
    };
    let is_object = map
        .get("type")
        .and_then(Value::as_str)
        .map(|t| t == "object")
        .unwrap_or(true);
    if !map.contains_key("type") {
        map.insert("type".into(), json!("object"));
    }
    if !is_object {
        return;
    }
    if !map.contains_key("required") {
        map.insert("required".into(), json!([]));
    } else if let Some(required) = map.get("required").cloned() {
        let mut names: Vec<String> = required
            .as_array()
            .map(|items| {
                items
                    .iter()
                    .filter_map(|v| v.as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default();
        names.sort();
        names.dedup();
        map.insert(
            "required".into(),
            Value::Array(names.into_iter().map(Value::from).collect()),
        );
    }
    if !map.contains_key("properties") {
        map.insert("properties".into(), json!({}));
    }
}

/// The concrete value behind a contribution. Go carries `any`; the pipeline
/// reads only these shapes, so an unmapped payload stays opaque data.
#[derive(Debug, Clone, PartialEq)]
pub enum Payload {
    /// A callable tool, with or without MCP provenance.
    Tool(ToolDefinition),
    /// A provider schema handed over already shaped.
    Schema(ToolSchema),
    /// A strategy: the replacement slots it claims (§18.11).
    Strategy(Vec<crate::replace::Slot>),
    /// Any other capability, kept as its own document.
    Value(Value),
}

impl Payload {
    /// The slots a payload claims, when it claims any (§18.11's `SlotClaimer`).
    pub fn replacement_slots(&self) -> Option<&[crate::replace::Slot]> {
        match self {
            Payload::Strategy(slots) => Some(slots),
            _ => None,
        }
    }
}

/// One capability offered to the kernel.
#[derive(Debug, Clone, PartialEq)]
pub struct Contribution {
    pub kind: ContributionKind,
    /// The canonical ID within the kind — what the user or model sees.
    pub id: String,
    pub source: ContributionSource,
    pub priority: i32,
    pub payload: Payload,
    /// The per-contributor registration index stamped by the builder.
    pub order: usize,
}

impl Contribution {
    /// A contribution of one kind and ID.
    pub fn new(kind: ContributionKind, id: impl Into<String>, source: ContributionSource) -> Self {
        Self {
            kind,
            id: id.into(),
            source,
            priority: 0,
            payload: Payload::Value(Value::Null),
            order: 0,
        }
    }

    /// A tool contribution rendered from its definition.
    pub fn tool(
        id: impl Into<String>,
        source: ContributionSource,
        definition: ToolDefinition,
    ) -> Self {
        Self {
            kind: ContributionKind::new(KIND_TOOL),
            id: id.into(),
            source,
            priority: 0,
            payload: Payload::Tool(definition),
            order: 0,
        }
    }
}

/// The collected contributions of one build. Growth stops at `freeze`: a
/// published snapshot's contents changing would invalidate its cache hash.
#[derive(Debug, Clone, Default)]
pub struct Catalog {
    contribs: Vec<Contribution>,
    frozen: bool,
}

impl Catalog {
    /// An empty, mutable catalog.
    pub fn new() -> Self {
        Self::default()
    }

    /// Appends contributions. Growing past freeze is a wiring bug, not data.
    ///
    /// # Panics
    /// When the catalog is already frozen.
    pub fn add(&mut self, contribs: impl IntoIterator<Item = Contribution>) {
        if self.frozen {
            panic!("extension: Add on frozen catalog");
        }
        self.contribs.extend(contribs);
    }

    /// Whether the catalog has been sealed into a snapshot.
    pub fn frozen(&self) -> bool {
        self.frozen
    }

    /// Seals the catalog. Only the builder and the snapshot call this.
    pub fn freeze(&mut self) {
        self.frozen = true;
    }

    /// How many contributions the catalog holds.
    pub fn len(&self) -> usize {
        self.contribs.len()
    }

    /// Whether nothing was contributed.
    pub fn is_empty(&self) -> bool {
        self.contribs.is_empty()
    }

    /// Every contribution in deterministic order, as a copy.
    pub fn all(&self) -> Vec<Contribution> {
        let mut out = self.contribs.clone();
        sort_contributions(&mut out);
        out
    }

    /// The contributions of one kind, in deterministic order.
    pub fn by_kind(&self, kind: ContributionKind) -> Vec<Contribution> {
        let mut out: Vec<Contribution> = self
            .contribs
            .iter()
            .filter(|ct| ct.kind == kind)
            .cloned()
            .collect();
        sort_contributions(&mut out);
        out
    }

    /// The contributions matching one (kind, ID). Additive kinds may return
    /// several entries legitimately.
    pub fn get(&self, kind: ContributionKind, id: &str) -> Vec<Contribution> {
        let mut out: Vec<Contribution> = self
            .contribs
            .iter()
            .filter(|ct| ct.kind == kind && ct.id == id)
            .cloned()
            .collect();
        sort_contributions(&mut out);
        out
    }

    /// Every same-tier multi-source duplicate among shadowed kinds, in a
    /// deterministic order. Hooks and interceptors never appear here.
    pub fn conflicts(&self) -> Vec<ConflictError> {
        let mut groups: Vec<(&ContributionKind, &str, Vec<&Contribution>)> = Vec::new();
        for ct in &self.contribs {
            if ct.kind.is_additive() {
                continue;
            }
            match groups
                .iter_mut()
                .find(|(kind, id, _)| *kind == &ct.kind && *id == ct.id)
            {
                Some((_, _, entries)) => entries.push(ct),
                None => groups.push((&ct.kind, ct.id.as_str(), vec![ct])),
            }
        }
        let mut out: Vec<ConflictError> = groups
            .into_iter()
            .filter_map(|(kind, id, entries)| {
                let owned: Vec<Contribution> = entries.into_iter().cloned().collect();
                conflicting_sources(&owned).map(|sources| ConflictError {
                    kind: kind.clone(),
                    id: id.to_owned(),
                    sources,
                })
            })
            .collect();
        out.sort_by(|a, b| a.kind.cmp(&b.kind).then_with(|| a.id.cmp(&b.id)));
        out
    }
}

/// Orders contributions deterministically: categories stay together, the
/// effective winner reads first, and the trailing provenance fields make the
/// order total so it cannot inherit registration order.
pub fn sort_contributions(contribs: &mut [Contribution]) {
    contribs.sort_by(|a, b| {
        a.kind
            .cmp(&b.kind)
            .then_with(|| b.source.scope.tier_rank().cmp(&a.source.scope.tier_rank()))
            .then_with(|| b.priority.cmp(&a.priority))
            .then_with(|| a.source.plugin_id.cmp(&b.source.plugin_id))
            .then_with(|| a.id.cmp(&b.id))
            .then_with(|| a.order.cmp(&b.order))
            .then_with(|| a.source.origin.cmp(&b.source.origin))
            .then_with(|| a.source.path.cmp(&b.source.path))
    });
}

/// Reports same-tier duplicates of one canonical ID from different sources for
/// a shadowed kind. The alternative — silent last-writer-wins — lets an
/// installed package override another package's capability with no trace.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConflictError {
    pub kind: ContributionKind,
    pub id: String,
    pub sources: Vec<ContributionSource>,
}

impl std::fmt::Display for ConflictError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let labels: Vec<String> = self.sources.iter().map(ContributionSource::label).collect();
        let rendered = labels.join(" ");
        write!(
            f,
            "extension: conflicting {} {:?} claimed by [{}]",
            self.kind.as_str(),
            self.id,
            rendered
        )
    }
}

/// The distinct sources tied at the highest tier, when more than one source
/// sits there.
pub(crate) fn conflicting_sources(contribs: &[Contribution]) -> Option<Vec<ContributionSource>> {
    let best = contribs
        .iter()
        .map(|ct| ct.source.scope.tier_rank())
        .max()
        .unwrap_or(-1);
    let mut seen: BTreeSet<String> = BTreeSet::new();
    let mut sources: Vec<ContributionSource> = Vec::new();
    for ct in contribs {
        if ct.source.scope.tier_rank() != best {
            continue;
        }
        if seen.insert(ct.source.key()) {
            sources.push(ct.source.clone());
        }
    }
    if sources.len() < 2 {
        return None;
    }
    sources.sort_by_key(ContributionSource::key);
    Some(sources)
}

/// The namespace every MCP-backed tool ID carries: `mcp__<server>__<tool>`.
pub const MCP_NAME_PREFIX: &str = "mcp__";

/// Splits `mcp__<server>__<tool>`; both parts must be non-empty.
pub fn split_mcp_name(name: &str) -> Option<(&str, &str)> {
    let rest = name.strip_prefix(MCP_NAME_PREFIX)?;
    let (server, tool) = rest.split_once("__")?;
    if server.is_empty() || tool.is_empty() {
        return None;
    }
    Some((server, tool))
}

/// Reports whether an ID satisfies the kernel's tool-ID contract: lowercase,
/// and a well-formed `mcp__<server>__<tool>` name when the prefix is present.
/// Assemblers wrapping a pre-contract registry use it to skip names that predate
/// the contract instead of failing the whole build.
pub fn valid_tool_id(id: &str) -> bool {
    if id != id.to_lowercase() {
        return false;
    }
    if id.starts_with(MCP_NAME_PREFIX) {
        return split_mcp_name(id).is_some();
    }
    true
}

/// The shadowing tier of a scope, exposed for graph and plan ordering.
pub fn tier_rank(scope: &Scope) -> i32 {
    scope.tier_rank()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::source::SCOPE_PLUGIN;

    fn source(plugin: &str, origin: &str, scope: &str) -> ContributionSource {
        ContributionSource {
            plugin_id: plugin.into(),
            origin: origin.into(),
            scope: Scope::new(scope),
            ..Default::default()
        }
    }

    fn tool(id: &str, scope: &str, plugin: &str, order: usize) -> Contribution {
        let mut ct = Contribution::new(
            ContributionKind::new(KIND_TOOL),
            id,
            source(plugin, "unit", scope),
        );
        ct.order = order;
        ct
    }

    #[test]
    fn the_eleven_kinds_are_declared_and_two_are_additive() {
        assert_eq!(KNOWN_KINDS.len(), 11);
        for wire in KNOWN_KINDS {
            assert!(ContributionKind::new(wire).is_known(), "{wire}");
        }
        assert!(!ContributionKind::new("Tool").is_known());
        assert!(ContributionKind::new(KIND_HOOK).is_additive());
        assert!(ContributionKind::new(KIND_INTERCEPTOR).is_additive());
        assert!(!ContributionKind::new(KIND_STRATEGY).is_additive());
    }

    #[test]
    fn adding_past_freeze_is_a_wiring_bug_not_data() {
        let mut catalog = Catalog::new();
        catalog.add([tool("read", "project", "acme", 0)]);
        assert_eq!(catalog.len(), 1);
        catalog.freeze();
        assert!(catalog.frozen());
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            catalog.add([tool("write", "project", "acme", 1)]);
        }));
        assert!(result.is_err());
        assert_eq!(catalog.len(), 1);
    }

    #[test]
    fn the_order_is_total_and_independent_of_registration() {
        let mut forward = vec![
            tool("alpha", "builtin", "acme", 0),
            tool("beta", "project", "acme", 1),
            Contribution::new(
                ContributionKind::new(KIND_HOOK),
                "h",
                source("", "unit", "global"),
            ),
        ];
        let mut backward = forward.clone();
        backward.reverse();
        sort_contributions(&mut forward);
        sort_contributions(&mut backward);
        assert_eq!(
            forward.iter().map(|ct| ct.id.as_str()).collect::<Vec<_>>(),
            backward.iter().map(|ct| ct.id.as_str()).collect::<Vec<_>>()
        );
        assert_eq!(
            forward.iter().map(|ct| ct.id.as_str()).collect::<Vec<_>>(),
            vec!["h", "beta", "alpha"]
        );
    }

    #[test]
    fn same_source_duplicates_collapse_and_tier_decides_the_winner() {
        let mut group = vec![
            tool("read", "plugin", "acme", 3),
            tool("read", "plugin", "acme", 1),
            tool("read", "project", "core", 0),
        ];
        sort_contributions(&mut group);
        assert_eq!(group[0].source.scope.as_str(), "project");
        assert_eq!(group[1].order, 1, "first registration wins within a source");
    }

    #[test]
    fn a_conflict_names_every_source_tied_at_the_top_tier() {
        let group = vec![
            tool("read", "project", "acme", 0),
            tool("read", "project", "other", 1),
            tool("read", "global", "core", 0),
        ];
        let sources = conflicting_sources(&group).expect("two sources tie at project");
        assert_eq!(sources.len(), 2);
        let conflict = ConflictError {
            kind: ContributionKind::new(KIND_TOOL),
            id: "read".into(),
            sources,
        };
        assert_eq!(
            conflict.to_string(),
            "extension: conflicting tool \"read\" claimed by [plugin acme plugin other]"
        );
    }

    #[test]
    fn files_of_one_root_are_one_source_so_no_conflict_is_reported() {
        let group = vec![
            Contribution {
                source: ContributionSource {
                    path: "/root/a/SKILL.md".into(),
                    ..source("acme", "plugin", SCOPE_PLUGIN)
                },
                ..tool("review", "plugin", "acme", 0)
            },
            Contribution {
                source: ContributionSource {
                    path: "/root/b/SKILL.md".into(),
                    ..source("acme", "plugin", SCOPE_PLUGIN)
                },
                ..tool("review", "plugin", "acme", 1)
            },
        ];
        assert!(conflicting_sources(&group).is_none());
    }

    #[test]
    fn only_shadowed_kinds_report_conflicts() {
        let mut catalog = Catalog::new();
        catalog.add([
            tool("read", "project", "acme", 0),
            tool("read", "project", "other", 1),
            Contribution::new(
                ContributionKind::new(KIND_HOOK),
                "h#0",
                source("acme", "p", "plugin"),
            ),
            Contribution::new(
                ContributionKind::new(KIND_HOOK),
                "h#0",
                source("other", "p", "plugin"),
            ),
        ]);
        let conflicts = catalog.conflicts();
        assert_eq!(conflicts.len(), 1);
        assert_eq!(conflicts[0].kind.as_str(), KIND_TOOL);
    }

    #[test]
    fn accessors_answer_from_the_sorted_copy() {
        let mut catalog = Catalog::new();
        catalog.add([
            tool("zeta", "global", "acme", 0),
            tool("alpha", "global", "acme", 1),
        ]);
        let mut all = catalog.all();
        all.pop();
        assert_eq!(catalog.all().len(), 2, "the returned slice is a copy");
        assert_eq!(catalog.by_kind(ContributionKind::new(KIND_TOOL)).len(), 2);
        assert_eq!(
            catalog.get(ContributionKind::new(KIND_TOOL), "alpha").len(),
            1
        );
        assert!(
            catalog
                .get(ContributionKind::new(KIND_TOOL), "missing")
                .is_empty()
        );
        assert_eq!(catalog.all()[0].id, "alpha");
    }

    #[test]
    fn parameters_are_canonicalized_once_into_stable_bytes() {
        let raw = json!({"type":"object","required":["b","a"],"properties":{"b":{"type":"string"},"a":{"type":"object"}}});
        let schema = ToolSchema::render("patch", "edits", &raw);
        let bytes = serde_json::to_string(&schema.parameters).unwrap();
        assert_eq!(
            bytes,
            r#"{"properties":{"a":{"type":"object"},"b":{"type":"string"}},"required":["a","b"],"type":"object"}"#
        );
        let reordered = json!({"properties":{"a":{"type":"object"},"b":{"type":"string"}},"required":["a","b"],"type":"object"});
        let other = ToolSchema::render("patch", "edits", &reordered);
        assert_eq!(
            serde_json::to_string(&other).unwrap(),
            serde_json::to_string(&schema).unwrap()
        );
        assert_eq!(
            serde_json::to_string(&ToolSchema::render("x", "", &json!(null)).parameters).unwrap(),
            r#"{"properties":{},"required":[],"type":"object"}"#
        );
    }
}
