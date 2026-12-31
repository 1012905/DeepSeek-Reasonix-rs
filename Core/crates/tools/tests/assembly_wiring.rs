//! TOOL-036 exercised end to end: the live registry is built by walking the
//! frozen sixteen-step order, so each domain's tools must appear at their
//! insertion point, exactly once.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use reasonix_tools::abi::CallContext;
use reasonix_tools::assembly;
use reasonix_tools::builtin;
use reasonix_tools::builtin::memory::{
    MemoryArchiveOutcome, MemoryListRequest, MemoryListResponse, MemorySaveRequest,
    MemorySaveResult, MemorySearchRequest, MemorySearchResponse, MemoryStore, MemoryToolError,
};
use reasonix_tools::wiring::{
    ExternalToolDescriptor, MemoryMode, MemoryProactiveMode, MemoryToolPolicy, WireEnv,
    assemble_registry, assemble_registry_with_env, assembled_tools, register_external_tools,
    step_of,
};
use serde_json::json;

fn env() -> WireEnv {
    WireEnv::new("C:/work/space")
}

#[test]
fn the_walk_keeps_every_frozen_step_in_order() {
    // A walk that reorders or skips a step would still produce tools; the
    // table plus the proxy/gate guard is what pins the numbering.
    assembly::validate().expect("the frozen table still validates");
    let suppliers = assembly::builtin_suppliers();
    let mut seen: Vec<u16> = suppliers.iter().map(|s| s.step).collect();
    seen.sort_unstable();
    assert_eq!(
        seen,
        (1..=assembly::EXPECTED_STEP_COUNT as u16).collect::<Vec<u16>>(),
        "every step 1..=16 must be walked"
    );
}

#[test]
fn every_domain_lands_at_its_insertion_point() {
    let env = env();
    let anchors: [(&str, u16); 10] = [
        ("web_fetch", 2),
        ("import_web_image", 2),
        ("read_video", 3),
        ("render_chart", 3),
        ("present_files", 3),
        ("browser_open", 5),
        ("computer_read", 5),
        ("todo_write", 9),
        ("compress", 2),
        ("context_budget", 2),
    ];
    for (name, want) in anchors {
        assert_eq!(
            step_of(name, &env),
            Some(want),
            "{name} must register at step {want}"
        );
    }
}

#[test]
fn skill_and_session_tools_land_in_their_batches() {
    let env = env();
    assert_eq!(step_of("complete_step", &env), Some(9));
    assert_eq!(step_of("docs", &env), Some(9));
    assert_eq!(step_of("ask", &env), Some(9));
    assert_eq!(step_of("run_skill", &env), Some(12));
    assert_eq!(step_of("read_skill", &env), Some(12));
    assert_eq!(step_of("slash_command", &env), Some(12));
    assert_eq!(step_of("install_source", &env), Some(11));
    assert_eq!(step_of("spawn_agents", &env), Some(8));
}

#[test]
fn no_name_is_registered_twice() {
    let env = env();
    let names: Vec<String> = assembled_tools(&env)
        .iter()
        .map(|tool| tool.name().to_owned())
        .collect();
    let mut sorted = names.clone();
    sorted.sort();
    sorted.dedup();
    assert_eq!(
        sorted.len(),
        names.len(),
        "a duplicate registration would shadow a tool silently"
    );
}

#[test]
fn the_runtime_registry_resolves_the_domains_and_the_new_tools() {
    let registry = assemble_registry("C:/work/space");
    for name in [
        "web_fetch",
        "browser_read",
        "computer_act",
        "read_video",
        "render_chart",
        "todo_write",
        "docs",
        "run_skill",
        "install_skill",
        "spawn_agents",
        "read_subagent_result",
        "view_image",
        "await_user",
    ] {
        assert!(
            registry.get(name).is_some(),
            "{name} must be resolvable from the assembled registry"
        );
    }
}

#[test]
fn default_session_step_registers_all_memory_tools_at_the_go_position() {
    let env = env();
    for name in ["memory", "remember", "forget"] {
        assert_eq!(step_of(name, &env), Some(9), "{name} belongs to step 9");
    }
    let names: Vec<String> = assembled_tools(&env)
        .iter()
        .map(|tool| tool.name().to_owned())
        .collect();
    let docs = names.iter().position(|name| name == "docs").unwrap();
    let memory = names.iter().position(|name| name == "memory").unwrap();
    let remember = names.iter().position(|name| name == "remember").unwrap();
    let forget = names.iter().position(|name| name == "forget").unwrap();
    let ask = names.iter().position(|name| name == "ask").unwrap();
    let await_user = names.iter().position(|name| name == "await_user").unwrap();
    assert!(docs < memory && memory < remember && remember < forget);
    assert!(forget < ask && ask < await_user);
}

#[test]
fn memory_policy_gates_retrieval_and_proactive_write_but_never_forget() {
    let env = WireEnv {
        memory_policy: MemoryToolPolicy {
            retrieval: MemoryMode::Off,
            proactive: MemoryProactiveMode::Off,
        },
        ..env()
    };
    assert_eq!(step_of("memory", &env), None);
    assert_eq!(step_of("remember", &env), None);
    assert_eq!(step_of("forget", &env), Some(9));
}

#[test]
fn ask_and_auto_proactive_modes_both_offer_remember() {
    for proactive in [MemoryProactiveMode::Ask, MemoryProactiveMode::Auto] {
        let env = WireEnv {
            memory_policy: MemoryToolPolicy {
                retrieval: MemoryMode::Off,
                proactive,
            },
            ..env()
        };
        assert_eq!(step_of("memory", &env), None);
        assert_eq!(step_of("remember", &env), Some(9));
        assert_eq!(step_of("forget", &env), Some(9));
    }
}

#[test]
fn default_registry_carries_memory_cards_even_without_an_adapter() {
    let registry = assemble_registry("C:/work/space");
    for name in ["memory", "remember", "forget"] {
        assert!(registry.get(name).is_some(), "{name} is a default card");
    }
    let output = registry
        .get("memory")
        .unwrap()
        .execute(&CallContext::new(), &json!({"operation": "list"}))
        .unwrap();
    assert_eq!(output, "Memory store is unavailable.");
    for (name, args) in [
        (
            "remember",
            json!({"description": "disabled", "body": "body"}),
        ),
        ("forget", json!({"name": "disabled.md"})),
    ] {
        let error = registry
            .get(name)
            .unwrap()
            .execute(&CallContext::new(), &args)
            .unwrap_err();
        assert_eq!(
            error.downcast_ref::<MemoryToolError>(),
            Some(&MemoryToolError::StoreUnavailable)
        );
    }
}

struct CountingStore {
    searches: AtomicUsize,
}

impl MemoryStore for CountingStore {
    fn project_store_available(&self) -> bool {
        true
    }

    fn slug(&self, value: &str) -> String {
        value.to_owned()
    }

    fn search(
        &self,
        _request: MemorySearchRequest,
    ) -> Result<MemorySearchResponse, Box<dyn std::error::Error + Send + Sync>> {
        self.searches.fetch_add(1, Ordering::SeqCst);
        Ok(MemorySearchResponse {
            text: "injected store".to_owned(),
            unreadable: Vec::new(),
        })
    }

    fn read_and_record_use(
        &self,
        _name: &str,
    ) -> Result<
        Option<reasonix_tools::builtin::memory::MemoryRecord>,
        Box<dyn std::error::Error + Send + Sync>,
    > {
        Ok(None)
    }

    fn read(
        &self,
        _name: &str,
    ) -> Result<
        Option<reasonix_tools::builtin::memory::MemoryRecord>,
        Box<dyn std::error::Error + Send + Sync>,
    > {
        Ok(None)
    }

    fn list(
        &self,
        _request: MemoryListRequest,
    ) -> Result<MemoryListResponse, Box<dyn std::error::Error + Send + Sync>> {
        Ok(MemoryListResponse::default())
    }

    fn save(
        &self,
        _request: MemorySaveRequest,
    ) -> Result<MemorySaveResult, Box<dyn std::error::Error + Send + Sync>> {
        Err(Box::new(std::io::Error::other("not used")))
    }

    fn archive(
        &self,
        _name: &str,
    ) -> Result<MemoryArchiveOutcome, Box<dyn std::error::Error + Send + Sync>> {
        Ok(MemoryArchiveOutcome { archived: false })
    }
}

#[test]
fn registry_assembly_accepts_the_injected_memory_port() {
    let store = Arc::new(CountingStore {
        searches: AtomicUsize::new(0),
    });
    let env = WireEnv {
        memory_store: Some(store.clone()),
        ..env()
    };
    let registry = assemble_registry_with_env(&env);
    let output = registry
        .get("memory")
        .unwrap()
        .execute(
            &CallContext::new(),
            &json!({"operation": "search", "query": "fact"}),
        )
        .unwrap();
    assert_eq!(output, "injected store");
    assert_eq!(store.searches.load(Ordering::SeqCst), 1);
}

#[test]
fn protected_assembly_forks_one_shared_views_record_across_the_file_tools() {
    // Go bindFileViews (boot/file_views.go:14): when changed-file protection
    // is on, write_file/edit_file/multi_edit share one actor-owned record.
    let env = WireEnv {
        protect_views: true,
        ..env()
    };
    let registry = assemble_registry_with_env(&env);

    let write = registry.get("write_file").expect("write_file registered");
    let edit = registry.get("edit_file").expect("edit_file registered");
    let multi = registry.get("multi_edit").expect("multi_edit registered");
    let w = write
        .as_any()
        .downcast_ref::<builtin::WriteFileTool>()
        .unwrap();
    let e = edit
        .as_any()
        .downcast_ref::<builtin::EditFileTool>()
        .unwrap();
    let m = multi
        .as_any()
        .downcast_ref::<builtin::MultiEditTool>()
        .unwrap();

    let read = registry.get("read_file").expect("read_file registered");
    let r = read
        .as_any()
        .downcast_ref::<builtin::ReadFileTool>()
        .unwrap();
    let wv = w
        .views
        .as_ref()
        .expect("write_file bound to the shared record");
    let ev = e
        .views
        .as_ref()
        .expect("edit_file bound to the shared record");
    let mv = m
        .views
        .as_ref()
        .expect("multi_edit bound to the shared record");
    let rv = r
        .views
        .as_ref()
        .expect("read_file bound to the shared record");
    assert!(
        Arc::ptr_eq(wv, ev),
        "the fork shares one record across tools"
    );
    assert!(Arc::ptr_eq(wv, mv));
    assert!(Arc::ptr_eq(wv, rv), "read_file shares the same record");
}

#[test]
fn unprotected_assembly_leaves_the_file_tools_without_a_views_hook() {
    // Go bindFileViews returns early when protection is off; the tools then
    // carry an absent hook and record/check nothing.
    let env = WireEnv {
        protect_views: false,
        ..env()
    };
    let registry = assemble_registry_with_env(&env);

    let write = registry.get("write_file").expect("write_file registered");
    let edit = registry.get("edit_file").expect("edit_file registered");
    let multi = registry.get("multi_edit").expect("multi_edit registered");
    let w = write
        .as_any()
        .downcast_ref::<builtin::WriteFileTool>()
        .unwrap();
    let e = edit
        .as_any()
        .downcast_ref::<builtin::EditFileTool>()
        .unwrap();
    let m = multi
        .as_any()
        .downcast_ref::<builtin::MultiEditTool>()
        .unwrap();
    let read = registry.get("read_file").expect("read_file registered");
    let r = read
        .as_any()
        .downcast_ref::<builtin::ReadFileTool>()
        .unwrap();
    assert!(w.views.is_none());
    assert!(e.views.is_none());
    assert!(m.views.is_none());
    assert!(r.views.is_none());
}

#[test]
fn assembled_readers_carry_the_wire_read_roots() {
    // Go `resolveToolEnvironment` readRoots/writeRoots split: the read/list/search
    // built-ins receive the configured read roots; an empty list leaves them
    // unconfined, mirroring Go's nil readRoots (workspace.go:84-97).
    let root = tempfile::tempdir().unwrap();
    let env = WireEnv {
        read_roots: vec![root.path().to_string_lossy().into_owned()],
        ..env()
    };
    let registry = assemble_registry_with_env(&env);
    let want = builtin::real_read_roots(&env.read_roots);

    let rf_tool = registry.get("read_file").unwrap();
    let rf = rf_tool
        .as_any()
        .downcast_ref::<builtin::ReadFileTool>()
        .unwrap();
    let ls_tool = registry.get("ls").unwrap();
    let ls = ls_tool
        .as_any()
        .downcast_ref::<builtin::ListDirTool>()
        .unwrap();
    let glob_tool = registry.get("glob").unwrap();
    let glob = glob_tool
        .as_any()
        .downcast_ref::<builtin::GlobTool>()
        .unwrap();
    let index_tool = registry.get("code_index").unwrap();
    let index = index_tool
        .as_any()
        .downcast_ref::<builtin::CodeIndexTool>()
        .unwrap();
    assert_eq!(rf.read_roots, want);
    assert_eq!(ls.read_roots, want);
    assert_eq!(glob.read_roots, want);
    assert_eq!(index.read_roots, want);

    // The default env passes no read roots, so every reader stays unconfined.
    let default_registry = assemble_registry_with_env(&WireEnv::default());
    let default_tool = default_registry.get("read_file").unwrap();
    let default_rf = default_tool
        .as_any()
        .downcast_ref::<builtin::ReadFileTool>()
        .unwrap();
    assert!(default_rf.read_roots.is_empty());
}

#[test]
fn changed_files_protected_flag_maps_into_the_views_fork() {
    // Go `ChangedFilesProtected`: nil → protected on; Some(false) opts out.
    let on_unset = env().with_changed_files_protected(None);
    assert!(on_unset.protect_views);
    let on_explicit = env().with_changed_files_protected(Some(true));
    assert!(on_explicit.protect_views);
    let off = env().with_changed_files_protected(Some(false));
    assert!(!off.protect_views);
}

#[test]
fn protected_assembly_binds_delete_symbol_to_the_shared_record() {
    let protected_env = WireEnv {
        protect_views: true,
        ..env()
    };
    let registry = assemble_registry_with_env(&protected_env);

    let delete = registry
        .get("delete_symbol")
        .expect("delete_symbol registered");
    let d = delete
        .as_any()
        .downcast_ref::<builtin::DeleteSymbolTool>()
        .unwrap();
    let write = registry.get("write_file").expect("write_file registered");
    let w = write
        .as_any()
        .downcast_ref::<builtin::WriteFileTool>()
        .unwrap();
    let dv = d
        .views
        .as_ref()
        .expect("delete_symbol bound to the shared record");
    let wv = w
        .views
        .as_ref()
        .expect("write_file bound to the shared record");
    assert!(
        Arc::ptr_eq(dv, wv),
        "the fork shares one record with the writers"
    );

    let unprotected_registry = assemble_registry_with_env(&WireEnv {
        protect_views: false,
        ..env()
    });
    let ud_tool = unprotected_registry
        .get("delete_symbol")
        .expect("delete_symbol registered");
    let ud = ud_tool
        .as_any()
        .downcast_ref::<builtin::DeleteSymbolTool>()
        .unwrap();
    assert!(ud.views.is_none());
}

#[test]
fn the_conditional_surfaces_anchor_to_real_suppliers() {
    // The eight conditional faces (view image, web search, fetch chain,
    // install source, slash command, mcp connect and the two extension
    // surfaces) each name a supplier and a step; a drift in either fails here
    // instead of silently landing at a stale anchor.
    let anchors =
        assembly::resolve_conditional_anchors(builtin::conditional::conditional_surfaces())
            .expect("every conditional surface anchors to a frozen supplier");
    assert_eq!(anchors.len(), 8);
}

#[test]
fn bash_is_registered_in_the_production_registry() {
    // Go step 2 addBuiltins registers the shell tool with the plain builtin
    // batch. The production constructor (`assemble_registry_with_env`) must
    // surface it: a registry without bash leaves the model no shell channel.
    let env = env();
    assert_eq!(
        step_of("bash", &env),
        Some(2),
        "bash belongs to the builtin step"
    );
    let registry = assemble_registry_with_env(&env);
    let bash = registry
        .get("bash")
        .expect("bash resolvable from the production registry");
    assert_eq!(bash.name(), "bash");
    assert!(
        !bash.read_only(),
        "bash mutates the workspace, so it is not read-only"
    );
}

#[test]
fn a_zero_configured_timeout_falls_back_to_the_host_cap() {
    // No configured cap (WireEnv::default carries ZERO): the assembled bash
    // tool must still carry the built-in host cap, so a hung command gets a
    // deadline instead of an unbounded `try_wait`. A zero entry is never an
    // "uncapped" identity.
    let registry = assemble_registry_with_env(&WireEnv::default());
    let bash = registry.get("bash").expect("bash registered");
    let tool = bash
        .as_any()
        .downcast_ref::<builtin::BashTool>()
        .expect("the bash card is the concrete tool");
    assert!(
        !tool.timeout.is_zero(),
        "the assembled bash tool must bind a non-zero host cap"
    );
    assert_eq!(tool.timeout, builtin::DEFAULT_HOST_TIMEOUT);
}

#[test]
fn a_configured_non_zero_timeout_wins_over_the_host_cap() {
    // A positive configured value overrides the built-in cap; the assembly
    // passes it through unchanged instead of clamping to the default.
    let env = WireEnv {
        bash_timeout: Duration::from_secs(45),
        ..env()
    };
    let registry = assemble_registry_with_env(&env);
    let bash = registry.get("bash").expect("bash registered");
    let tool = bash
        .as_any()
        .downcast_ref::<builtin::BashTool>()
        .expect("the bash card is the concrete tool");
    assert_eq!(tool.timeout, Duration::from_secs(45));
}

/// The launch spec crosses the assembly walk in one step: the builtin batch
/// copies `WireEnv.bash_spec` onto the card instead of composing a second
/// confinement answer, so the roots and the mode a host projected are what the
/// tool hands the OS backend (HOST-103).
#[test]
fn the_declared_launch_spec_lands_on_the_assembled_card() {
    let declared = reasonix_safety::sandbox::Spec {
        mode: reasonix_safety::sandbox::MODE_ENFORCE.to_owned(),
        write_roots: vec![String::from("/srv/project")],
        forbid_read_roots: vec![String::from("/home/user/.ssh")],
        allow_devices: vec![String::from("/dev/tty")],
        network: false,
        ..reasonix_safety::sandbox::Spec::default()
    };
    let env = WireEnv {
        bash_spec: declared.clone(),
        ..env()
    };
    let registry = assemble_registry_with_env(&env);
    let bash = registry.get("bash").expect("bash registered");
    let tool = bash
        .as_any()
        .downcast_ref::<builtin::BashTool>()
        .expect("the bash card is the concrete tool");
    assert!(tool.spec.enforce(), "the declared mode reached the card");
    assert_eq!(tool.spec.write_roots, declared.write_roots);
    assert_eq!(tool.spec.forbid_read_roots, declared.forbid_read_roots);
    assert_eq!(tool.spec.allow_devices, declared.allow_devices);
    assert!(!tool.spec.network);
}

/// The other arm of the same seam: an environment that declares no sandbox
/// assembles the card it assembled before the projection existed. A host that
/// never projects one must not gain confinement it did not ask for.
#[test]
fn an_env_that_declares_no_sandbox_assembles_an_unconfining_card() {
    let registry = assemble_registry_with_env(&WireEnv::default());
    let bash = registry.get("bash").expect("bash registered");
    let tool = bash
        .as_any()
        .downcast_ref::<builtin::BashTool>()
        .expect("the bash card is the concrete tool");
    assert!(
        !tool.spec.enforce(),
        "the zero spec never asks for enforcement: {:?}",
        tool.spec
    );
    assert!(
        tool.spec.engine.is_none() && tool.spec.write_roots.is_empty(),
        "an undeclared sandbox binds nothing: {:?}",
        tool.spec.write_roots
    );
}

#[test]
fn configured_mcp_server_tools_land_in_the_assembled_registry() {
    // The two production constructors merge the ext tool set after the built-in
    // batch. A configured (fake) server contributes `mcp__<server>__<tool>`
    // cards; the merged registry must resolve them by their namespaced names.
    let registry = assemble_registry_with_env(&env());
    let external = vec![
        ExternalToolDescriptor {
            name: "mcp__filesystem__read_file".to_owned(),
            description: "Read a file through the filesystem server.".to_owned(),
            schema: json!({"type": "object", "properties": {"path": {"type": "string"}}}),
            ..ExternalToolDescriptor::default()
        },
        ExternalToolDescriptor {
            name: "mcp__filesystem__write_file".to_owned(),
            description: "Write a file through the filesystem server.".to_owned(),
            schema: json!({"type": "object"}),
            ..ExternalToolDescriptor::default()
        },
    ];
    register_external_tools(&registry, &external);

    for descriptor in &external {
        let card = registry
            .get(&descriptor.name)
            .expect("the configured MCP tool lands in the registry");
        assert_eq!(card.description(), descriptor.description);
        assert_eq!(card.schema(), descriptor.schema);
    }
    assert!(
        registry
            .names()
            .iter()
            .any(|name| name.starts_with("mcp__filesystem__"))
    );
}

#[test]
fn unconfigured_runtime_registers_no_external_tools() {
    // No configured server means the ext slice is empty; merging it must leave
    // the built-in surface unchanged, with no `mcp__` card advertised.
    let registry = assemble_registry_with_env(&env());
    register_external_tools(&registry, &[]);
    assert!(
        registry
            .names()
            .iter()
            .all(|name| !name.starts_with("mcp__")),
        "an unconfigured runtime advertises no MCP tools"
    );
}
