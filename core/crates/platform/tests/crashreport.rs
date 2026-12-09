//! The local crash-report store: list, load, remove (CLI-040; cli.go:134-255).

use std::fs;
use std::path::Path;

use reasonix_platform::crashreport::{
    CURRENT_SCHEMA_VERSION, DIR_NAME, MAX_REPORTS, Pending, Report, capture, list, load, remove,
};

fn tempdir() -> tempfile::TempDir {
    let base = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../target/test-tmp")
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

fn report(message: &str) -> Report {
    Report {
        version: "0.3.0".to_owned(),
        os: "linux".to_owned(),
        arch: "amd64".to_owned(),
        message: message.to_owned(),
        ..Report::default()
    }
}

#[test]
fn a_captured_report_round_trips_through_the_store() {
    let tmp = tempdir();
    let home = tmp.path().join("home");
    let mut seed = report("panic: boom");
    seed.stack = Some("run()".to_owned());
    seed.top_frame = Some("run <path>/run.go:1".to_owned());
    seed.occurred_at = Some("2026-11-17T09:41:00Z".to_owned());
    seed.error_message = Some("Unhandled panic.".to_owned());

    let pending = capture(&home, seed.clone()).expect("capture");
    assert_eq!(pending.report.message, "panic: boom");
    assert_eq!(pending.report.kind, "crash");
    assert_eq!(pending.report.schema_version, Some(CURRENT_SCHEMA_VERSION));
    assert_eq!(
        pending.report.occurred_at.as_deref(),
        Some("2026-11-17T09:41:00Z")
    );

    let loaded = load(&home, &pending.id).expect("load the captured report");
    assert_eq!(loaded.report, pending.report);
    assert_eq!(loaded.id, pending.id);

    // The publish is atomic: nothing but the report itself is left behind.
    let names: Vec<String> = fs::read_dir(home.join(DIR_NAME))
        .unwrap()
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(names, vec![format!("{}.json", pending.id)]);

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(home.join(DIR_NAME).join(format!("{}.json", pending.id)))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600, "owner-only report");
    }
}

#[test]
fn the_store_keeps_the_newest_ten_and_prunes_the_eleventh() {
    let tmp = tempdir();
    let home = tmp.path().join("home");
    let mut ids = Vec::new();
    for index in 0..11 {
        let pending =
            capture(&home, report(&format!("report {index}"))).expect("capture within the bound");
        ids.push(pending.id);
    }

    let reports = list(&home).expect("list after eleven captures");
    assert_eq!(reports.len(), MAX_REPORTS);
    assert_eq!(reports[0].report.message, "report 10");
    assert_eq!(reports[MAX_REPORTS - 1].report.message, "report 1");
    assert!(
        !home
            .join(DIR_NAME)
            .join(format!("{}.json", ids[0]))
            .exists(),
        "the first capture is the one dropped"
    );
    assert!(
        home.join(DIR_NAME)
            .join(format!("{}.json", ids[10]))
            .exists(),
        "the newest capture stays"
    );
}

#[test]
fn malformed_and_future_reports_survive_the_prune() {
    let tmp = tempdir();
    let home = tmp.path().join("home");
    let dir = home.join(DIR_NAME);
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        dir.join("00000000000000000001-1-0000000000000000.json"),
        "{broken",
    )
    .unwrap();
    fs::write(
        dir.join("00000000000000000002-1-0000000000000000.json"),
        r#"{"kind":"crash","version":"v2","os":"linux","arch":"amd64","message":"future","schemaVersion":3}"#,
    )
    .unwrap();
    fs::write(dir.join("notes.txt"), "keep me").unwrap();

    for index in 0..11 {
        capture(&home, report(&format!("valid {index}"))).expect("capture");
    }

    assert_eq!(list(&home).expect("list").len(), MAX_REPORTS);
    assert!(
        dir.join("00000000000000000001-1-0000000000000000.json")
            .exists(),
        "a malformed file is retained, not pruned"
    );
    assert!(
        dir.join("00000000000000000002-1-0000000000000000.json")
            .exists(),
        "a future schema is retained, not pruned"
    );
    assert!(dir.join("notes.txt").exists());
}

#[test]
fn capture_scrubs_secrets_email_and_absolute_paths() {
    let tmp = tempdir();
    let home = tmp.path().join("home");
    let mut seed = report(
        "panic: token=abcdefghijklmnop1 from bob@example.com at C:\\Users\\rikka\\proj\\main.rs:12",
    );
    seed.stack = Some("at C:\\Users\\rikka\\proj\\main.rs:12 =alice@example.com".to_owned());

    let pending = capture(&home, seed).expect("capture");
    assert_eq!(
        pending.report.message,
        "panic: token=**** from <email> at <path>/main.rs:12"
    );
    assert_eq!(
        pending.report.stack.as_deref(),
        Some("at <path>/main.rs:12 <email>")
    );

    let raw = fs::read_to_string(home.join(DIR_NAME).join(format!("{}.json", pending.id)))
        .expect("read the stored report");
    assert!(!raw.contains("abcdefghijklmnop1"));
    assert!(!raw.contains("bob@example.com"));
    assert!(!raw.contains("alice@example.com"));
    assert!(!raw.contains("C:\\\\Users\\\\rikka"), "raw: {raw}");
}

#[test]
fn capture_defaults_the_platform_and_the_capture_time() {
    let tmp = tempdir();
    let home = tmp.path().join("home");
    let pending = capture(
        &home,
        Report {
            version: "0.3.0".to_owned(),
            message: "boom".to_owned(),
            ..Report::default()
        },
    )
    .expect("capture with default platform facts");

    let expected = reasonix_platform::probe::default_os_name();
    assert_eq!(
        format!("{}/{}", pending.report.os, pending.report.arch),
        expected
    );
    assert!(
        pending
            .report
            .occurred_at
            .as_deref()
            .is_some_and(|at| at.ends_with('Z')),
        "capture stamps ISO UTC: {:?}",
        pending.report.occurred_at
    );
    assert_eq!(pending.report.schema_version, Some(CURRENT_SCHEMA_VERSION));
}

#[test]
fn capture_refuses_a_report_that_carries_no_message_or_version() {
    let tmp = tempdir();
    let home = tmp.path().join("home");
    let mut missing_message = report("");
    missing_message.version = "0.3.0".to_owned();
    let err = capture(&home, missing_message).expect_err("no message");
    assert!(matches!(
        err,
        reasonix_platform::crashreport::ReportStoreError::Invalid { .. }
    ));

    let mut missing_version = report("boom");
    missing_version.version = "  ".to_owned();
    let err = capture(&home, missing_version).expect_err("no version");
    assert!(matches!(
        err,
        reasonix_platform::crashreport::ReportStoreError::Invalid { .. }
    ));

    let err = capture(Path::new(""), report("boom")).expect_err("no home");
    assert!(err.to_string().contains("no Reasonix home"));
}
