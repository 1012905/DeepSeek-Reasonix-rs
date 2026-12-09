//! `report` execution over the local store: list/show/delete/send dispatch,
//! exit codes, text and the preview JSON body (CLI-040).

use std::fs;
use std::path::{Path, PathBuf};

use reasonix_cli::report::{ReportSendError, execute_with};
use reasonix_cli::report_review_setup::ReportAction;
use reasonix_cli::text::{REPORT_NO_PENDING, REPORT_SEND_UNAVAILABLE};
use reasonix_platform::crashreport::{self, Report};

fn tempdir() -> tempfile::TempDir {
    let base = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../target/test-tmp")
        .join("report-execution");
    fs::create_dir_all(&base).unwrap();
    tempfile::Builder::new()
        .prefix(".tmpreport")
        .tempdir_in(&base)
        .unwrap()
}

fn home_in(tmp: &tempfile::TempDir) -> PathBuf {
    tmp.path().join("home")
}

fn seed(home: &Path, message: &str, captured_at: &str) -> String {
    crashreport::capture(
        home,
        Report {
            version: "0.3.0".to_owned(),
            os: "windows".to_owned(),
            arch: "amd64".to_owned(),
            message: message.to_owned(),
            occurred_at: Some(captured_at.to_owned()),
            ..Report::default()
        },
    )
    .expect("capture")
    .id
}

struct Output {
    stdout: String,
    stderr: String,
    code: i32,
}

fn run(action: &ReportAction, home: &Path, interactive: bool, answer: bool) -> Output {
    let mut stdout = String::new();
    let mut confirm = || answer;
    let (stderr, code) = execute_with(action, home, interactive, &mut stdout, &mut confirm);
    Output {
        stdout,
        stderr,
        code,
    }
}

#[test]
fn report_list_prints_one_row_per_report_and_the_empty_answer() {
    let tmp = tempdir();
    let home = home_in(&tmp);

    let out = run(&ReportAction::List, &home, false, false);
    assert_eq!(out.stdout, format!("{REPORT_NO_PENDING}\n"));
    assert_eq!(out.code, 0);

    let first = seed(&home, "first", "2026-11-17T09:41:00Z");
    let second = seed(&home, "second", "2026-11-17T10:00:00Z");
    let out = run(&ReportAction::List, &home, false, false);
    assert_eq!(
        out.stdout,
        format!(
            "{second}  2026-11-17T10:00:00Z  windows/amd64  0.3.0\n\
             {first}  2026-11-17T09:41:00Z  windows/amd64  0.3.0\n"
        )
    );
    assert_eq!(out.code, 0);
}

#[test]
fn report_show_previews_the_newest_or_the_named_report_as_json() {
    let tmp = tempdir();
    let home = home_in(&tmp);
    let first = seed(&home, "first", "2026-11-17T09:41:00Z");
    let second = seed(&home, "second", "2026-11-17T10:00:00Z");

    let out = run(
        &ReportAction::Show { id: String::new() },
        &home,
        false,
        false,
    );
    let prefix = format!("CLI crash report {second}\nCaptured: 2026-11-17T10:00:00Z\n\n");
    assert!(out.stdout.starts_with(&prefix), "stdout: {:?}", out.stdout);
    let body = out.stdout[prefix.len()..].trim_end();
    let json: serde_json::Value = serde_json::from_str(body).expect("the preview body is JSON");
    assert_eq!(json["kind"], "crash");
    assert_eq!(json["version"], "0.3.0");
    assert_eq!(json["os"], "windows");
    assert_eq!(json["arch"], "amd64");
    assert_eq!(json["message"], "second");
    assert_eq!(json["schemaVersion"], 2);
    assert!(
        json.get("stack").is_none(),
        "an absent optional field stays out: {body}"
    );
    assert_eq!(out.code, 0);
    assert!(out.stderr.is_empty());

    let out = run(
        &ReportAction::Show { id: first.clone() },
        &home,
        false,
        false,
    );
    assert!(
        out.stdout
            .starts_with(&format!("CLI crash report {first}\nCaptured:")),
        "stdout: {:?}",
        out.stdout
    );
    assert_eq!(out.code, 0);
}

#[test]
fn report_show_answers_the_empty_store_zero_and_an_unknown_id_one() {
    let tmp = tempdir();
    let home = home_in(&tmp);

    let out = run(
        &ReportAction::Show { id: String::new() },
        &home,
        false,
        false,
    );
    assert_eq!(out.stdout, format!("{REPORT_NO_PENDING}\n"));
    assert_eq!(out.code, 0);

    seed(&home, "first", "2026-11-17T09:41:00Z");
    let out = run(
        &ReportAction::Show {
            id: "missing".to_owned(),
        },
        &home,
        false,
        false,
    );
    assert_eq!(out.stdout, "");
    assert_eq!(
        out.stderr,
        "error: CLI crash report \"missing\" not found\n"
    );
    assert_eq!(out.code, 1);
}

#[test]
fn report_delete_names_the_removed_report_and_refuses_a_gone_id() {
    let tmp = tempdir();
    let home = home_in(&tmp);
    let first = seed(&home, "first", "2026-11-17T09:41:00Z");
    let second = seed(&home, "second", "2026-11-17T10:00:00Z");

    let out = run(
        &ReportAction::Delete { id: first.clone() },
        &home,
        false,
        false,
    );
    assert_eq!(out.stdout, format!("Deleted CLI crash report {first}.\n"));
    assert_eq!(out.code, 0);
    assert!(
        !home
            .join(crashreport::DIR_NAME)
            .join(format!("{first}.json"))
            .exists()
    );

    let out = run(
        &ReportAction::Delete { id: first.clone() },
        &home,
        false,
        false,
    );
    assert_eq!(
        out.stderr,
        format!("error: CLI crash report {first:?} not found\n")
    );
    assert_eq!(out.code, 1);

    // An empty ID deletes the newest and names the row it actually removed.
    let out = run(
        &ReportAction::Delete { id: String::new() },
        &home,
        false,
        false,
    );
    assert_eq!(out.stdout, format!("Deleted CLI crash report {second}.\n"));
    assert_eq!(out.code, 0);
    assert_eq!(crashreport::list(&home).expect("list").len(), 0);
}

#[test]
fn report_delete_on_an_empty_store_is_the_empty_answer() {
    let tmp = tempdir();
    let home = home_in(&tmp);

    let out = run(
        &ReportAction::Delete { id: String::new() },
        &home,
        false,
        false,
    );
    assert_eq!(out.stdout, format!("{REPORT_NO_PENDING}\n"));
    assert_eq!(out.code, 0);
}

#[test]
fn report_send_is_refused_without_touching_the_report() {
    let tmp = tempdir();
    let home = home_in(&tmp);
    let id = seed(&home, "first", "2026-11-17T09:41:00Z");

    let out = run(
        &ReportAction::Send { id: String::new() },
        &home,
        false,
        false,
    );
    assert_eq!(out.stdout, "");
    assert_eq!(out.stderr, format!("{REPORT_SEND_UNAVAILABLE}\n"));
    assert_eq!(out.code, 1);
    assert!(
        home.join(crashreport::DIR_NAME)
            .join(format!("{id}.json"))
            .exists()
    );
    assert_eq!(crashreport::list(&home).expect("list").len(), 1);

    assert_eq!(
        ReportSendError::Unavailable.to_string(),
        REPORT_SEND_UNAVAILABLE
    );

    let out = run(
        &ReportAction::Send {
            id: "missing".to_owned(),
        },
        &home,
        false,
        false,
    );
    assert_eq!(
        out.stderr,
        "error: CLI crash report \"missing\" not found\n"
    );
    assert_eq!(out.code, 1);
}

#[test]
fn report_send_on_an_empty_store_is_the_empty_answer() {
    let tmp = tempdir();
    let home = home_in(&tmp);

    let out = run(
        &ReportAction::Send { id: String::new() },
        &home,
        false,
        false,
    );
    assert_eq!(out.stdout, format!("{REPORT_NO_PENDING}\n"));
    assert_eq!(out.code, 0);
}

#[test]
fn bare_report_previews_and_never_sends_without_a_terminal() {
    let tmp = tempdir();
    let home = home_in(&tmp);
    let id = seed(&home, "first", "2026-11-17T09:41:00Z");

    let out = run(&ReportAction::Preview, &home, false, true);
    assert!(
        out.stdout
            .starts_with(&format!("CLI crash report {id}\nCaptured:")),
        "stdout: {:?}",
        out.stdout
    );
    assert!(
        out.stdout.ends_with(&format!(
            "\nPreview only. Run `reasonix report send {id}` to send this report.\n"
        )),
        "stdout: {:?}",
        out.stdout
    );
    assert!(out.stderr.is_empty());
    assert_eq!(out.code, 0);
    assert!(
        home.join(crashreport::DIR_NAME)
            .join(format!("{id}.json"))
            .exists()
    );
}

#[test]
fn bare_report_asks_on_a_terminal_and_keeps_the_report_on_no() {
    let tmp = tempdir();
    let home = home_in(&tmp);
    let id = seed(&home, "first", "2026-11-17T09:41:00Z");

    let out = run(&ReportAction::Preview, &home, true, false);
    assert!(
        out.stdout.ends_with(
            "Send this sanitized report to crash.reasonix.io? [y/N] Report kept locally.\n"
        ),
        "stdout: {:?}",
        out.stdout
    );
    assert!(out.stderr.is_empty());
    assert_eq!(out.code, 0);
    assert!(
        home.join(crashreport::DIR_NAME)
            .join(format!("{id}.json"))
            .exists()
    );
}

#[test]
fn bare_report_asks_on_a_terminal_and_refuses_the_send_on_yes() {
    let tmp = tempdir();
    let home = home_in(&tmp);
    let id = seed(&home, "first", "2026-11-17T09:41:00Z");

    let out = run(&ReportAction::Preview, &home, true, true);
    assert!(
        out.stdout
            .ends_with("Send this sanitized report to crash.reasonix.io? [y/N] "),
        "stdout: {:?}",
        out.stdout
    );
    assert_eq!(out.stderr, format!("{REPORT_SEND_UNAVAILABLE}\n"));
    assert_eq!(out.code, 1);
    assert!(
        home.join(crashreport::DIR_NAME)
            .join(format!("{id}.json"))
            .exists()
    );
}

#[test]
fn bare_report_on_an_empty_store_is_the_empty_answer() {
    let tmp = tempdir();
    let home = home_in(&tmp);

    let out = run(&ReportAction::Preview, &home, true, true);
    assert_eq!(out.stdout, format!("{REPORT_NO_PENDING}\n"));
    assert_eq!(out.code, 0);
}
