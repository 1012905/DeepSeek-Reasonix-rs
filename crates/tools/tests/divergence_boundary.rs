//! TOOL-057 boundary-effect tests for the tools.md §8 divergences.
//!
//! D1 (§3.9, §8.1): `task`, `read_only_task`, `parallel_tasks` and `fleet`
//! are never registered; a provider-sent call resolves through the same
//! unknown-tool path as the reference.
//!
//! D4 (§6.5, §8.4): the retrieval V2 shadow ranker (BM25F field weighting,
//! code-symbol splitting, mixed CJK uni+bigrams) has no production caller;
//! the `docs` tool ranks V1 only and exposes no v2 entry point.
//!
//! D2 (§7.6, §8.2) — the write_file/edit_file/multi_edit preview session-temp
//! asymmetry — stays a documented conclusion: no built-in implements the
//! `Previewer` capability yet, so its executable assertion lands with the
//! Previewer port (TOOL-055).

use reasonix_tools::builtin::{docs_tool, load_catalog};
use reasonix_tools::wiring::assemble_registry;
use reasonix_tools::{CallContext, Registry, ResolveCall};
use serde_json::json;

const LEGACY_DELEGATORS: [&str; 4] = ["task", "read_only_task", "parallel_tasks", "fleet"];

#[test]
fn legacy_delegators_never_register_on_the_assembled_live_registry() {
    let registry = assemble_registry("C:/work/space");
    for name in LEGACY_DELEGATORS {
        assert!(
            registry.get(name).is_none(),
            "{name} must not be a registered tool"
        );
        assert!(
            matches!(registry.resolve_call(name), ResolveCall::Unknown),
            "{name} must resolve through the unknown-tool path"
        );
        assert!(
            !registry.names().contains(&name.to_owned()),
            "{name} must not appear in the provider-visible name list"
        );
    }
    // The real delegation surface the reference does register stays intact:
    // spawn_agents plus the sub-agent result reader.
    for name in ["spawn_agents", "read_subagent_result"] {
        assert!(
            registry.get(name).is_some(),
            "{name} is the registered delegation pair"
        );
    }
}

#[test]
fn docs_tool_exposes_only_the_v1_ranking_surface() {
    let catalog = load_catalog(&[(
        "GUIDE.md".to_owned(),
        "# Getting Started\n\nConfigure an MCP server in settings.\n".to_owned(),
    )])
    .expect("sample catalog loads");
    let tool = docs_tool(Some(catalog));

    // The provider-facing schema offers the V1 search/read/list operations
    // only; there is no v2 ranker entry point.
    let schema = tool.schema();
    let operations = schema["properties"]["operation"]["enum"]
        .as_array()
        .expect("operation enum");
    let mut operations: Vec<&str> = operations.iter().filter_map(|v| v.as_str()).collect();
    operations.sort_unstable();
    assert_eq!(operations, ["list", "read", "search"]);

    // Search ranks through the V1 BM25 path and returns a scored section.
    let output = tool
        .execute(
            &CallContext::new(),
            &json!({"operation": "search", "query": "MCP"}),
        )
        .expect("search runs");
    assert!(output.contains("score="));
}

#[test]
fn empty_registry_resolves_every_legacy_delegator_as_unknown() {
    let registry = Registry::new();
    for name in LEGACY_DELEGATORS {
        assert!(matches!(registry.resolve_call(name), ResolveCall::Unknown));
    }
}
