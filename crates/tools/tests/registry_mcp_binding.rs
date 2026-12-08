//! TOOL-006: one MCP server's catalog is merged onto the *live* registry with
//! its annotation metadata, portable aliases, disabled/held policy and the
//! scope-refusal identity (tools.md §1.7, Go `replaceDisabledMCP` /
//! `replaceHeldMCP`, `ext/plugin/scope_challenge.go`).
//!
//! The host hands the tools crate plain data (`McpServerBinding`); the registry
//! is what the runner then queries, so every assertion here is read back off
//! the assembled registry rather than off a private table.

#![forbid(unsafe_code)]

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use reasonix_tools::abi::Tool;
use reasonix_tools::registry::{
    CODE_MCP_INSUFFICIENT_SCOPE, CODE_MCP_SCOPE_UPGRADE_EXHAUSTED, CODE_MCP_TOOL_DISABLED,
    CODE_MCP_TOOL_HELD, HeldMcp, HeldMcpClass, McpBinding, Registry, ResolveCall,
    mcp_destructive_hint_of, mcp_scope_refusal, mcp_server_authorized_of,
};
use reasonix_tools::wiring::{
    McpServerBinding, McpServerTool, WireEnv, assemble_registry_with_env, assemble_tools_with_env,
    bind_mcp_server, mcp_server_prefix,
};
use serde_json::json;

fn binding(name: &str) -> McpBinding {
    McpBinding {
        package: "pkg".to_owned(),
        server: "filesystem".to_owned(),
        raw_name: name.to_owned(),
        visible_name: name.to_owned(),
        callable_name: format!("mcp__filesystem__{name}"),
        capability_id: format!("mcp-tool:filesystem/{name}"),
    }
}

fn read_tool() -> McpServerTool {
    McpServerTool::new(
        "read_file",
        "Read one file.",
        json!({"type": "object", "properties": {"path": {"type": "string"}}}),
    )
    .read_only(true)
}

fn catalog(authorized: bool) -> McpServerBinding {
    McpServerBinding::new("filesystem")
        .with_package("io.example.fs")
        .authorized(authorized)
        .with_tool(read_tool())
        .with_tool(
            McpServerTool::new(
                "delete_file",
                "Delete one file.",
                json!({"type": "object", "properties": {"path": {"type": "string"}}}),
            )
            .destructive(true),
        )
}

#[test]
fn a_server_catalog_is_bound_onto_the_live_registry_by_its_namespace() {
    let registry = assemble_registry_with_env(&WireEnv::new("C:/work/space"));
    let count = bind_mcp_server(&registry, &catalog(true));
    assert_eq!(count, 2, "both published tools land");

    assert_eq!(
        mcp_server_prefix("filesystem"),
        "mcp__filesystem__",
        "the namespace the host and the registry share"
    );
    assert!(registry.get("mcp__filesystem__read_file").is_some());
    assert!(registry.get("mcp__filesystem__delete_file").is_some());

    let bindings = registry.mcp_bindings();
    assert_eq!(bindings.len(), 2, "the live identity is discoverable");
    let read = bindings
        .iter()
        .find(|b| b.raw_name == "read_file")
        .expect("read_file bound");
    assert_eq!(read.server, "filesystem");
    assert_eq!(read.package, "io.example.fs");
    assert_eq!(read.callable_name, "mcp__filesystem__read_file");
    assert_eq!(read.capability_id, "mcp-tool:filesystem/read_file");
}

#[test]
fn portable_aliases_resolve_to_the_one_namespaced_card() {
    let registry = assemble_registry_with_env(&WireEnv::new("C:/work/space"));
    bind_mcp_server(&registry, &catalog(true));

    for alias in [
        "mcp__filesystem__read_file",
        "filesystem/read_file",
        "mcp-tool:filesystem/read_file",
    ] {
        match registry.resolve_call(alias) {
            ResolveCall::Exact(tool) => assert_eq!(tool.name(), "mcp__filesystem__read_file"),
            other => panic!("{alias} must resolve exactly, got {other:?}"),
        }
    }
    assert!(
        matches!(
            registry.resolve_call("filesystem/missing"),
            ResolveCall::Unknown
        ),
        "an unknown portable reference resolves to nothing"
    );
}

#[test]
fn the_server_annotations_ride_the_card_as_capabilities() {
    let registry = assemble_registry_with_env(&WireEnv::new("C:/work/space"));
    bind_mcp_server(&registry, &catalog(true));

    let read = registry
        .get("mcp__filesystem__read_file")
        .expect("read card");
    assert!(read.read_only(), "readOnlyHint rides the card");
    assert!(!mcp_destructive_hint_of(read.as_ref()));
    assert!(mcp_server_authorized_of(read.as_ref()));

    let delete = registry
        .get("mcp__filesystem__delete_file")
        .expect("delete card");
    assert!(!delete.read_only());
    assert!(
        mcp_destructive_hint_of(delete.as_ref()),
        "destructiveHint must reach the approval catalog"
    );
    assert!(mcp_server_authorized_of(delete.as_ref()));

    // An unauthorized session says so: the hint is per server, not guessed
    // from the tool's name or its read-only flag.
    let registry = assemble_registry_with_env(&WireEnv::new("C:/work/space"));
    bind_mcp_server(&registry, &catalog(false));
    let read = registry
        .get("mcp__filesystem__read_file")
        .expect("read card");
    assert!(!mcp_server_authorized_of(read.as_ref()));
}

#[test]
fn a_disabled_definition_is_refused_before_it_can_register() {
    let registry = assemble_registry_with_env(&WireEnv::new("C:/work/space"));
    // The host publishes only the definitions it may serve; the disabled
    // record names the one it withheld.
    let mut configured = McpServerBinding::new("filesystem")
        .with_package("io.example.fs")
        .authorized(true)
        .with_tool(read_tool());
    configured.disabled = vec![binding("delete_file")];
    bind_mcp_server(&registry, &configured);

    let refusal = registry
        .mcp_refusal("mcp__filesystem__delete_file")
        .expect("the configuration policy answers for this name");
    assert_eq!(refusal.code, CODE_MCP_TOOL_DISABLED);
    assert!(
        registry.mcp_refusal("filesystem/delete_file").is_some(),
        "the server-qualified alias is refused too, so a portable call cannot slip past"
    );
    assert!(
        registry.get("mcp__filesystem__read_file").is_some(),
        "a sibling tool stays registered"
    );
    assert!(
        registry.get("mcp__filesystem__delete_file").is_none(),
        "a disabled definition is policy-recalled, not served"
    );
}

#[test]
fn a_held_definition_is_refused_with_its_class() {
    let registry = assemble_registry_with_env(&WireEnv::new("C:/work/space"));
    let mut configured = catalog(true);
    configured.held = vec![HeldMcp {
        binding: binding("fresh_tool"),
        class: HeldMcpClass::Changed,
    }];
    bind_mcp_server(&registry, &configured);

    let refusal = registry
        .mcp_refusal("mcp__filesystem__fresh_tool")
        .expect("a held definition answers with a typed refusal");
    assert_eq!(refusal.code, CODE_MCP_TOOL_HELD);
    assert!(
        refusal.message.contains("changed"),
        "the refusal names how the definition drifted: {}",
        refusal.message
    );
}

#[test]
fn an_empty_catalog_withdraws_the_previous_namespace() {
    // `tools/list_changed` can withdraw every tool: the swap replaces the
    // namespace instead of appending, so no stale card survives.
    let registry = assemble_registry_with_env(&WireEnv::new("C:/work/space"));
    bind_mcp_server(&registry, &catalog(true));
    let empty = McpServerBinding::new("filesystem");
    bind_mcp_server(&registry, &empty);
    assert!(
        !registry
            .names()
            .iter()
            .any(|name| name.starts_with("mcp__filesystem__")),
        "a withdrawn catalog leaves nothing behind"
    );
}

#[test]
fn the_scope_refusals_carry_the_contract_codes_and_no_scope_names() {
    let first = mcp_scope_refusal("filesystem", false);
    assert_eq!(first.code, CODE_MCP_INSUFFICIENT_SCOPE);
    assert!(
        first.message.contains("Only the user can authorize more"),
        "the model is told to wait: {}",
        first.message
    );
    assert!(!first.message.contains("scope:"));
    assert!(!first.message.to_ascii_lowercase().contains("files:write"));

    let exhausted = mcp_scope_refusal("filesystem", true);
    assert_eq!(exhausted.code, CODE_MCP_SCOPE_UPGRADE_EXHAUSTED);
    assert!(
        exhausted.message.contains("Do not retry"),
        "an exhausted upgrade is final: {}",
        exhausted.message
    );
}

#[test]
fn assembly_binds_execution_authority_onto_every_mcp_card() {
    // Go `bindMCPRuntime`: permission/sandbox gates wrap an adapter once, and
    // a catalog arriving after assembly must still run through them.
    let calls = Arc::new(AtomicUsize::new(0));
    let counter = calls.clone();
    let env = WireEnv::new("C:/work/space").with_mcp_execution_authority(Arc::new(
        move |tool: Arc<dyn Tool>| {
            counter.fetch_add(1, Ordering::SeqCst);
            tool
        },
    ));
    let assembled = assemble_tools_with_env(&env);
    assert_eq!(calls.load(Ordering::SeqCst), 0);

    bind_mcp_server(assembled.registry(), &catalog(true));
    assert_eq!(
        calls.load(Ordering::SeqCst),
        2,
        "every MCP adapter registered after assembly passes the authority"
    );
}

#[test]
fn a_registry_without_authority_leaves_cards_unwrapped() {
    let registry = Registry::default();
    bind_mcp_server(&registry, &catalog(true));
    assert_eq!(registry.mcp_bindings().len(), 2);
}
