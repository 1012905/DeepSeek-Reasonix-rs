//! `docs-manifest` output and verification: CLI-042. The command prints the
//! embedded corpus stamp as one JSON line with each section's anchor, heading
//! trail and source line range, and diffs the stamp against a source tree on
//! request.

use std::path::PathBuf;

use reasonix_cli::text::{
    DOCS_MANIFEST_EXPECT_VERSION, DOCS_MANIFEST_FLAG_NEEDS_ARGUMENT, DOCS_MANIFEST_FLAGS_ONLY,
};
use reasonix_cli::{BuildInfo, CliEnv, CliOutcome};

fn info() -> BuildInfo {
    BuildInfo::from_build()
}

fn run(argv: &[&str]) -> CliOutcome {
    let owned: Vec<String> = argv.iter().map(|s| s.to_string()).collect();
    reasonix_cli::dispatch(&owned, &info(), &CliEnv::pipe())
}

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "reasonix-docs-manifest-{}-{name}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// A positional argument is rejected; the command accepts flags only.
#[test]
fn docs_manifest_rejects_positional() {
    let out = run(&["docs-manifest", "corpus"]);
    assert_eq!(out.code, 2);
    assert_eq!(out.stderr, format!("{DOCS_MANIFEST_FLAGS_ONLY}\n"));
}

/// A flag without its value is a parse error, exit 2, naming the flag.
#[test]
fn docs_manifest_names_the_flag_that_lost_its_value() {
    let out = run(&["docs-manifest", "--verify-source"]);
    assert_eq!(out.code, 2);
    assert_eq!(
        out.stderr,
        format!(
            "{}\n",
            DOCS_MANIFEST_FLAG_NEEDS_ARGUMENT.replace("%s", "--verify-source")
        )
    );
    assert!(out.stdout.is_empty());
}

/// The command succeeds by printing exactly one JSON line holding the embedded
/// stamp (version/revision/digest) and the section detail.
#[test]
fn docs_manifest_prints_one_json_line_with_the_embedded_stamp() {
    let out = run(&["docs-manifest"]);
    assert_eq!(out.code, 0, "{}", out.stderr);
    assert!(out.stderr.is_empty());
    assert!(out.stdout.ends_with('\n'));
    assert_eq!(out.stdout.trim_end().lines().count(), 1, "one JSON line");

    let value: serde_json::Value =
        serde_json::from_str(out.stdout.trim_end()).expect("the manifest is JSON");
    assert_eq!(value["version"], info().version.trim());
    assert!(value["revision"].is_string());
    assert!(
        value["digest"].as_str().unwrap().starts_with("sha256:"),
        "{}",
        value["digest"]
    );
    let documents = value["documents"].as_u64().unwrap();
    let sections = value["sections"].as_u64().unwrap();
    let entries = value["entries"].as_array().unwrap();
    assert!(documents > 0 && sections > 0);
    assert_eq!(entries.len() as u64, sections, "every section is listed");

    let first = &entries[0];
    assert!(first["path"].as_str().unwrap().starts_with("docs/"));
    assert!(first["section"].as_str().unwrap().contains("::s"));
    assert!(first["anchor"].as_str().unwrap().starts_with('s'));
    assert!(
        first["title"]
            .as_str()
            .is_some_and(|title| !title.is_empty())
    );
    let start = first["start_line"].as_u64().unwrap();
    let end = first["end_line"].as_u64().unwrap();
    assert!(start >= 1 && end >= start);
    assert!(
        entries.iter().all(|entry| {
            entry["start_line"].as_u64().unwrap() >= 1
                && entry["end_line"].as_u64() >= entry["start_line"].as_u64()
        }),
        "every line range is 1-based and ordered"
    );
}

/// `--expect-version` must equal the embedded version; a different one exits 1
/// with the reference wording.
#[test]
fn docs_manifest_expect_version_mismatch_exits_one() {
    let out = run(&["docs-manifest", "--expect-version", "9.9.9-not-built"]);
    assert_eq!(out.code, 1);
    assert!(out.stdout.is_empty());
    assert_eq!(
        out.stderr,
        format!(
            "{}\n",
            DOCS_MANIFEST_EXPECT_VERSION
                .replace("%q", &format!("{:?}", info().version.trim()))
                .replace("%q", &format!("{:?}", "9.9.9-not-built"))
        )
    );
}

/// A matching `--expect-version` and `--expect-revision` pass through; the
/// revision is read back from the manifest itself so the test pins agreement.
#[test]
fn docs_manifest_expectations_that_match_the_stamp_pass() {
    let version = info().version.trim().to_owned();
    let revision = {
        let out = run(&["docs-manifest"]);
        let value: serde_json::Value = serde_json::from_str(out.stdout.trim_end()).unwrap();
        value["revision"].as_str().unwrap().to_owned()
    };
    let out = run(&[
        "docs-manifest",
        "--expect-version",
        &version,
        "--expect-revision",
        &revision,
    ]);
    assert_eq!(out.code, 0, "{}", out.stderr);
    assert!(!out.stdout.is_empty());
}

/// `--verify-source` accepts a source root whose `docs/` tree matches the
/// embedded corpus byte for byte (digest, documents, sections).
#[test]
fn docs_manifest_verify_source_matches_a_copied_tree() {
    let root = scratch("verify-match");
    let docs = root.join("docs");
    std::fs::create_dir_all(&docs).unwrap();
    for (name, content) in reasonix_tools::builtin::embedded_entries() {
        std::fs::write(docs.join(name), content).unwrap();
    }

    let out = run(&["docs-manifest", "--verify-source", &root.to_string_lossy()]);
    assert_eq!(out.code, 0, "{}", out.stderr);
    assert!(out.stderr.is_empty());
}

/// A source tree that lacks the embedded corpus is refused, exit 1.
#[test]
fn docs_manifest_verify_source_reports_a_mismatch() {
    let root = scratch("verify-mismatch");
    let docs = root.join("docs");
    std::fs::create_dir_all(&docs).unwrap();
    std::fs::write(
        docs.join("ONLY.md"),
        "# Something else\n\nThis corpus is not the embedded one.\n",
    )
    .unwrap();

    let out = run(&["docs-manifest", "--verify-source", &root.to_string_lossy()]);
    assert_eq!(out.code, 1);
    assert!(out.stdout.is_empty());
    assert!(
        out.stderr.starts_with("error: embedded docs do not match "),
        "{}",
        out.stderr
    );
    assert!(out.stderr.contains("embedded=sha256:"), "{}", out.stderr);
}

/// A missing source directory is a load failure, exit 1, with the reference
/// prefix.
#[test]
fn docs_manifest_verify_source_reports_a_missing_directory() {
    let root = scratch("verify-missing");
    let out = run(&["docs-manifest", "--verify-source", &root.to_string_lossy()]);
    assert_eq!(out.code, 1);
    assert!(
        out.stderr.starts_with("error: load source documentation:"),
        "{}",
        out.stderr
    );
}
