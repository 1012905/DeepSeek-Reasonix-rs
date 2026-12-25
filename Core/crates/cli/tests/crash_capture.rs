//! The CLI crash-capture boundary at its final seam (CLI-040): a panicking run
//! publishes exactly one report into `<home>/cli-crash-reports`, a failing one
//! publishes none, and the `report` verbs read back what was written.
//!
//! Reference: `cmd/reasonix/main.go:55-69` and `cmd/reasonix/main_test.go:14-62`
//! — record-and-reraise, and pass the exit code through untouched.

use std::any::Any;
use std::fs;
use std::panic::{AssertUnwindSafe, catch_unwind, panic_any};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, OnceLock};

use reasonix_cli::crash_capture::{capture_panic, run_with_crash_capture, with_crash_capture};
use reasonix_cli::report::execute_with;
use reasonix_cli::report_review_setup::ReportAction;
use reasonix_cli::text::{REPORT_NO_PENDING, REPORT_SEND_UNAVAILABLE};
use reasonix_cli::{BuildInfo, HostFrontend, ServeOptions, run_with_host};
use reasonix_platform::crashreport::{self, DIR_NAME};
use reasonix_platform::fatallog;

/// Text a crash report must never carry: a prompt-shaped secret, a credential,
/// an address, and a home path.
const SECRET: &str = "private prompt from panic api_key=abcdefghijklmnop1 bob@example.com \
                      C:\\Users\\rikka\\proj\\main.rs:12";
/// The boundary's own stack budget (Go `maxStackBytes`).
const MAX_STACK_BYTES: usize = 8 << 10;

fn tempdir(tag: &str) -> tempfile::TempDir {
    let base = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../target/test-tmp")
        .join("crash-capture");
    fs::create_dir_all(&base).unwrap();
    tempfile::Builder::new()
        .prefix(&format!(".tmpcap{tag}"))
        .tempdir_in(&base)
        .unwrap()
}

fn home_in(tmp: &tempfile::TempDir) -> PathBuf {
    tmp.path().join("home")
}

fn info(version: &str) -> BuildInfo {
    BuildInfo {
        version: version.to_owned(),
        ..BuildInfo::from_build()
    }
}

fn argv(words: &[&str]) -> Vec<String> {
    words.iter().map(|word| (*word).to_owned()).collect()
}

/// The kernel boot a real binary injects, standing in for `serve_host`: it
/// unwinds with a caller's payload instead of returning.
struct PanickingHost;

impl HostFrontend for PanickingHost {
    fn serve(&self, _opts: ServeOptions) -> i32 {
        panic_any(String::from(SECRET));
    }
}

/// A host that answers with an exit code: the ordinary failing run.
struct CodeHost(i32);

impl HostFrontend for CodeHost {
    fn serve(&self, _opts: ServeOptions) -> i32 {
        self.0
    }
}

/// An argv that reaches the injected host and binds nothing.
fn serve_argv() -> Vec<String> {
    argv(&["serve", "--addr", "127.0.0.1:0", "--token", "t"])
}

/// Runs the real frontend under the boundary, returning the exit code or the
/// payload the boundary re-raised.
fn capped_run(home: &Path, version: &str, host: &dyn HostFrontend) -> Result<i32, String> {
    let args = serve_argv();
    catch_unwind(AssertUnwindSafe(|| {
        with_crash_capture(home, version, || run_with_host(&args, info(version), host))
    }))
    .map_err(|payload| {
        payload
            .downcast_ref::<String>()
            .cloned()
            .unwrap_or_else(|| "non-string panic payload".to_owned())
    })
}

fn report_file(home: &Path, id: &str) -> String {
    fs::read_to_string(home.join(DIR_NAME).join(format!("{id}.json"))).expect("stored report")
}

#[derive(Debug)]
struct VerbOutput {
    stdout: String,
    stderr: String,
    code: i32,
}

/// One `report` verb through the frontend executor the CLI itself calls.
fn run_verb(home: &Path, action: &ReportAction) -> VerbOutput {
    let mut stdout = String::new();
    let mut answer = || false;
    let (stderr, code) = execute_with(action, home, false, &mut stdout, &mut answer);
    VerbOutput {
        stdout,
        stderr,
        code,
    }
}

/// One disposable home for this binary. The guard owns the process environment
/// for its whole life, which is why it is installed once, not per test.
fn isolate() -> &'static reasonix_testkit::isolation::Isolation {
    static ISOLATION: OnceLock<&'static reasonix_testkit::isolation::Isolation> = OnceLock::new();
    ISOLATION.get_or_init(|| {
        reasonix_testkit::isolation::install_isolated_user_state().expect("isolate user state")
    })
}

/// One process-wide home means one pair of output directories, so every run
/// that enters through the process boundary writes the same files. A test
/// asserting counts there holds this across its whole body.
static HOME_LOCK: Mutex<()> = Mutex::new(());

fn home_guard() -> MutexGuard<'static, ()> {
    isolate();
    HOME_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// The fatal-log directory the exit path installs into, beside the report
/// store. Spelled rather than imported so these cases fail — not merely refuse
/// to build — while no exit path installs one.
fn fatal_dir(home: &Path) -> PathBuf {
    home.join("cli-crash-fatal")
}

fn clear_tag(home: &Path, tag: &str) {
    let Ok(entries) = fs::read_dir(fatal_dir(home)) else {
        return;
    };
    for entry in entries.flatten() {
        if entry.file_name().to_string_lossy().contains(tag) {
            let _ = fs::remove_file(entry.path());
        }
    }
}

/// What a later start lists for one run: the name and body of every fatal log
/// carrying that build identity.
fn tag_logs(home: &Path, tag: &str) -> Vec<(String, String)> {
    let dir = fatal_dir(home);
    let (listed, _) = fatallog::list_fatal_logs(&dir);
    listed
        .iter()
        .filter(|log| log.name.contains(tag))
        .map(|log| {
            (
                log.name.clone(),
                fs::read_to_string(dir.join(&log.name)).unwrap_or_default(),
            )
        })
        .collect()
}

#[test]
fn a_panicking_run_publishes_exactly_one_report_bearing_the_runs_identity() {
    let tmp = tempdir("publish");
    let home = home_in(&tmp);
    assert!(crashreport::list(&home).expect("empty store").is_empty());

    let raised = capped_run(&home, "9.9.9-cap", &PanickingHost)
        .expect_err("the boundary re-raises, it never swallows a panic");
    assert_eq!(raised, SECRET, "the payload survives the round trip");

    let reports = crashreport::list(&home).expect("list after the panic");
    assert_eq!(reports.len(), 1, "one run, one report");
    let report = &reports[0].report;
    // The version is the run's build identity, not a constant of the store.
    assert_eq!(report.version, "9.9.9-cap");
    assert_eq!(report.message, "[cli panic]\n\nUnhandled CLI panic.");
    assert_eq!(
        report.error_message.as_deref(),
        Some("Unhandled CLI panic.")
    );
    assert_eq!(report.error_type.as_deref(), Some("String"));
    assert_eq!(report.source.as_deref(), Some("cli.go"));
    assert_eq!(report.label.as_deref(), Some("panic"));
    assert_eq!(report.kind, "crash");
    assert_eq!(
        report.schema_version,
        Some(crashreport::CURRENT_SCHEMA_VERSION)
    );
    // Platform facts stay the store's to fill, so the boundary names no OS.
    assert!(!report.os.trim().is_empty() && !report.arch.trim().is_empty());
    assert!(
        report
            .occurred_at
            .as_deref()
            .is_some_and(|at| at.ends_with('Z'))
    );
    let stack = report.stack.as_deref().expect("a panic carries a stack");
    assert!(!stack.is_empty());
    assert!(
        stack.len() <= MAX_STACK_BYTES,
        "stack is bounded: {} bytes",
        stack.len()
    );

    // The publish landed where the verbs read, and the payload did not.
    let raw = report_file(&home, &reports[0].id);
    assert_eq!(
        fs::read_dir(home.join(DIR_NAME))
            .expect("store dir")
            .count(),
        1,
        "the atomic publish leaves no sibling behind"
    );
    assert!(
        !raw.contains("private prompt") && !raw.contains("abcdefghijklmnop1"),
        "the panic payload reached the store: {raw}"
    );
}

#[test]
fn the_published_file_holds_neither_a_frame_path_nor_a_credential() {
    let tmp = tempdir("scrub");
    let home = home_in(&tmp);
    capped_run(&home, "9.9.9-scrub", &PanickingHost).expect_err("re-raised");
    let id = crashreport::list(&home).expect("list")[0].id.clone();
    let raw = report_file(&home, &id);
    let home_path = home.display().to_string();

    // A recorded backtrace owes no path: `[profile.test] debug = 0` leaves a
    // linux run symbol names only. The scrub's path rule is witnessed upstream,
    // by `capture_panic_..._scrubs_the_stack_it_is_handed` on a stack it builds.
    for leak in [
        "abcdefghijklmnop1",
        "bob@example.com",
        "rikka",
        "private prompt",
        "Users",
        "C:\\",
        "/rustc/",
        env!("CARGO_MANIFEST_DIR"),
        home_path.as_str(),
    ] {
        assert!(!raw.contains(leak), "{leak:?} survived into {raw}");
    }
}

#[test]
fn a_returned_exit_code_is_never_a_crash_and_never_moves() {
    let tmp = tempdir("passthrough");
    let home = home_in(&tmp);
    for code in [0, 1, 2, 4, 17, 77, 130, 255] {
        let plain = run_with_host(&serve_argv(), info("9.9.9-code"), &CodeHost(code));
        let capped = with_crash_capture(&home, "9.9.9-code", || {
            run_with_host(&serve_argv(), info("9.9.9-code"), &CodeHost(code))
        });
        assert_eq!(plain, code, "the frontend's own answer");
        assert_eq!(capped, plain, "capture changed what {code} exits as");
    }
    assert!(
        crashreport::list(&home).expect("list").is_empty(),
        "a failing run is an answer, not a crash"
    );

    // A panicking run keeps its panic path too: the payload comes back from the
    // same frame, so the process still dies exactly as it would have.
    let raised = capped_run(&home, "9.9.9-code", &PanickingHost).expect_err("re-raised");
    assert_eq!(raised, SECRET);
}

#[test]
fn the_report_verbs_own_refusals_never_capture() {
    let tmp = tempdir("verbs");
    let home = home_in(&tmp);
    capped_run(&home, "9.9.9-verb", &PanickingHost).expect_err("re-raised");
    assert_eq!(crashreport::list(&home).expect("list").len(), 1);

    // All three answer exit 1 out of the verb matrix's own contract. Running
    // them inside the boundary is the recursion Go's structure forecloses by
    // binding capture to recovery, never to a code.
    for action in [
        ReportAction::Send { id: String::new() },
        ReportAction::Show {
            id: "absent".to_owned(),
        },
        ReportAction::Delete {
            id: "absent".to_owned(),
        },
    ] {
        let code = with_crash_capture(&home, "9.9.9-verb", || run_verb(&home, &action).code);
        assert_eq!(code, 1, "{action:?} must fail to cover the case");
        assert_eq!(
            crashreport::list(&home).expect("list").len(),
            1,
            "the {action:?} refusal published a report of its own"
        );
    }
}

#[test]
fn what_the_boundary_writes_is_what_the_report_verbs_read() {
    let tmp = tempdir("loop");
    let home = home_in(&tmp);

    // Before anything captures, every verb answers the empty store.
    let listed = run_verb(&home, &ReportAction::List);
    assert_eq!(listed.stdout, format!("{REPORT_NO_PENDING}\n"));
    assert_eq!(listed.code, 0);
    let empty_send = run_verb(&home, &ReportAction::Send { id: String::new() });
    assert_eq!(empty_send.stdout, format!("{REPORT_NO_PENDING}\n"));
    assert_eq!(
        empty_send.code, 0,
        "nothing to send, so nothing is refused: {:?}",
        empty_send
    );

    capped_run(&home, "9.9.9-loop", &PanickingHost).expect_err("re-raised");
    let id = crashreport::list(&home).expect("list")[0].id.clone();

    let listed = run_verb(&home, &ReportAction::List);
    assert!(
        listed.stdout.starts_with(&format!("{id}  ")),
        "stdout: {:?}",
        listed.stdout
    );
    assert!(
        listed.stdout.contains("9.9.9-loop"),
        "the row names the run: {:?}",
        listed.stdout
    );
    assert_eq!(listed.code, 0);

    let shown = run_verb(&home, &ReportAction::Show { id: id.clone() });
    assert!(
        shown
            .stdout
            .starts_with(&format!("CLI crash report {id}\nCaptured:")),
        "stdout: {:?}",
        shown.stdout
    );
    let body = shown
        .stdout
        .split_once("\n\n")
        .expect("a header line then the preview body")
        .1
        .trim_end();
    let body: serde_json::Value = serde_json::from_str(body).expect("the body is stored JSON");
    assert_eq!(body["kind"], "crash");
    assert_eq!(body["version"], "9.9.9-loop");
    assert_eq!(body["message"], "[cli panic]\n\nUnhandled CLI panic.");
    assert_eq!(body["errorType"], "String");
    assert_eq!(body["source"], "cli.go");
    assert_eq!(body["label"], "panic");
    assert_eq!(body["schemaVersion"], 2);
    assert_eq!(shown.code, 0);
    assert!(shown.stderr.is_empty());

    // The loop closes on the verb the ledger row names: a pending report now
    // exists, so `send` answers the retirement refusal instead of the
    // empty-store one, and the report stays on disk.
    let send = run_verb(&home, &ReportAction::Send { id: String::new() });
    assert_eq!(send.stdout, "");
    assert_eq!(send.stderr, format!("{REPORT_SEND_UNAVAILABLE}\n"));
    assert_eq!(send.code, 1);
    assert_eq!(
        crashreport::list(&home).expect("list").len(),
        1,
        "a refused send leaves the report behind"
    );

    let deleted = run_verb(&home, &ReportAction::Delete { id: String::new() });
    assert_eq!(deleted.stdout, format!("Deleted CLI crash report {id}.\n"));
    assert_eq!(deleted.code, 0);
    assert_eq!(
        run_verb(&home, &ReportAction::List).stdout,
        format!("{REPORT_NO_PENDING}\n")
    );
}

#[test]
fn capture_panic_records_the_payload_type_and_scrubs_the_stack_it_is_handed() {
    let tmp = tempdir("capture");
    let home = home_in(&tmp);
    let payload: Box<dyn Any + Send> = Box::new(String::from(SECRET));
    let stack = format!(
        "at {} =alice@example.com token={}",
        home.join(DIR_NAME).display(),
        "deadbeefdeadbeefdeadbeef"
    );
    let pending = capture_panic(&home, "9.9.9-direct", &*payload, Some(&stack))
        .expect("capture through the boundary");

    assert_eq!(pending.report.version, "9.9.9-direct");
    assert_eq!(pending.report.error_type.as_deref(), Some("String"));
    let recorded = pending.report.stack.as_deref().expect("the stack");
    assert!(recorded.contains("<path>/"), "stack: {recorded}");
    assert!(!recorded.contains("alice@example.com"), "stack: {recorded}");
    let raw = report_file(&home, &pending.id);
    for leak in [
        "private prompt",
        "abcdefghijklmnop1",
        "alice@example.com",
        "deadbeefdeadbeefdeadbeef",
    ] {
        assert!(!raw.contains(leak), "{leak:?} survived into {raw}");
    }

    // The payload's text is never what the report says, whatever it holds.
    let opaque: Box<dyn Any + Send> = Box::new(7u32);
    let pending = capture_panic(&home, "9.9.9-opaque", &*opaque, None).expect("capture");
    assert_eq!(
        pending.report.error_type.as_deref(),
        Some("opaque panic payload")
    );
    assert!(
        pending.report.stack.is_none(),
        "an absent stack stays absent"
    );
}

#[test]
fn the_process_entry_records_into_the_home_it_resolves() {
    let _home = home_guard();
    let isolation = isolate();
    let home = reasonix_config::reasonix_home_dir();
    assert!(
        !home.as_os_str().is_empty(),
        "the entry needs a resolvable home to record into"
    );
    assert!(
        home.starts_with(isolation.home()),
        "the entry would write the machine's own home: {home:?}"
    );
    fs::remove_dir_all(home.join(DIR_NAME)).ok();

    // Two runs, two build identities: each report carries the one that ran.
    for version in ["9.9.9-entry", "9.9.10-entry"] {
        let args = serve_argv();
        catch_unwind(AssertUnwindSafe(|| {
            run_with_crash_capture(&args, info(version), &PanickingHost)
        }))
        .expect_err("the entry re-raises");
    }

    let reports = crashreport::list(&home).expect("list");
    assert_eq!(reports.len(), 2, "one report per panicking run");
    assert_eq!(reports[0].report.version, "9.9.10-entry", "newest first");
    assert_eq!(reports[1].report.version, "9.9.9-entry");
    assert_eq!(reports[0].report.message, reports[1].report.message);
}

#[test]
fn a_nonzero_exit_leaves_a_fatal_log_the_next_start_can_list() {
    let _home = home_guard();
    let home = reasonix_config::reasonix_home_dir();
    clear_tag(&home, "9.9.9-fatal77");

    let code = run_with_crash_capture(&serve_argv(), info("9.9.9-fatal77"), &CodeHost(77));
    assert_eq!(
        code, 77,
        "the boundary passes the frontend's answer through"
    );

    let mine = tag_logs(&home, "9.9.9-fatal77");
    assert_eq!(mine.len(), 1, "one failing run leaves exactly one log");
    let (name, body) = (&mine[0].0.clone(), &mine[0].1.clone());
    assert!(
        name.starts_with("host-") && name.ends_with(".log"),
        "named for the launch: {name}"
    );
    assert_eq!(
        body.matches("host exited with code").count(),
        1,
        "recorded once: {body}"
    );
    assert!(
        body.contains("host exited with code 77:"),
        "the code is the run's: {body}"
    );

    // A returned code is an answer, not a crash, so the report store stays
    // empty for this run even though the exit carries an attribution.
    let reports = crashreport::list(&home).expect("store");
    assert!(
        reports
            .iter()
            .all(|pending| pending.report.version != "9.9.9-fatal77"),
        "a failing run published a crash report"
    );
}

#[test]
fn a_clean_exit_releases_the_fatal_log_it_installed() {
    let _home = home_guard();
    let home = reasonix_config::reasonix_home_dir();
    clear_tag(&home, "9.9.9-fatalclean");

    let code = run_with_crash_capture(&serve_argv(), info("9.9.9-fatalclean"), &CodeHost(0));
    assert_eq!(code, 0);

    // A listing skips a zero-length file, so an installed log that was never
    // released would hide from it: the directory itself is the decider.
    let dir = fatal_dir(&home);
    assert!(
        dir.exists(),
        "the entry installed a log into its own directory"
    );
    let left: Vec<String> = fs::read_dir(&dir)
        .expect("crash dir")
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| name.contains("9.9.9-fatalclean"))
        .collect();
    assert!(left.is_empty(), "a clean run kept its log: {left:?}");
    assert!(tag_logs(&home, "9.9.9-fatalclean").is_empty());
}

#[test]
fn a_panic_recovered_by_the_capture_records_once() {
    let _home = home_guard();
    let home = reasonix_config::reasonix_home_dir();
    clear_tag(&home, "9.9.9-fatalpanic");

    catch_unwind(AssertUnwindSafe(|| {
        run_with_crash_capture(&serve_argv(), info("9.9.9-fatalpanic"), &PanickingHost)
    }))
    .expect_err("the entry re-raises rather than swallowing the payload");

    let mine = tag_logs(&home, "9.9.9-fatalpanic");
    assert_eq!(mine.len(), 1, "the unwinding run is logged once");
    let body = &mine[0].1;
    assert_eq!(
        body.matches("host exited with code").count(),
        1,
        "not both a release and a record: {body}"
    );
    // 101 is the code the process dies with once the payload leaves `main`.
    assert!(
        body.contains("host exited with code 101"),
        "the record names the cause the host knows: {body}"
    );

    // The report half is untouched: one panic, one report, one attribution.
    let reports = crashreport::list(&home).expect("store");
    assert_eq!(
        reports
            .iter()
            .filter(|pending| pending.report.version == "9.9.9-fatalpanic")
            .count(),
        1,
        "the panic path stopped publishing its report"
    );
}
