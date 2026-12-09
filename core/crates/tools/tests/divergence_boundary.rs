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
//! asymmetry: write_file's preview expands a session-temp spelling, while
//! edit_file and multi_edit previews resolve only against work_dir. The
//! asymmetry is reproduced, not unified; `preview_session_temp_asymmetry`
//! pins it against the three Previewer implementations.

use std::sync::Arc;

use reasonix_tools::builtin::{
    EditFileTool, MultiEditTool, SessionTempSource, WriteFileTool, docs_tool, load_catalog,
};
use reasonix_tools::wiring::assemble_registry;
use reasonix_tools::{CallContext, PreviewChange, Previewer, Registry, ResolveCall};
use serde_json::{Value, json};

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

struct FixedTemp(String);

impl SessionTempSource for FixedTemp {
    fn dir(&self) -> Option<String> {
        Some(self.0.clone())
    }
}

fn preview_of<T: Previewer>(tool: &T, args: &Value) -> PreviewChange {
    tool.preview(&CallContext::new(), args)
        .expect("preview must succeed for the asymmetry probe")
}

#[test]
fn preview_session_temp_asymmetry_matches_d2() {
    let base = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../target/test-tmp");
    std::fs::create_dir_all(&base).unwrap();
    let work = tempfile::Builder::new()
        .prefix("d2-work")
        .tempdir_in(&base)
        .unwrap();
    let temp = tempfile::Builder::new()
        .prefix("d2-temp")
        .tempdir_in(&base)
        .unwrap();
    let work_dir = std::fs::canonicalize(work.path())
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let temp_dir = std::fs::canonicalize(temp.path())
        .unwrap()
        .to_string_lossy()
        .into_owned();

    // A literal `$TMPDIR` folder under the work dir, so the edit/multi preview
    // that does NOT expand the spelling resolves to a real file.
    let literal_dir = work.path().join("$TMPDIR");
    std::fs::create_dir_all(&literal_dir).unwrap();
    let literal_file = literal_dir.join("seed.txt");
    std::fs::write(&literal_file, "alpha\nbeta\n").unwrap();

    let source: Option<Arc<dyn SessionTempSource>> = Some(Arc::new(FixedTemp(temp_dir.clone())));
    let w = WriteFileTool {
        session_temp: source.clone(),
        work_dir: work_dir.clone(),
        ..WriteFileTool::default()
    };
    let e = EditFileTool {
        session_temp: source.clone(),
        work_dir: work_dir.clone(),
        ..EditFileTool::default()
    };
    let m = MultiEditTool {
        session_temp: source.clone(),
        work_dir: work_dir.clone(),
        ..MultiEditTool::default()
    };

    let args_path = "$TMPDIR/seed.txt";

    // write_file's preview expands the spelling into the session temp dir
    // (Go preview.go:35).
    let write_change = preview_of(&w, &json!({"path": args_path, "content": "x\n"}));
    assert!(
        write_change.path.starts_with(&temp_dir),
        "write_file preview must expand the session-temp spelling, got {}",
        write_change.path
    );

    // edit_file's preview resolves only against work_dir (Go preview.go:69):
    // it sees the literal $TMPDIR folder, never the session temp dir.
    let edit_change = preview_of(
        &e,
        &json!({"path": args_path, "old_string": "alpha", "new_string": "ALPHA"}),
    );
    assert!(
        edit_change.path.starts_with(&work_dir),
        "edit_file preview must resolve under work_dir, got {}",
        edit_change.path
    );
    assert!(
        !edit_change.path.starts_with(&temp_dir),
        "edit_file preview must not expand the session-temp spelling: {}",
        edit_change.path
    );

    // multi_edit's preview shares the same work_dir-only resolution
    // (Go preview.go:111).
    let multi_change = preview_of(
        &m,
        &json!({"path": args_path, "edits": [{"old_string": "alpha", "new_string": "ALPHA"}]}),
    );
    assert!(
        multi_change.path.starts_with(&work_dir),
        "multi_edit preview must resolve under work_dir, got {}",
        multi_change.path
    );
    assert!(
        !multi_change.path.starts_with(&temp_dir),
        "multi_edit preview must not expand the session-temp spelling: {}",
        multi_change.path
    );

    // No preview touched disk.
    assert_eq!(
        std::fs::read_to_string(&literal_file).unwrap(),
        "alpha\nbeta\n"
    );
}
