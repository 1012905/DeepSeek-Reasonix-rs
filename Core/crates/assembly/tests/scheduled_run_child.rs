//! SESS-110 at the final boundary: the `schedule exec` child the kernel host runs
//! (`reasonix_assembly::schedule::exec`, called by the Studio host at
//! `GUI/apps/reasonix-studio-host/src/main.rs:87`) resolves the state root the way
//! the running host does, reads the run from that store and never from its own
//! argument, answers each refusal with the typed code the machine produced, and
//! leaves a record it did not carry untouched.
//!
//! Go's authority is `internal/frontend/schedulerun/exec.go`: the argv contract,
//! `scheduleRun.load` (a settled run is never run twice, and a schedule that is not
//! exactly what a person confirmed is not read) and the exit statuses the supervisor
//! reads. The store rows are written in the store's own wire shape, so both what the
//! child refuses and what it does not write are read back off the disk the frontend
//! renders.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use reasonix_assembly::host_schedule::scheduler_store_dir;
use reasonix_assembly::schedule::{EXIT_SETUP, EXIT_USAGE, exec};
use reasonix_serve::boot::reasonix_config;
use reasonix_session::schedules::{RunCause, RunPolicy};

mod support;

/// Every run arms the process-wide home root, so they take turns.
static HOME_ROOT: Mutex<()> = Mutex::new(());

/// The armed home root, restored when the run ends.
struct HomeGuard {
    previous: Option<std::ffi::OsString>,
    _lock: std::sync::MutexGuard<'static, ()>,
}

impl Drop for HomeGuard {
    fn drop(&mut self) {
        match self.previous.take() {
            Some(value) => unsafe { std::env::set_var("REASONIX_RS_HOME", value) },
            None => unsafe { std::env::remove_var("REASONIX_RS_HOME") },
        }
    }
}

/// A host whose state root is a scratch directory. The child reads it through the
/// same config path the boot reads, so the person's own store is never touched.
struct Host {
    home: PathBuf,
    store: PathBuf,
    _tmp: tempfile::TempDir,
    _home: HomeGuard,
}

fn host(name: &str) -> Host {
    let tmp = tempfile::tempdir().expect("scratch home");
    let home = tmp.path().join(name);
    std::fs::create_dir_all(&home).expect("home dir");
    let _home = HomeGuard {
        previous: std::env::var_os("REASONIX_RS_HOME"),
        _lock: HOME_ROOT
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()),
    };
    unsafe { std::env::set_var("REASONIX_RS_HOME", &home) };
    let store = scheduler_store_dir(&reasonix_config::reasonix_state_dir());
    Host {
        home,
        store,
        _tmp: tmp,
        _home,
    }
}

fn manifest_path(host: &Host) -> PathBuf {
    host.store.join("schedules.json")
}

/// The child as the host calls it: the verb pair already stripped, one id left. It
/// is handed no directory, which is the point — the roots are the machine's to find.
fn child(argv: &[&str]) -> (i32, String) {
    let args: Vec<String> = argv.iter().map(|id| (*id).to_string()).collect();
    let mut err = Vec::new();
    let code = exec(&args, &mut err);
    (code, String::from_utf8(err).expect("stderr is utf-8"))
}

fn seed(host: &Host, manifest: String) -> String {
    std::fs::create_dir_all(&host.store).expect("store dir");
    std::fs::write(manifest_path(host), manifest).expect("seed the manifest");
    std::fs::read_to_string(manifest_path(host)).expect("read it back")
}

/// The store as bytes, so a refusal that rewrote a record is visible.
fn record(host: &Host) -> String {
    std::fs::read_to_string(manifest_path(host)).unwrap_or_default()
}

fn field(raw: &str, key: &str) -> serde_json::Value {
    serde_json::from_str::<serde_json::Value>(raw)
        .expect("the store parses")
        .get(key)
        .cloned()
        .unwrap_or(serde_json::Value::Null)
}

fn escaped(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "\\\\")
}

/// A schedule confirmed by a human under a digest the stored content does not
/// answer: the record `scheduleRun.load` refuses to read.
fn unconfirmed_manifest(workspace: &Path) -> String {
    format!(
        r#"{{"schemaVersion":1,"revision":4,"schedules":[{{"id":"sch_fixture","label":"morning",
"trigger":{{"kind":"every","everySec":7200,"anchor":"1970-01-01T00:00:00Z"}},
"target":{{"workspace":"{ws}"}},
"prompt":"summarize the TODOs",
"model":{{"provider":"local","model":"fake-model"}},
"grant":{{"tools":["read_file"],"readOnlyBash":false,"readRoots":[]}},
"budget":{{"perRunTokens":250000,"perRunWallSec":900,"perRunSteps":40,"maxRunsPerDay":4,"lifetimeTokens":3000000}},
"confirmed":{{"at":"2026-01-01T00:00:00Z","by":"human-frontend","digest":"0000000000000000000000000000000000000000000000000000000000000000"}},
"status":"active","createdAt":"2026-01-01T00:00:00Z","expiresAt":"2026-02-01T00:00:00Z","updatedAt":"2026-01-01T00:00:00Z"}}],"runs":[]}}"#,
        ws = escaped(workspace),
    )
}

/// One claimed slot the store already settled: the child was named for a run whose
/// answer exists, and the record says so whatever the id on its command line says.
fn settled_manifest() -> String {
    r#"{"schemaVersion":1,"revision":9,"schedules":[],
"runs":[{"triggerId":"sch_fixture/3600","scheduleId":"sch_fixture",
"slotAt":"1970-01-01T01:00:00Z","claimedAt":"1970-01-01T01:00:00Z","endedAt":"1970-01-01T01:05:00Z",
"state":"succeeded","observedTokens":1200,"chargedTokens":1200,"perRunCap":250000}]}"#
        .to_string()
}

#[test]
fn the_argv_contract_writes_no_state() {
    let host = host("argv");
    for argv in [&[][..], &["sch_a/1", "sch_b/2"][..], &["   "][..]] {
        let (code, text) = child(argv);
        assert_eq!(code, EXIT_USAGE, "argv {argv:?} → {text}");
        assert!(text.contains("usage:"), "argv {argv:?} → {text}");
    }
    assert!(
        !host.store.exists(),
        "a usage answer opened {}",
        host.store.display()
    );
}

#[test]
fn the_child_runs_against_the_store_the_host_resolves() {
    let host = host("resolve");
    let (code, text) = child(&["sch_x/1"]);
    assert_eq!(code, EXIT_SETUP, "stderr: {text}");
    assert!(text.contains("sch_x/1"), "stderr: {text}");
    assert!(
        text.contains("schedule.not_found"),
        "the refusal names its cause: {text}"
    );
    assert!(
        host.store.starts_with(&host.home),
        "the store landed outside the armed home: {}",
        host.store.display()
    );
    let raw = record(&host);
    assert!(
        host.store.is_dir(),
        "the child never opened the store it resolved: {}",
        host.store.display()
    );
    let leases: Vec<PathBuf> = std::fs::read_dir(host.store.join("leases"))
        .expect("the lease the child took on the named run")
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| path.extension().is_some_and(|ext| ext == "lock"))
        .collect();
    assert_eq!(leases.len(), 1, "one run, one lease: {leases:?}");
    assert!(
        raw.is_empty() && !manifest_path(&host).exists(),
        "a run nobody confirmed wrote a record: {raw}"
    );
}

#[test]
fn a_run_the_store_already_settled_is_not_run_again() {
    let host = host("settled");
    let before = seed(&host, settled_manifest());
    let (code, text) = child(&["sch_fixture/3600"]);
    assert_eq!(code, EXIT_SETUP, "stderr: {text}");
    assert!(
        text.contains("schedule.run_settled"),
        "the refusal names its cause: {text}"
    );
    assert_eq!(record(&host), before, "a settled record was rewritten");

    // The lease the child took left with it: a second executor reaches the same
    // answer rather than the held one.
    let (again, held) = child(&["sch_fixture/3600"]);
    assert_eq!(again, EXIT_SETUP, "stderr: {held}");
    assert!(held.contains("schedule.run_settled"), "stderr: {held}");
}

#[test]
fn a_schedule_that_is_not_what_was_confirmed_is_not_read() {
    let host = host("digest");
    let workspace = host.home.join("ws");
    std::fs::create_dir_all(&workspace).expect("workspace");
    let before = seed(&host, unconfirmed_manifest(&workspace));
    let (code, text) = child(&["sch_fixture/3600"]);
    assert_eq!(code, EXIT_SETUP, "stderr: {text}");
    assert!(
        text.contains("schedule.digest_mismatch"),
        "the refusal names its cause: {text}"
    );
    assert_eq!(record(&host), before, "an unread schedule was written to");
    assert_eq!(field(&before, "runs"), serde_json::json!([]));
}

/// The other half of the row's claim: with the production driver installed, a
/// run is carried by a host over its own hub, so the settled result names a
/// transcript that host actually wrote — an identity the bare child, still
/// without a driver by design, records nothing of.
#[test]
fn the_child_run_carries_the_hosts_own_identity() {
    let hosts = support::scratch("identity");
    let _home = HomeGuard {
        previous: std::env::var_os("REASONIX_RS_HOME"),
        _lock: HOME_ROOT
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()),
    };
    unsafe { std::env::set_var("REASONIX_RS_HOME", &hosts.home) };
    let board = support::board(&hosts, "the host's own answer");
    let row = support::seed(
        &hosts,
        "morning",
        "summarize the TODOs",
        support::LEAD_SECONDS,
    );

    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("host runtime");
    rt.block_on(async {
        support::wait_until_due(&row).await;
        let ticker = reasonix_assembly::schedule_tick::HostTicker::new(
            Arc::clone(&board.hub),
            hosts.state_dir.clone(),
            hosts.home.clone(),
        );
        let out = ticker.tick();
        assert!(
            out.ran
                .iter()
                .any(|entry| entry.starts_with(&row.trigger_id) && entry.contains("succeeded")),
            "the host-driven tick settled the run: {out:?}"
        );
    });
    drop(rt);

    let result = support::result(&hosts.store_dir, &row.trigger_id)
        .expect("a settled run carries its result");
    let path = result["sessionPath"].as_str().unwrap_or_default();
    assert!(
        !path.is_empty(),
        "the machine attached the transcript: {result}"
    );
    assert!(path.ends_with(".jsonl"), "{path}");
    let own = reasonix_session::paths::session_dir_for(&hosts.state_dir, &row.workspace);
    assert!(
        Path::new(path).starts_with(&own),
        "the run names a transcript outside this host's own store: {path} vs {}",
        own.display()
    );
    assert!(
        Path::new(path).exists(),
        "the identity named is a file the run wrote: {path}"
    );

    // The contrast stands: this build's bare child carries no driver, and an
    // unwired refusal attaches no identity to the board.
    let night = support::seed(&hosts, "night", "the unbound contrast", 24 * 60 * 60);
    let report = support::run_store(&hosts).exec(
        &RunPolicy::defaults(),
        &night.trigger_id,
        &support::trusted(&hosts.home),
        None,
    );
    assert!(
        matches!(report.cause, Some(RunCause::Unwired)),
        "the bare child still answers with the typed cause: {:?}",
        report.cause
    );
    assert!(
        support::result(&hosts.store_dir, &night.trigger_id).is_none(),
        "an unwired refusal writes no report"
    );
}
