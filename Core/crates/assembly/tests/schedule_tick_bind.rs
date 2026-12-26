//! SESS-110 at the final boundary: the production tick the booted host runs.
//! A due board row claimed by [`HostTicker`] is driven through the host's own
//! hub to a real turn, and the store carries the run and the result the board
//! renders; a driver this build does not install still answers with the typed
//! `Unwired` cause, which is what the launch path no longer reaches.
//!
//! Go's authority is `cmd/reasonix-studio-host`'s `startScheduleTicker` over
//! `internal/frontend/schedrun` + `schedulerun`: the claim, the governor's
//! accounting of the emitted events, the settled verdict, and the recorded
//! skip when nothing carries the run.

mod support;

use std::sync::Arc;

use reasonix_assembly::schedule_tick::HostTicker;
use reasonix_session::schedules::{RunCause, RunPolicy};

/// The home root is process-wide, so one hub-driven run at a time.
static HOME_ROOT: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// The armed home root, restored when the run ends.
struct HomeArm {
    previous: Option<std::ffi::OsString>,
}

impl HomeArm {
    fn arm(home: &std::path::Path) -> Self {
        let previous = std::env::var_os("REASONIX_RS_HOME");
        unsafe { std::env::set_var("REASONIX_RS_HOME", home) };
        Self { previous }
    }
}

impl Drop for HomeArm {
    fn drop(&mut self) {
        match self.previous.take() {
            Some(value) => unsafe { std::env::set_var("REASONIX_RS_HOME", value) },
            None => unsafe { std::env::remove_var("REASONIX_RS_HOME") },
        }
    }
}

/// A production tick must run where a blocking seam may yield its worker:
/// exactly the multi-thread runtime both host binaries boot on.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_fired_board_row_produces_a_run_and_a_result() {
    let _home_root = HOME_ROOT.lock().await;
    let hosts = support::scratch("fired");
    let _arm = HomeArm::arm(&hosts.home);
    let board = support::board(&hosts, "the scheduled answer");
    let row = support::seed(
        &hosts,
        "morning",
        "summarize the inbox",
        support::LEAD_SECONDS,
    );
    support::wait_until_due(&row).await;

    let ticker = HostTicker::new(
        Arc::clone(&board.hub),
        hosts.state_dir.clone(),
        hosts.home.clone(),
    );
    let out = ticker.tick();

    let fired = out
        .ran
        .iter()
        .find(|entry| entry.starts_with(&row.trigger_id))
        .unwrap_or_else(|| panic!("the due row ran: {out:?}"));
    assert!(fired.contains("succeeded"), "the run settled: {fired}");

    let record =
        support::run_row(&hosts.store_dir, &row.trigger_id).expect("the claimed slot is recorded");
    assert_eq!(record["state"], "succeeded", "{record}");
    assert!(
        record["observedTokens"].as_i64().unwrap_or_default() > 0,
        "{record}"
    );

    let result = support::result(&hosts.store_dir, &row.trigger_id)
        .expect("the settled run carries its result");
    assert!(
        result["report"]
            .as_str()
            .unwrap_or_default()
            .contains("the scheduled answer"),
        "the report is what the run emitted: {result}"
    );
    assert!(
        !result["sessionPath"]
            .as_str()
            .unwrap_or_default()
            .is_empty(),
        "the machine attached the run's own transcript: {result}"
    );

    // The reverse pin's other half: nothing on the installed-driver path
    // reported the unwired cause.
    let unwired = "schedule.build_failed";
    assert!(
        support::run_rows(&hosts.store_dir)
            .iter()
            .all(|record| record["skipReason"] != unwired),
        "a bound tick produced an unwired refusal: {:?}",
        support::run_rows(&hosts.store_dir)
    );
    assert!(
        out.skipped.iter().all(|(_, code)| code != unwired),
        "a bound tick skipped a slot as unwired: {out:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn no_run_reports_the_unwired_cause_once_the_driver_is_installed() {
    let _home_root = HOME_ROOT.lock().await;
    let hosts = support::scratch("unwired");
    let _arm = HomeArm::arm(&hosts.home);
    let board = support::board(&hosts, "unused answer");
    // A slot a due scan will not reach this side of the day: only the child
    // half names it, which is exactly how the CLI path still hits the cause.
    let row = support::seed(&hosts, "someday", "unused prompt", 24 * 60 * 60);

    let store = support::run_store(&hosts);
    let report = store.exec(
        &RunPolicy::defaults(),
        &row.trigger_id,
        &support::trusted(&hosts.home),
        None,
    );
    assert!(report.settled, "the refusal settles the slot: {report:?}");
    assert_eq!(report.state, "skipped", "{report:?}");
    assert!(
        matches!(report.cause, Some(RunCause::Unwired)),
        "an unbound driver answers with the typed cause: {:?}",
        report.cause
    );

    let record = support::run_row(&hosts.store_dir, &row.trigger_id)
        .expect("the refusal is recorded on the board");
    assert_eq!(record["state"], "skipped");
    assert_eq!(record["skipReason"], RunCause::Unwired.wire_code());

    // And with the driver installed over the same board, a tick carries no
    // unwired refusal of its own: the one row on the store is the child's.
    let ticker = HostTicker::new(
        Arc::clone(&board.hub),
        hosts.state_dir.clone(),
        hosts.home.clone(),
    );
    let out = ticker.tick();
    assert!(out.ran.is_empty() && out.skipped.is_empty(), "{out:?}");
    assert_eq!(
        support::run_rows(&hosts.store_dir).len(),
        1,
        "the bound tick added a refusal beside the child's"
    );
}
