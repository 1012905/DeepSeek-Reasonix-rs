//! The frozen runtime snapshot (contract §18.5): the effective configuration
//! of one generation, immutable once assembled, plus the cache shape the
//! provider-visible prefix is hashed from.

use crate::catalog::{
    Catalog, Contribution, ContributionKind, KIND_INTERCEPTOR, KIND_PROVIDER, KIND_STRATEGY,
    KIND_UI_ACTION, ToolSchema,
};
use crate::replace::Slot;
use crate::source::{ContributionSource, Scope};
use reasonix_contract::gojson::marshal;
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

/// The two halves of the prefix fingerprint, so a cache-miss diagnostic can say
/// which half moved without re-hashing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CacheShape {
    pub system_hash: String,
    pub tools_hash: String,
    pub cache_hash: String,
}

/// Hashes the system prompt and the canonical tool schemas. The combined hash
/// is over the same document Go's `cacheHashInput` renders.
pub fn compute_cache_shape(system_prompt: &str, schemas: &[ToolSchema]) -> CacheShape {
    let canonical = normalize_tool_schemas(schemas);
    CacheShape {
        system_hash: sha256_hex(system_prompt.as_bytes()),
        tools_hash: sha256_hex(&marshal(&canonical).unwrap_or_default().into_bytes()),
        cache_hash: sha256_hex(
            &marshal(&CacheShapeInput {
                system_prompt: system_prompt.to_owned(),
                tool_schemas: &canonical,
            })
            .unwrap_or_default()
            .into_bytes(),
        ),
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct CacheShapeInput<'a> {
    system_prompt: String,
    tool_schemas: &'a [ToolSchema],
}

/// Orders schemas by (name, description, parameters) so reordered input cannot
/// change the hash.
pub fn normalize_tool_schemas(schemas: &[ToolSchema]) -> Vec<ToolSchema> {
    let mut out = schemas.to_vec();
    out.sort_by(|a, b| {
        a.name
            .cmp(&b.name)
            .then_with(|| a.description.cmp(&b.description))
            .then_with(|| render(a).cmp(&render(b)))
    });
    out
}

fn render(schema: &ToolSchema) -> String {
    serde_json::to_string(&schema.parameters).unwrap_or_default()
}

fn sha256_hex(bytes: &[u8]) -> String {
    let sum = Sha256::digest(bytes);
    let mut out = String::with_capacity(sum.len() * 2);
    for byte in sum {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

/// The frozen result of one builder run. Snapshots are shared across turns,
/// subagents, and frontends without locking: every accessor answers from a copy.
#[derive(Debug, Clone)]
pub struct RuntimeSnapshot {
    generation: u64,
    catalog: Catalog,
    system_prompt: String,
    tool_schemas: Vec<ToolSchema>,
    interceptor_chain: BTreeMap<String, Vec<Contribution>>,
    replacements: BTreeMap<Slot, ContributionSource>,
    diagnostics: Vec<String>,
    shape: CacheShape,
}

impl RuntimeSnapshot {
    /// Freezes an assembled set. The cache shape is computed here so no caller
    /// can publish a snapshot whose hashes disagree with its contents.
    pub(crate) fn frozen(
        generation: u64,
        catalog: Catalog,
        system_prompt: String,
        tool_schemas: Vec<ToolSchema>,
        interceptor_chain: BTreeMap<String, Vec<Contribution>>,
        replacements: BTreeMap<Slot, ContributionSource>,
        diagnostics: Vec<String>,
    ) -> Self {
        // The assembler normalizes the list it stores, not just the hashed
        // copy: `tool_schemas()` answers the same name-sorted order the hash
        // was computed from (Go assemble: `schemas = normalizeToolSchemas(schemas)`).
        let tool_schemas = normalize_tool_schemas(&tool_schemas);
        let shape = compute_cache_shape(&system_prompt, &tool_schemas);
        Self {
            generation,
            catalog,
            system_prompt,
            tool_schemas,
            interceptor_chain,
            replacements,
            diagnostics,
            shape,
        }
    }

    /// The build generation: stale cleanup compares it before closing anything.
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// A copy advancing the generation. The provider-visible fields, cache hash
    /// included, stay byte-for-byte, so a no-op rebuild costs no cache churn.
    pub fn with_generation(&self, generation: u64) -> Self {
        let mut copy = self.clone();
        copy.generation = generation;
        copy
    }

    /// A copy with the generation advanced and the interceptor chains and
    /// replacement slots rebuilt from live sidecar contributions. The system
    /// prompt, tool schemas, and cache hash stay identical: a provider or MCP
    /// backend roll must not churn the provider-visible prefix.
    pub fn with_live_contributions(&self, generation: u64, live: &[Contribution]) -> Self {
        let mut copy = self.clone();
        copy.generation = generation;
        // Plugin-scoped live kinds are dropped even when `live` is empty, which
        // is how a removed plugin leaves the snapshot.
        let mut catalog = Catalog::new();
        catalog.add(self.catalog.all().into_iter().filter(|ct| {
            !(ct.source.scope == Scope::new(crate::source::SCOPE_PLUGIN)
                && matches!(
                    ct.kind.as_str(),
                    KIND_INTERCEPTOR | KIND_PROVIDER | KIND_UI_ACTION | KIND_STRATEGY
                ))
        }));
        catalog.add(live.iter().cloned());

        let mut chains: BTreeMap<String, Vec<Contribution>> = BTreeMap::new();
        for ct in catalog.by_kind(ContributionKind::new(KIND_INTERCEPTOR)) {
            chains.entry(ct.id.clone()).or_default().push(ct);
        }
        for chain in chains.values_mut() {
            *chain = crate::intercept::sort_interceptors(chain);
        }

        let mut replacements: BTreeMap<Slot, ContributionSource> = self
            .replacements
            .iter()
            .filter(|(_, src)| src.scope != Scope::new(crate::source::SCOPE_PLUGIN))
            .map(|(slot, src)| (slot.clone(), src.clone()))
            .collect();
        for ct in catalog.by_kind(ContributionKind::new(KIND_STRATEGY)) {
            if let Some(slots) = ct.payload.replacement_slots() {
                for slot in slots {
                    replacements.insert(slot.clone(), ct.source.clone());
                }
            }
        }
        catalog.freeze();
        copy.catalog = catalog;
        copy.interceptor_chain = chains;
        copy.replacements = replacements;
        copy
    }

    /// The effective post-resolution catalog.
    pub fn catalog(&self) -> &Catalog {
        &self.catalog
    }

    /// The assembled system prompt text.
    pub fn system_prompt(&self) -> &str {
        &self.system_prompt
    }

    /// The canonical provider-visible tool schemas, as a copy.
    pub fn tool_schemas(&self) -> Vec<ToolSchema> {
        self.tool_schemas.clone()
    }

    /// The ordered interceptor chain per point. A point with no interceptors is
    /// absent, not empty.
    pub fn interceptor_chain(&self) -> BTreeMap<String, Vec<Contribution>> {
        self.interceptor_chain.clone()
    }

    /// The winning owner per replacement slot.
    pub fn replacements(&self) -> BTreeMap<Slot, ContributionSource> {
        self.replacements.clone()
    }

    /// Notes about the assembly: the shadowing disputes a collect build resolved
    /// with its ordinary winner rules. Empty means the build resolved cleanly.
    pub fn diagnostics(&self) -> Vec<String> {
        self.diagnostics.clone()
    }

    /// The fingerprint of the provider-visible prefix state.
    pub fn cache_hash(&self) -> &str {
        &self.shape.cache_hash
    }

    /// The two halves behind `cache_hash`.
    pub fn cache_shape(&self) -> CacheShape {
        self.shape.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::{KIND_TOOL, Payload, ToolDefinition};
    use crate::source::SCOPE_PLUGIN;

    fn frozen(schemas: Vec<ToolSchema>, prompt: &str) -> RuntimeSnapshot {
        RuntimeSnapshot::frozen(
            3,
            Catalog::new(),
            prompt.into(),
            schemas,
            BTreeMap::new(),
            BTreeMap::new(),
            Vec::new(),
        )
    }

    fn schema(name: &str, description: &str, parameters: serde_json::Value) -> ToolSchema {
        ToolSchema::render(name, description, &parameters)
    }

    #[test]
    fn equal_cache_hashes_mean_interchangeable_prefixes() {
        let a = frozen(
            vec![schema(
                "read",
                "reads",
                serde_json::json!({"type": "object"}),
            )],
            "sys",
        );
        let b = frozen(
            vec![schema(
                "read",
                "reads",
                serde_json::json!({"type": "object"}),
            )],
            "sys",
        );
        assert_eq!(a.cache_hash(), b.cache_hash());
        let c = frozen(
            vec![schema(
                "read",
                "reads differently",
                serde_json::json!({"type": "object"}),
            )],
            "sys",
        );
        assert_ne!(a.cache_hash(), c.cache_hash());
    }

    #[test]
    fn a_reordered_input_cannot_move_the_hash_and_the_stored_list_is_sorted() {
        let one = schema(
            "alpha",
            "a",
            serde_json::json!({"type":"object","required":["x","y"],"properties":{"x":{"type":"string"},"y":{"type":"string"}}}),
        );
        let two = schema("beta", "b", serde_json::json!({"type": "object"}));
        let forward = frozen(vec![one.clone(), two.clone()], "sys");
        let backward = frozen(vec![two, one], "sys");
        assert_eq!(forward.cache_hash(), backward.cache_hash());
        // The stored list answers the canonical order regardless of arrival
        // order: the assertion reads `tool_schemas()`, not the hash.
        for snap in [&forward, &backward] {
            assert_eq!(
                snap.tool_schemas()
                    .iter()
                    .map(|s| s.name.as_str())
                    .collect::<Vec<_>>(),
                vec!["alpha", "beta"]
            );
        }
    }

    #[test]
    fn the_cache_shape_matches_the_go_kernel_golden_bytes() {
        // Measured against the Go kernel with `go run ./temp/ext-oracle-a`
        // (throwaway, deleted after measurement): prompt "sys", one builtin
        // tool `read` with an empty description and `{"type":"object"}` params.
        let snap = frozen(
            vec![schema("read", "", serde_json::json!({"type": "object"}))],
            "sys",
        );
        let shape = snap.cache_shape();
        assert_eq!(
            shape.system_hash,
            "518b67e652531c5fe7e25d6b2c3b4ef6224e7d90da2091967dd47eb082b26a19"
        );
        assert_eq!(
            shape.tools_hash,
            "34f355ffb4f2d9e1a2c3b5fde387ceddec75137b830dfbf1811371a0c30886f0"
        );
        assert_eq!(
            shape.cache_hash,
            "3c09e0bf038bf053ad79045e6355015930d5d08a5f6e401c320ff5142684d270"
        );
        assert_eq!(
            serde_json::to_string(&snap.tool_schemas()).unwrap(),
            r#"[{"name":"read","description":"","parameters":{"properties":{},"required":[],"type":"object"}}]"#
        );
    }

    #[test]
    fn the_cache_shape_explains_which_half_moved() {
        let before = frozen(Vec::new(), "one");
        let prompt_moved = frozen(Vec::new(), "two");
        let tools_moved = frozen(
            vec![schema("read", "", serde_json::json!({"type": "object"}))],
            "one",
        );
        assert_ne!(
            before.cache_shape().system_hash,
            prompt_moved.cache_shape().system_hash
        );
        assert_eq!(
            before.cache_shape().tools_hash,
            prompt_moved.cache_shape().tools_hash
        );
        assert_ne!(
            before.cache_shape().tools_hash,
            tools_moved.cache_shape().tools_hash
        );
        assert_eq!(
            before.cache_shape().system_hash,
            tools_moved.cache_shape().system_hash
        );
    }

    #[test]
    fn advancing_the_generation_preserves_the_provider_visible_bytes() {
        let base = frozen(
            vec![schema("read", "", serde_json::json!({"type": "object"}))],
            "sys",
        );
        let advanced = base.with_generation(9);
        assert_eq!(advanced.generation(), 9);
        assert_eq!(advanced.cache_hash(), base.cache_hash());
        assert_eq!(advanced.cache_shape(), base.cache_shape());
        assert_eq!(advanced.tool_schemas(), base.tool_schemas());
        assert_eq!(advanced.system_prompt(), base.system_prompt());
    }

    fn interceptor(id: &str, priority: i32, scope: &str, payload: Payload) -> Contribution {
        Contribution {
            kind: ContributionKind::new(KIND_INTERCEPTOR),
            id: id.into(),
            source: ContributionSource::new(Scope::new(scope), "unit"),
            priority,
            payload,
            order: 0,
        }
    }

    #[test]
    fn a_live_roll_keeps_the_prefix_bytes_and_rebuilds_the_live_kinds() {
        let mut catalog = Catalog::new();
        catalog.add([
            interceptor(
                "tool.before",
                10,
                SCOPE_PLUGIN,
                Payload::Value(serde_json::Value::Null),
            ),
            interceptor(
                "tool.before",
                20,
                "project",
                Payload::Value(serde_json::Value::Null),
            ),
            Contribution {
                kind: ContributionKind::new(KIND_TOOL),
                id: "read".into(),
                source: ContributionSource::new(Scope::new("project"), "unit"),
                priority: 0,
                payload: Payload::Tool(ToolDefinition::new(
                    "read",
                    serde_json::json!({"type": "object"}),
                )),
                order: 0,
            },
        ]);
        let chains: BTreeMap<String, Vec<Contribution>> = vec![("tool.before".to_owned(), vec![])]
            .into_iter()
            .collect();
        let slot: Slot = crate::replace::parse_slot(crate::replace::SLOT_SYSTEM_PROMPT).unwrap();
        let mut replacements = BTreeMap::new();
        replacements.insert(
            slot.clone(),
            ContributionSource::new(Scope::new(SCOPE_PLUGIN), "unit"),
        );
        replacements.insert(
            crate::replace::Slot::tool("read"),
            ContributionSource::new(Scope::new("project"), "unit"),
        );
        let base = RuntimeSnapshot::frozen(
            4,
            catalog,
            "sys".into(),
            vec![schema("read", "", serde_json::json!({"type": "object"}))],
            chains,
            replacements,
            Vec::new(),
        );

        let rolled = base.with_live_contributions(
            5,
            &[interceptor(
                "tool.before",
                1,
                SCOPE_PLUGIN,
                Payload::Value(serde_json::Value::Null),
            )],
        );
        assert_eq!(rolled.generation(), 5);
        assert_eq!(rolled.cache_hash(), base.cache_hash());
        assert_eq!(rolled.tool_schemas(), base.tool_schemas());
        assert_eq!(rolled.system_prompt(), "sys");
        let chain = rolled
            .interceptor_chain()
            .get("tool.before")
            .cloned()
            .unwrap();
        assert_eq!(
            chain.iter().map(|ct| ct.priority).collect::<Vec<_>>(),
            vec![1, 20],
            "the plugin-scoped interceptor of the old generation is gone"
        );
        let owners = rolled.replacements();
        assert_eq!(
            owners.get(&slot).map(|src| src.scope.as_str()),
            None,
            "a plugin-owned slot claim never survives the roll"
        );
        assert!(owners.contains_key(&Slot::tool("read")));
    }

    #[test]
    fn a_live_strategy_re_takes_its_slot_without_moving_the_prefix() {
        let context = crate::replace::parse_slot(crate::replace::SLOT_CONTEXT).unwrap();
        // The previous owner still holds the slot in the base replacements, but
        // its strategy left with the old sidecar, so the live strategy is the
        // only claimant in the rebuilt catalog.
        let mut replacements = BTreeMap::new();
        replacements.insert(
            context.clone(),
            ContributionSource::new(Scope::new("project"), "old"),
        );
        let base = RuntimeSnapshot::frozen(
            4,
            Catalog::new(),
            "sys".into(),
            Vec::new(),
            BTreeMap::new(),
            replacements,
            Vec::new(),
        );

        let live = Contribution {
            kind: ContributionKind::new(KIND_STRATEGY),
            id: "new-strategy".into(),
            source: ContributionSource::new(Scope::new("project"), "live"),
            priority: 0,
            payload: Payload::Strategy(vec![context.clone()]),
            order: 0,
        };
        let rolled = base.with_live_contributions(5, &[live]);
        assert_eq!(rolled.cache_hash(), base.cache_hash());
        let owners = rolled.replacements();
        assert_eq!(
            owners.get(&context).map(|src| src.origin.as_str()),
            Some("live"),
            "the live strategy re-takes the slot it claims"
        );
    }

    #[test]
    fn an_empty_live_set_still_drops_the_plugin_kinds() {
        let mut catalog = Catalog::new();
        catalog.add([
            interceptor(
                "tool.before",
                10,
                SCOPE_PLUGIN,
                Payload::Value(serde_json::Value::Null),
            ),
            interceptor(
                "tool.after",
                10,
                "project",
                Payload::Value(serde_json::Value::Null),
            ),
        ]);
        let base = RuntimeSnapshot::frozen(
            1,
            catalog,
            "sys".into(),
            Vec::new(),
            BTreeMap::new(),
            BTreeMap::new(),
            Vec::new(),
        );
        let rolled = base.with_live_contributions(2, &[]);
        assert_eq!(
            rolled
                .catalog()
                .by_kind(ContributionKind::new(KIND_INTERCEPTOR))
                .iter()
                .map(|ct| ct.id.as_str())
                .collect::<Vec<_>>(),
            vec!["tool.after"]
        );
        assert_eq!(rolled.interceptor_chain().len(), 1);
    }

    #[test]
    fn accessors_hand_out_copies_of_the_frozen_state() {
        let mut catalog = Catalog::new();
        catalog.add([Contribution {
            kind: ContributionKind::new(KIND_TOOL),
            id: "read".into(),
            source: ContributionSource::new(Scope::new("project"), "unit"),
            priority: 0,
            payload: Payload::Value(serde_json::Value::Null),
            order: 0,
        }]);
        catalog.freeze();
        let snapshot = RuntimeSnapshot::frozen(
            1,
            catalog,
            "sys".into(),
            Vec::new(),
            BTreeMap::new(),
            BTreeMap::new(),
            vec!["note".into()],
        );
        assert_eq!(snapshot.diagnostics(), vec!["note".to_owned()]);
        assert_eq!(snapshot.catalog().len(), 1);
        assert_eq!(snapshot.interceptor_chain().len(), 0);
        assert_eq!(snapshot.replacements().len(), 0);
    }
}
