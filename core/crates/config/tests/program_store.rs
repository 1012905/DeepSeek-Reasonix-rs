//! The persisted project-program approval record: `<home>/project-programs.json`,
//! its fingerprint key, lock and atomic write (CLI-037; project_programs.go:155-253).

use std::fs;
use std::path::{Path, PathBuf};

use reasonix_config::ProjectProgram;
use reasonix_config::program_store::{FILE_NAME, ProgramApprovalStore, ProgramStoreError, VERSION};
use reasonix_config::programs::{KIND_HOOKS, KIND_LSP};
use reasonix_config::project_grants::path_fingerprint;

fn tempdir() -> tempfile::TempDir {
    let base = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../target/test-tmp")
        .join("program-store");
    fs::create_dir_all(&base).unwrap();
    tempfile::Builder::new()
        .prefix(".tmpprogramstore")
        .tempdir_in(&base)
        .unwrap()
}

fn home_with_record(body: &str) -> (tempfile::TempDir, PathBuf) {
    let tmp = tempdir();
    let home = tmp.path().join("home");
    fs::create_dir_all(&home).unwrap();
    if !body.is_empty() {
        fs::write(home.join(FILE_NAME), body).unwrap();
    }
    (tmp, home)
}

fn program(kind: &str, name: &str, digest: &str) -> ProjectProgram {
    ProjectProgram {
        kind: kind.to_owned(),
        name: name.to_owned(),
        detail: name.to_owned(),
        declaration: "declaration".to_owned(),
        files: Vec::new(),
        digest: digest.to_owned(),
    }
}

#[test]
fn a_missing_record_approves_nothing_without_an_error() {
    let (_tmp, home) = home_with_record("");
    let store = ProgramApprovalStore::new(&home);
    assert_eq!(store.path(), home.join(FILE_NAME));
    let pending = program(KIND_HOOKS, "lint", "digest-1");
    let approved = store
        .approved("C:\\work\\app", &pending)
        .expect("missing record is empty");
    assert!(!approved);
}

#[test]
fn approve_persists_under_the_fingerprint_and_round_trips() {
    let (_tmp, home) = home_with_record("");
    let store = ProgramApprovalStore::new(&home);
    let first = program(KIND_HOOKS, "lint", "digest-1");
    store
        .approve("C:\\work\\app", std::slice::from_ref(&first))
        .expect("approve");

    let raw = fs::read_to_string(home.join(FILE_NAME)).unwrap();
    assert!(raw.starts_with("{\n  \"version\": 1,"), "{raw}");
    assert!(raw.ends_with("}\n"), "Go writes a trailing newline: {raw}");
    let value: serde_json::Value = serde_json::from_str(&raw).unwrap();
    assert_eq!(value["version"], VERSION);
    let key = path_fingerprint("C:\\work\\app");
    let row = &value["approvals"][0];
    assert_eq!(row["workspace"], key);
    assert_eq!(row["kind"], KIND_HOOKS);
    assert_eq!(row["name"], "lint");
    assert_eq!(row["digest"], "digest-1");
    let approved_at = row["approved_at"].as_str().unwrap();
    chrono::DateTime::parse_from_rfc3339(approved_at).expect("approved_at is RFC3339");

    let again = store.approved("C:\\work\\app", &first).expect("read back");
    assert!(again);
    assert!(!store.approved("C:\\work\\other", &first).expect("other ws"));
}

#[test]
fn re_approval_replaces_the_earlier_digest_only() {
    let (_tmp, home) = home_with_record("");
    let store = ProgramApprovalStore::new(&home);
    let old = program(KIND_LSP, "rust", "digest-1");
    let new = program(KIND_LSP, "rust", "digest-2");
    store
        .approve("C:\\work\\app", std::slice::from_ref(&old))
        .unwrap();
    store
        .approve("C:\\work\\app", std::slice::from_ref(&new))
        .unwrap();

    assert!(!store.approved("C:\\work\\app", &old).unwrap());
    assert!(store.approved("C:\\work\\app", &new).unwrap());
}

#[test]
fn revoke_drops_every_approval_for_the_workspace_only() {
    let (_tmp, home) = home_with_record("");
    let store = ProgramApprovalStore::new(&home);
    let app = program(KIND_HOOKS, "lint", "digest-1");
    store
        .approve("C:\\work\\app", std::slice::from_ref(&app))
        .unwrap();
    store
        .approve("C:\\work\\other", std::slice::from_ref(&app))
        .unwrap();

    store.revoke("C:\\work\\app").expect("revoke");
    assert!(!store.approved("C:\\work\\app", &app).unwrap());
    assert!(store.approved("C:\\work\\other", &app).unwrap());
}

#[test]
fn a_corrupt_record_is_unavailable_not_an_empty_grant() {
    let (_tmp, home) = home_with_record("{broken");
    let store = ProgramApprovalStore::new(&home);
    let pending = program(KIND_HOOKS, "lint", "digest-1");
    let err = store
        .approved("C:\\work\\app", &pending)
        .expect_err("corrupt record");
    assert!(err.is_unavailable(), "{err}");
    assert!(
        err.to_string()
            .starts_with("project program approvals unavailable")
    );
}

#[test]
fn a_blank_home_or_workspace_is_unavailable_not_a_denial() {
    let store = ProgramApprovalStore::new(Path::new(""));
    assert_eq!(store.path(), Path::new(""));
    let pending = program(KIND_HOOKS, "lint", "digest-1");
    let read = store
        .approved("C:\\work\\app", &pending)
        .expect_err("no home to read");
    assert!(read.is_unavailable());
    let write = store
        .approve("C:\\work\\app", std::slice::from_ref(&pending))
        .expect_err("no home to write");
    assert!(write.is_unavailable());

    let (_tmp, home) = home_with_record("");
    let store = ProgramApprovalStore::new(&home);
    let empty_ws = store.approve("  ", std::slice::from_ref(&pending));
    assert!(matches!(
        empty_ws,
        Err(ProgramStoreError::UnavailableBecause { .. })
    ));
}
