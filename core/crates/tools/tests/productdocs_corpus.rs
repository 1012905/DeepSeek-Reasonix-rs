//! TOOL-049: compiled-in documentation corpus behavior against the real
//! `docs/*.md` tree staged by `core/crates/tools/build.rs` (Go
//! `internal/tools/productdocs/docs_test.go`).
//!
//! These pin the embedded-corpus contract: deterministic digest over the
//! byte-identical tree, non-empty build identity, and retrieval that reaches
//! the real guides through the lazy default catalog the way `NewTool()` does.

use reasonix_tools::abi::{CallContext, Tool};
use reasonix_tools::builtin::{docs_tool, load_embedded_catalog};
use serde_json::json;

fn search(tool: &dyn Tool, query: &str, language: &str) -> String {
    tool.execute(
        &CallContext::new(),
        &json!({ "operation": "search", "query": query, "language": language, "limit": 10 }),
    )
    .expect("embedded corpus search succeeds")
}

#[test]
fn embedded_corpus_loads_deterministically() {
    let first = load_embedded_catalog().expect("embedded catalog loads");
    let second = load_embedded_catalog().expect("embedded catalog loads again");

    assert!(
        first.manifest().documents() >= 30,
        "embedded docs = {}, want at least 30",
        first.manifest().documents()
    );
    assert!(
        first.manifest().sections() >= first.manifest().documents(),
        "sections = {}, docs = {}",
        first.manifest().sections(),
        first.manifest().documents()
    );
    assert_eq!(
        first.manifest().digest(),
        second.manifest().digest(),
        "digest differs across reloads"
    );

    let paths = first.document_paths();
    assert!(
        paths.iter().any(|p| p == "docs/GUIDE.md"),
        "English guide is missing from the embedded catalog: {paths:?}"
    );
    assert!(
        paths.iter().any(|p| p == "docs/GUIDE.zh-CN.md"),
        "Chinese guide is missing from the embedded catalog: {paths:?}"
    );
}

#[test]
fn embedded_manifest_carries_build_identity() {
    let catalog = load_embedded_catalog().expect("embedded catalog loads");
    let manifest = catalog.manifest();

    assert!(
        manifest.digest().starts_with("sha256:"),
        "digest has no sha256 prefix: {}",
        manifest.digest()
    );
    assert!(!manifest.version().is_empty(), "manifest version is empty");
    assert!(
        !manifest.revision().is_empty(),
        "manifest revision is empty"
    );
}

#[test]
fn embedded_search_finds_config_paths_through_the_lazy_tool() {
    let tool = docs_tool(None);
    let results = search(
        tool.as_ref(),
        "REASONIX_RS_HOME configuration paths",
        "auto",
    );

    assert!(
        results.contains("docs/CONFIG_PATHS.md"),
        "command search did not use the embedded corpus:\n{results}"
    );
    assert!(
        results.contains("sha256:"),
        "search result carries no corpus digest:\n{results}"
    );
}

#[test]
fn extension_developer_guides_are_embedded_and_searchable() {
    let catalog = load_embedded_catalog().expect("embedded catalog loads");
    let paths = catalog.document_paths();
    for guide in [
        "docs/EXTENSIONS.md",
        "docs/EXTENSION_PROTOCOL.md",
        "docs/PLUGIN_PACKAGES.md",
    ] {
        assert!(
            paths.iter().any(|p| p == guide),
            "extension developer guide {guide} is missing from the embedded catalog: {paths:?}"
        );
    }

    let tool = docs_tool(Some(catalog));
    let english = search(tool.as_ref(), "sidecar Manifest v2 runtime Go SDK", "en");
    assert!(
        english.contains("docs/EXTENSIONS.md"),
        "English extension search did not expose the overview guide:\n{english}"
    );
    assert!(
        english.contains("docs/PLUGIN_PACKAGES.md"),
        "English extension search did not expose the manifest reference:\n{english}"
    );
}
