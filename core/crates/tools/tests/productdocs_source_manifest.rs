//! CLI-042: the `SourceManifest` source-root scan (Go
//! `internal/tools/productdocs/docs.go:171-179` `SourceManifest`). The scan
//! reads the top-level Markdown files of a source docs directory and feeds them
//! through the same catalog load the embedded corpus uses, so its digest,
//! document count and section count are comparable to the embedded manifest
//! the `docs-manifest` verification command diffs against.

use reasonix_tools::builtin::{load_catalog, source_manifest};

fn write_markdown(dir: &std::path::Path, name: &str, body: &str) {
    std::fs::write(dir.join(name), body).unwrap();
}

#[test]
fn source_manifest_counts_documents_and_sections_from_the_disk_tree() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    write_markdown(
        root,
        "A.md",
        "# Setup\n\nInstall the CLI before configuring providers.\n",
    );
    write_markdown(
        root,
        "B.md",
        "# Config\n\n## Environment\n\nSet the language before first run.\n",
    );
    // Skipped: a non-Markdown sibling and a nested directory.
    std::fs::write(root.join("notes.txt"), "keep me on disk").unwrap();
    std::fs::create_dir_all(root.join("nested")).unwrap();

    let manifest = source_manifest(root).expect("source manifest loads");

    assert_eq!(manifest.documents(), 2, "only top-level .md files count");
    assert_eq!(
        manifest.sections(),
        3,
        "one section per heading plus the default split"
    );
    assert!(manifest.digest().starts_with("sha256:"));
}

#[test]
fn source_manifest_digest_matches_the_in_memory_catalog_for_the_same_entries() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let a = "# Gateway\n\nConfigure the provider endpoint once.\n";
    let b = "# Providers\n\n## Keys\n\nCredential keys ride the secure store.\n";
    write_markdown(root, "GATEWAY.md", a);
    write_markdown(root, "PROVIDERS.md", b);

    let on_disk = source_manifest(root).expect("source manifest loads");
    let in_memory = load_catalog(&[
        ("GATEWAY.md".to_owned(), a.to_owned()),
        ("PROVIDERS.md".to_owned(), b.to_owned()),
    ])
    .expect("in-memory catalog loads");

    assert_eq!(on_disk.digest(), in_memory.manifest().digest());
    assert_eq!(on_disk.documents(), in_memory.manifest().documents());
    assert_eq!(on_disk.sections(), in_memory.manifest().sections());
}

#[test]
fn source_manifest_is_deterministic_across_reloads() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    write_markdown(root, "ONE.md", "# One\n\nFirst document body.\n");
    write_markdown(root, "TWO.md", "# Two\n\nSecond document body.\n");

    let first = source_manifest(root).expect("first load");
    let second = source_manifest(root).expect("second load");
    assert_eq!(first.digest(), second.digest());
    assert_eq!(first.documents(), second.documents());
    assert_eq!(first.sections(), second.sections());
}

#[test]
fn source_manifest_reports_a_missing_directory() {
    let missing = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("target")
        .join("does-not-exist-productdocs-source");
    let err = source_manifest(&missing).expect_err("missing dir refuses");
    assert!(err.contains("read source documentation directory"), "{err}");
}
