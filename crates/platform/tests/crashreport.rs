//! The local crash-report store: list, load, remove (CLI-040; cli.go:134-255).

use std::fs;
use std::path::Path;

use reasonix_platform::crashreport::{
    CURRENT_SCHEMA_VERSION, DIR_NAME, Pending, list, load, remove,
};

fn tempdir() -> tempfile::TempDir {
    let base = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/test-tmp")
        .join("crashreport");
    fs::create_dir_all(&base).unwrap();
    tempfile::Builder::new()
        .prefix(".tmpcrash")
        .tempdir_in(&base)
        .unwrap()
}

fn write_report(home: &Path, id: &str, body: &str) {
    let dir = home.join(DIR_NAME);
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join(format!("{id}.json")), body).unwrap();
}

fn valid_body(version: &str, os: &str, arch: &str, message: &str) -> String {
    format!(
        r#"{{"kind":"crash","version":"{version}","os":"{os}","arch":"{arch}","message":"{message}","schemaVersion":{CURRENT_SCHEMA_VERSION}}}"#
    )
}

const OLD_ID: &str = "00000000000000000001-1-0000000000000000";
const NEW_ID: &str = "00000000000000000002-1-0000000000000000";

#[test]
fn a_missing_directory_lists_empty_and_load_reports_the_empty_store() {
    let tmp = tempdir();
    let home = tmp.path().join("home");
    let reports = list(&home).expect("missing dir reads as empty");
    assert!(reports.is_empty());

    let err = load(&home, "").expect_err("empty store");
    assert!(err.is_no_reports());
    let err = load(&home, "deadbeef").expect_err("unknown id on empty store");
    assert!(err.is_not_found());
}

#[test]
fn list_orders_newest_first_and_skips_unreadable_or_unrecognized_files() {
    let tmp = tempdir();
    let home = tmp.path().join("home");
    write_report(
        &home,
        OLD_ID,
        &valid_body("0.3.0", "linux", "amd64", "old panic"),
    );
    write_report(
        &home,
        NEW_ID,
        &valid_body("0.3.1", "windows", "arm64", "new panic"),
    );
    // Retained on disk but not recognized: corrupt JSON, future schema, a
    // directory, and a non-json sibling.
    write_report(&home, "00000000000000000003-1-0000000000000000", "{broken");
    write_report(
        &home,
        "00000000000000000004-1-0000000000000000",
        r#"{"kind":"crash","version":"v2","os":"linux","arch":"amd64","message":"future","schemaVersion":3}"#,
    );
    fs::create_dir_all(
        home.join(DIR_NAME)
            .join("00000000000000000005-1-0000000000000000"),
    )
    .unwrap();
    fs::write(home.join(DIR_NAME).join("notes.txt"), "keep me").unwrap();

    let reports = list(&home).expect("list");
    let ids: Vec<&str> = reports.iter().map(|r| r.id.as_str()).collect();
    assert_eq!(ids, vec![NEW_ID, OLD_ID]);
    assert_eq!(reports[0].report.os, "windows");
    assert_eq!(reports[1].report.message, "old panic");

    // The unrecognized files were never destroyed.
    assert!(home.join(DIR_NAME).join("notes.txt").exists());
    assert!(
        home.join(DIR_NAME)
            .join("00000000000000000003-1-0000000000000000.json")
            .exists()
    );
}

#[test]
fn load_prefers_the_newest_report_and_rejects_unknown_or_traversal_ids() {
    let tmp = tempdir();
    let home = tmp.path().join("home");
    write_report(&home, OLD_ID, &valid_body("0.3.0", "linux", "amd64", "old"));
    write_report(
        &home,
        NEW_ID,
        &valid_body("0.3.1", "windows", "arm64", "new"),
    );

    let newest = load(&home, "").expect("newest");
    assert_eq!(newest.id, NEW_ID);
    let known = load(&home, OLD_ID).expect("known id");
    assert_eq!(known.id, OLD_ID);

    let err = load(&home, "../../config.toml").expect_err("traversal rejected");
    assert!(err.is_not_found());
    let err = load(&home, "deadbeef").expect_err("unknown id");
    assert!(err.is_not_found());
}

#[test]
fn remove_drops_the_file_and_the_lookup_rejects_the_then_missing_id() {
    let tmp = tempdir();
    let home = tmp.path().join("home");
    write_report(&home, OLD_ID, &valid_body("0.3.0", "linux", "amd64", "old"));
    write_report(
        &home,
        NEW_ID,
        &valid_body("0.3.1", "windows", "arm64", "new"),
    );

    remove(&home, OLD_ID).expect("remove");
    let reports = list(&home).expect("list after remove");
    assert_eq!(reports.len(), 1);
    assert_eq!(reports[0].id, NEW_ID);
    assert!(!home.join(DIR_NAME).join(format!("{OLD_ID}.json")).exists());

    // The lookup still rejects an ID no recognized report carries; a second
    // removal of the gone report resolves to that same unknown-ID answer.
    let err = remove(&home, OLD_ID).expect_err("gone id rejected");
    assert!(err.is_not_found());
    let err = remove(&home, "deadbeef").expect_err("unknown id rejected");
    assert!(err.is_not_found());
}

#[test]
fn optional_report_fields_round_trip_on_disk() {
    let tmp = tempdir();
    let home = tmp.path().join("home");
    let body = r#"{"kind":"crash","version":"0.3.0","os":"linux","arch":"amd64","message":"boom","schemaVersion":2,"source":"cli.go","label":"panic","errorType":"*errors.errorString","errorMessage":"Unhandled panic.","stack":"run()","topFrame":"run <path>/run.go:1","occurredAt":"2026-11-17T09:41:00Z"}"#;
    write_report(&home, NEW_ID, body);
    let Pending { report, .. } = load(&home, NEW_ID).expect("round trip");
    assert_eq!(report.source.as_deref(), Some("cli.go"));
    assert_eq!(report.label.as_deref(), Some("panic"));
    assert_eq!(report.error_type.as_deref(), Some("*errors.errorString"));
    assert_eq!(report.top_frame.as_deref(), Some("run <path>/run.go:1"));
    assert_eq!(report.occurred_at.as_deref(), Some("2026-11-17T09:41:00Z"));
}
