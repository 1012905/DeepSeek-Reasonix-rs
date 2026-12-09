//! The persisted workspace grant record (SESS-091 grants, SESS-087 §19.3
//! neighbours): `<home>/project-grants.json`, its fingerprint key and its lock.

use std::fs;
use std::path::{Path, PathBuf};

use reasonix_config::project_grants::{
    FILE_NAME, ProjectGrantStore, ProjectGrantsError, VERSION, path_fingerprint,
};
use reasonix_config::{GrantError, WorkspaceTrust};

fn tempdir() -> tempfile::TempDir {
    let base = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../target/test-tmp")
        .join("project-grants");
    fs::create_dir_all(&base).unwrap();
    tempfile::Builder::new()
        .prefix(".tmpprojectgrants")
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

#[test]
fn a_path_fingerprint_is_absolute_clean_and_content_addressed() {
    assert_eq!(path_fingerprint("   "), "");
    let a = path_fingerprint("C:\\work\\app");
    let b = path_fingerprint(" C:\\work\\app ");
    assert_eq!(a, b, "trimming does not change the key");
    assert_eq!(a.len(), 64, "sha256 hex: {a}");
    assert_ne!(a, path_fingerprint("C:\\work\\other"));
}

#[test]
fn a_missing_record_grants_nothing_and_reads_as_undecided() {
    let (_tmp, home) = home_with_record("");
    let store = ProjectGrantStore::new(&home);
    assert_eq!(store.path(), home.join(FILE_NAME));
    let grant = store
        .grant("C:\\work\\app")
        .expect("missing record is empty");
    assert!(grant.allow.is_empty());
    assert!(grant.allow_write.is_empty());
    assert_eq!(grant.trust, WorkspaceTrust::Undecided);
    assert_eq!(
        store.workspace_trust("C:\\work\\app"),
        WorkspaceTrust::Undecided
    );
}

#[test]
fn update_records_the_grant_under_its_fingerprint_and_round_trips() {
    let (_tmp, home) = home_with_record("");
    let store = ProjectGrantStore::new(&home);
    store
        .update("C:\\work\\app", |mut grant| {
            grant.allow = vec!["read_file".to_owned()];
            grant.allow_write = vec!["C:\\work\\extra".to_owned()];
            grant.trust = WorkspaceTrust::Trusted;
            grant
        })
        .expect("record trust");

    let raw = fs::read_to_string(home.join(FILE_NAME)).unwrap();
    assert!(raw.starts_with("{\n  \"version\": 1,"), "{raw}");
    assert!(raw.ends_with("}\n"), "Go writes a trailing newline: {raw}");
    let value: serde_json::Value = serde_json::from_str(&raw).unwrap();
    assert_eq!(value["version"], VERSION);
    let key = path_fingerprint("C:\\work\\app");
    assert_eq!(value["workspaces"][&key]["trust"], "trusted");
    assert_eq!(value["workspaces"][&key]["allow"][0], "read_file");
    assert_eq!(
        value["workspaces"][&key]["allow_write"][0],
        "C:\\work\\extra"
    );

    let grant = store.grant("C:\\work\\app").unwrap();
    assert_eq!(grant.trust, WorkspaceTrust::Trusted);
    assert_eq!(grant.allow, vec!["read_file".to_owned()]);
    assert_eq!(
        store.workspace_trust("C:\\work\\app"),
        WorkspaceTrust::Trusted
    );
    assert_eq!(
        store.workspace_trust("C:\\work\\other"),
        WorkspaceTrust::Undecided,
        "a grant covers its own folder only"
    );
}

#[test]
fn update_rejects_a_malformed_allow_rule_and_leaves_the_record_alone() {
    let (_tmp, home) = home_with_record("");
    let store = ProjectGrantStore::new(&home);
    let err = store
        .update("C:\\work\\app", |mut grant| {
            grant.allow = vec!["()".to_owned()];
            grant
        })
        .expect_err("malformed rule refused");
    assert_eq!(
        err,
        ProjectGrantsError::InvalidRule {
            rule: "()".to_owned()
        }
    );
    assert_eq!(
        err.to_string(),
        "invalid permission rule \"()\" (want \"ToolName\" or \"ToolName(glob)\")"
    );
    assert!(!home.join(FILE_NAME).exists());
}

#[test]
fn an_unreadable_record_is_unavailable_and_grants_nothing() {
    let (_tmp, home) = home_with_record("{broken");
    let store = ProjectGrantStore::new(&home);
    let err = store.grant("C:\\work\\app").expect_err("corrupt record");
    assert!(err.is_unavailable(), "{err}");
    assert!(err.to_string().starts_with("workspace grants unavailable"));
    assert_eq!(
        store.workspace_trust("C:\\work\\app"),
        WorkspaceTrust::Undecided,
        "an unreadable record costs a prompt, not a refusal"
    );
}

#[test]
fn a_blank_home_or_workspace_is_unavailable_not_a_denial() {
    let store = ProjectGrantStore::new(Path::new(""));
    assert_eq!(store.path(), Path::new(""));
    assert!(
        store
            .grant("C:\\work\\app")
            .expect("no record file grants nothing")
            .trust
            == WorkspaceTrust::Undecided
    );
    let err = store
        .update("C:\\work\\app", |grant| grant)
        .expect_err("no home to write");
    assert!(matches!(err, ProjectGrantsError::UnavailableBecause { .. }));

    let (_tmp, home) = home_with_record("");
    let store = ProjectGrantStore::new(&home);
    let err = store
        .update("  ", |grant| grant)
        .expect_err("no workspace to key");
    assert!(err.is_unavailable());
}

#[test]
fn set_trust_replaces_only_the_trust_decision() {
    let (_tmp, home) = home_with_record("");
    let store = ProjectGrantStore::new(&home);
    store
        .update("C:\\work\\app", |mut grant| {
            grant.allow_write = vec!["C:\\work\\extra".to_owned()];
            grant
        })
        .unwrap();
    store
        .set_trust("C:\\work\\app", WorkspaceTrust::Declined)
        .expect("decline");
    let grant = store.grant("C:\\work\\app").unwrap();
    assert_eq!(grant.trust, WorkspaceTrust::Declined);
    assert_eq!(grant.allow_write, vec!["C:\\work\\extra".to_owned()]);
    store
        .set_trust("C:\\work\\app", WorkspaceTrust::Undecided)
        .expect("undecided forgets the decision");
    assert_eq!(
        store.grant("C:\\work\\app").unwrap().trust,
        WorkspaceTrust::Undecided
    );
}

/// The error a third trust spelling produces is the config crate's grant
/// error, so a caller can answer with the same identity the in-memory store
/// produces.
#[test]
fn a_third_trust_spelling_keeps_the_grant_error_identity() {
    assert_eq!(
        WorkspaceTrust::validate("maybe").unwrap_err(),
        GrantError::InvalidTrust {
            trust: "maybe".to_owned()
        }
    );
}
