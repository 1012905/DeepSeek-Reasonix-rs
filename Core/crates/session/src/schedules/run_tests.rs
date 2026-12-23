//! The scheduled-run machine: the due scan's window, the child's claim-to-settle
//! protocol, and what each refusal leaves in the store and on the board.
//!
//! The tick half follows Go `internal/runtime/scheduler/scheduler_test.go`, the
//! child half Go `internal/frontend/schedulerun`; every run row is read back
//! through the view the controller renders, never from a field of this module.

use std::path::{Path, PathBuf};

use reasonix_state::schedule::{Error as StoreError, Policy, RunState, Store};

use super::run::{
    ChildReport, DriverReport, RunCause, RunDriver, RunPlan, RunPolicy, RunStore, RunVerdict,
    SkipKind, TickReport, grace_for,
};
use super::tests::{ClockArc, Fixture, draft_in, t0};
use super::views::{ScheduleDraft, ScheduleRunView};

/// The policy the run tests create under: the built-in ceilings, so the numbers a
/// charge is asserted against are the ones the board renders.
fn run_policy() -> Policy {
    Policy::default()
}

/// A schedule the person allowed to run once a day: the next slot has no room in
/// the budget, which is a skip and never a failure.
fn once_a_day_policy() -> Policy {
    Policy {
        max_runs_per_schedule_day: 1,
        ..Policy::default()
    }
}

fn fixture(name: &str, policy: Policy) -> Fixture {
    Fixture::new(name, policy)
}

fn store_of(fx: &Fixture) -> RunStore {
    RunStore::at(fx.store_dir.clone(), fx.clock.clone()).expect("open the run store")
}

fn policy_of(fx: &Fixture) -> RunPolicy {
    RunPolicy::resolved(fx.policy)
}

/// The store's own read of what the machine wrote, as any reader would take it.
fn raw(fx: &Fixture) -> Store {
    fx.store()
}

fn slot(secs: i64) -> i64 {
    t0().timestamp() + secs
}

fn trigger(schedule_id: &str, secs: i64) -> String {
    format!("{schedule_id}/{}", slot(secs))
}

fn create(fx: &Fixture, draft: ScheduleDraft) -> String {
    let prev = fx.board.preview(&draft).expect("preview");
    let sc = fx
        .board
        .create(&draft, &prev.confirm)
        .expect("create a confirmed schedule");
    sc.id
}

fn rows(fx: &Fixture) -> Vec<ScheduleRunView> {
    fx.board.board().expect("board").runs
}

fn row(fx: &Fixture, id: &str) -> Option<ScheduleRunView> {
    rows(fx).into_iter().find(|r| r.trigger_id == id)
}

fn result_report(fx: &Fixture, id: &str) -> String {
    raw(fx)
        .get_result(id)
        .expect("the run's result is recorded")
        .report
}

fn streak(fx: &Fixture) -> i64 {
    fx.board
        .board()
        .expect("board")
        .schedules
        .first()
        .expect("one schedule")
        .consecutive_failures
}

fn scan(fx: &Fixture) -> TickReport {
    store_of(fx).scan(&policy_of(fx)).expect("scan")
}

fn exec(fx: &Fixture, id: &str, driver: Option<&dyn RunDriver>) -> ChildReport {
    store_of(fx).exec(&policy_of(fx), id, &fx.trusted(), driver)
}

/// One slot a tick claimed is the only thing a child is then allowed to carry.
#[test]
fn a_due_scan_claims_the_latest_slot_once() {
    let fx = fixture("scan-claims", run_policy());
    let sc = create(&fx, draft_in(&fx.ws));
    fx.advance(7200);
    let tick = scan(&fx);
    assert!(!tick.paused);
    assert!(tick.skipped.is_empty(), "{tick:?}");
    assert!(tick.refused.is_empty(), "{tick:?}");
    let due = tick.claimed.expect("a claimed slot");
    assert_eq!(due.schedule_id, sc);
    assert_eq!(due.trigger_id, trigger(&sc, 7200));
    assert_eq!(due.workspace, fx.ws);
    assert_eq!(due.slot.timestamp(), slot(7200));

    // The slot is recorded before any process starts, so no second tick claims it.
    let again = scan(&fx);
    assert!(again.claimed.is_none(), "{again:?}");
    assert!(again.skipped.is_empty(), "{again:?}");
    let row = row(&fx, &trigger(&sc, 7200)).expect("the claimed run");
    assert_eq!(row.state, RunState::CLAIMED.as_str());
    assert_eq!(row.charged_tokens, 250_000);
}

/// A slot older than the schedule's late grace is spent: the tick records it as
/// missed instead of starting it late, and the board row says so.
#[test]
fn an_out_of_window_slot_is_recorded_missed() {
    let fx = fixture("scan-missed", run_policy());
    let sc = create(&fx, draft_in(&fx.ws));
    // every 7200s → grace min(7200/4, 900s) = 900s.
    fx.advance(7200 + 901);
    let tick = scan(&fx);
    assert!(tick.claimed.is_none(), "{tick:?}");
    assert_eq!(tick.skipped.len(), 1);
    assert_eq!(tick.skipped[0].reason, SkipKind::Missed);
    assert_eq!(tick.skipped[0].trigger_id, trigger(&sc, 7200));

    let row = row(&fx, &trigger(&sc, 7200)).expect("the skipped run");
    assert_eq!(row.state, RunState::SKIPPED.as_str());
    assert_eq!(row.skip_reason, "missed");
    assert_eq!(row.charged_tokens, 0);

    // A recorded slot is never reconsidered, so a second tick is silent.
    let again = scan(&fx);
    assert!(again.claimed.is_none());
    assert!(again.skipped.is_empty(), "{again:?}");
}

/// The budget, not the window, is what refuses a slot the person has no room for;
/// that refusal is recorded as a skip rather than left for the next tick.
#[test]
fn a_budget_refusal_is_recorded_as_a_skip() {
    let fx = fixture("scan-budget", once_a_day_policy());
    let sc = create(&fx, draft_in(&fx.ws));
    fx.advance(7200);
    let tick = scan(&fx);
    assert!(tick.claimed.is_some(), "{tick:?}");
    let id = trigger(&sc, 7200);
    let settled = exec(&fx, &id, Some(&FixedDriver::succeeded()));
    assert!(settled.settled, "{settled:?}");
    fx.advance(7200);

    let next = scan(&fx);
    assert!(next.claimed.is_none(), "{next:?}");
    assert!(
        next.skipped
            .iter()
            .any(|s| s.reason == SkipKind::BudgetWindow),
        "{next:?}"
    );
    let row = row(&fx, &trigger(&sc, 14400)).expect("the budget skip");
    assert_eq!(row.skip_reason, "budget_window");
    assert_eq!(row.charged_tokens, 0);
}

/// Go `scheduler.graceFor`: a schedule faster than the default gets a quarter of
/// its interval, and one slower keeps the default.
#[test]
fn the_late_grace_follows_the_interval() {
    let fx = fixture(
        "grace",
        Policy {
            min_interval_minutes: 10,
            ..Policy::default()
        },
    );
    let fast = create(
        &fx,
        ScheduleDraft {
            every_sec: 900,
            ..draft_in(&fx.ws)
        },
    );
    let (manifest, _) = raw(&fx).snapshot().expect("snapshot");
    let sc = manifest
        .schedules
        .iter()
        .find(|s| s.id == fast)
        .expect("the fast schedule");
    assert_eq!(grace_for(sc).num_seconds(), 225);

    let slow = create(&fx, draft_in(&fx.ws));
    let (manifest, _) = raw(&fx).snapshot().expect("snapshot");
    let sc = manifest
        .schedules
        .iter()
        .find(|s| s.id == slow)
        .expect("the slow schedule");
    assert_eq!(grace_for(sc).num_seconds(), 900);
}

/// The child that reaches a result settles the run it was named for and leaves the
/// record and the result behind; a second child is refused.
#[test]
fn the_child_carries_one_claim_and_a_second_is_refused() {
    let fx = fixture("child-once", run_policy());
    let sc = create(&fx, draft_in(&fx.ws));
    fx.advance(7200);
    let id = {
        // Nothing ticked, so the child claims its own slot: no supervisor exists
        // in this build to have claimed it first.
        let id = trigger(&sc, 7200);
        assert!(row(&fx, &id).is_none());
        id
    };
    let report = exec(&fx, &id, Some(&FixedDriver::succeeded()));
    assert_child(&report, true, "succeeded", None);
    let first = row(&fx, &id).expect("the settled run");
    assert_eq!(first.state, "succeeded");
    assert_eq!(first.charged_tokens, 120);
    assert_eq!(result_report(&fx, &id), "all done");

    let again = exec(&fx, &id, Some(&FixedDriver::succeeded()));
    assert_child(&again, false, "", Some(RunCause::RunSettled));
    assert_eq!(row(&fx, &id).expect("still one row").state, "succeeded");
    assert_eq!(result_report(&fx, &id), "all done");
}

/// Two executors for one claim: whoever holds the run's lease carries it, and the
/// other is refused without reaching the record.
#[test]
fn a_held_lease_refuses_the_second_executor() {
    let fx = fixture("child-held", run_policy());
    let sc = create(&fx, draft_in(&fx.ws));
    fx.advance(7200);
    let id = trigger(&sc, 7200);
    let nested = NestedDriver::new(
        &fx.store_dir,
        fx.clock.clone(),
        fx.trusted(),
        &policy_of(&fx),
    );
    let report = store_of(&fx).exec(&policy_of(&fx), &id, &fx.trusted(), Some(&nested));
    assert_child(&report, true, "succeeded", None);
    let (settled, code) = nested.second().expect("the nested executor answered");
    assert!(!settled);
    assert_eq!(code.as_deref(), Some("schedule.run_held"));
    assert_eq!(row(&fx, &id).expect("row").state, "succeeded");
    assert_eq!(result_report(&fx, &id), "all done");
}

/// A run whose turn was stopped is settled by the stop's own identity, and an
/// extent nobody saw is charged at the whole cap.
#[test]
fn a_stopped_run_records_the_producers_cause() {
    let fx = fixture("child-stopped", run_policy());
    let sc = create(&fx, draft_in(&fx.ws));
    fx.advance(7200);
    let id = trigger(&sc, 7200);
    let report = exec(
        &fx,
        &id,
        Some(&FixedDriver::stopped(RunVerdict::BudgetStopped, || {
            RunCause::WallLimit
        })),
    );
    assert_child(&report, true, "budget_stopped", Some(RunCause::WallLimit));
    let row = row(&fx, &id).expect("the settled run");
    assert_eq!(row.state, "budget_stopped");
    assert_eq!(row.charged_tokens, 250_000);
    assert_eq!(result_report(&fx, &id), "schedule.wall_limit");
    assert_eq!(streak(&fx), 1);
}

/// A turn that failed for its own reason is named by that reason in the record.
#[test]
fn a_failed_run_records_the_producers_cause() {
    let fx = fixture("child-failed", run_policy());
    let sc = create(&fx, draft_in(&fx.ws));
    fx.advance(7200);
    let id = trigger(&sc, 7200);
    let report = exec(
        &fx,
        &id,
        Some(&FixedDriver::stopped(RunVerdict::Failed, || {
            RunCause::Cancelled
        })),
    );
    assert_child(&report, true, "failed", Some(RunCause::Cancelled));
    assert_eq!(result_report(&fx, &id), "schedule.cancelled");
    assert_eq!(row(&fx, &id).expect("row").state, "failed");
}

/// A driver that reaches no verdict leaves the run in flight: nothing here
/// guesses that it finished, and its charge stays reserved.
#[test]
fn a_run_that_reached_no_verdict_stays_in_flight() {
    let fx = fixture("child-no-verdict", run_policy());
    let sc = create(&fx, draft_in(&fx.ws));
    fx.advance(7200);
    let id = trigger(&sc, 7200);
    let report = exec(&fx, &id, Some(&FixedDriver::silent()));
    assert_child(&report, false, "", Some(RunCause::Cancelled));
    let row = row(&fx, &id).expect("the running row");
    assert_eq!(row.state, RunState::RUNNING.as_str());
    assert_eq!(row.charged_tokens, 250_000);
    assert!(raw(&fx).get_result(&id).is_err());
}

/// Nothing in this build runs the claimed turn: the slot is recorded with that
/// cause, so the board renders why instead of an empty row.
#[test]
fn an_unwired_build_records_why_it_did_not_run() {
    let fx = fixture("child-unwired", run_policy());
    let sc = create(&fx, draft_in(&fx.ws));
    fx.advance(7200);
    let id = trigger(&sc, 7200);
    let report = exec(&fx, &id, None);
    assert_child(&report, true, "skipped", Some(RunCause::Unwired));
    let row = row(&fx, &id).expect("the skipped row");
    assert_eq!(row.state, RunState::SKIPPED.as_str());
    assert_eq!(row.skip_reason, "schedule.build_failed");
    assert_eq!(row.charged_tokens, 0);
    assert_eq!(streak(&fx), 0);
}

/// The child refuses a run it may not carry, each refusal with its own identity,
/// and refuses before it writes anything to the store.
#[test]
fn the_child_refuses_a_run_it_may_not_carry() {
    let fx = fixture("child-refusals", run_policy());
    let sc = create(&fx, draft_in(&fx.ws));
    fx.advance(7200);
    let id = trigger(&sc, 7200);

    // A slot that is not this schedule's latest is not due.
    let later = exec(&fx, &trigger(&sc, 14400), Some(&FixedDriver::succeeded()));
    assert!(!later.settled);
    assert!(
        matches!(
            later.cause,
            Some(RunCause::Store(StoreError::NotDue { .. }))
        ),
        "{later:?}"
    );
    assert!(row(&fx, &id).is_none());

    // Trust is the person's to withdraw: an untrusted project is not read.
    fx.trust(&fx.ws, "declined");
    let untrusted = exec(&fx, &id, Some(&FixedDriver::succeeded()));
    assert_child(&untrusted, false, "", Some(RunCause::WorkspaceUntrusted));
    assert!(row(&fx, &id).is_none());

    // A confirmed directory that no longer exists is a missing root, named so.
    fx.trust(&fx.ws, "trusted");
    std::fs::remove_dir_all(Path::new(&fx.ws)).expect("remove the workspace");
    let gone = exec(&fx, &id, Some(&FixedDriver::succeeded()));
    assert_child(&gone, false, "", Some(RunCause::WorkspaceMissing));
    assert_eq!(
        gone.cause.as_ref().map(|c| c.wire_code()),
        Some("tool.root_missing")
    );
    assert!(row(&fx, &id).is_none());
}

/// A request answered with no usage report is a run whose extent nobody saw: the
/// charge is the cap and the cause is the metering, not the turn.
#[test]
fn an_unmetered_run_is_charged_at_the_whole_cap() {
    let fx = fixture("child-unmetered", run_policy());
    let sc = create(&fx, draft_in(&fx.ws));
    fx.advance(7200);
    let id = trigger(&sc, 7200);
    let report = exec(&fx, &id, Some(&FixedDriver::unmetered()));
    assert_child(&report, true, "succeeded", Some(RunCause::Unmetered));
    assert_eq!(result_report(&fx, &id), "schedule.unmetered\nall done");
    assert_eq!(row(&fx, &id).expect("row").charged_tokens, 250_000);
}

/// The plan a driver is handed is the confirmed schedule cut to the policy, which
/// is the only ceiling a scheduled turn may read.
#[test]
fn the_plan_carries_the_confirmed_ceilings() {
    let fx = fixture("child-plan", run_policy());
    let sc = create(&fx, draft_in(&fx.ws));
    fx.advance(7200);
    let driver = RecordingDriver::default();
    let report = exec(&fx, &trigger(&sc, 7200), Some(&driver));
    assert_child(&report, true, "succeeded", None);
    let plan = driver.plan();
    assert_eq!(plan.schedule_id, sc);
    assert_eq!(plan.trigger_id, trigger(&sc, 7200));
    assert_eq!(plan.label, "morning");
    assert_eq!(plan.prompt, "summarize the TODOs");
    assert_eq!(plan.model_ref, "local/fake-model");
    assert_eq!(plan.workspace, fx.ws);
    assert_eq!(plan.per_run_tokens, 250_000);
    assert_eq!(plan.per_run_steps, 40);
    assert_eq!(plan.per_run_wall_sec, 900);
}

fn assert_child(report: &ChildReport, settled: bool, state: &str, cause: Option<RunCause>) {
    assert_eq!(report.settled, settled, "{report:?}");
    assert_eq!(report.state, state, "{report:?}");
    match (cause, &report.cause) {
        (None, None) => {}
        (Some(want), Some(got)) => assert_eq!(want.wire_code(), got.wire_code(), "{report:?}"),
        (want, got) => panic!("expected {want:?}, found {got:?} in {report:?}"),
    }
}

/// A driver that reports one fixed verdict, so what a test decides is the
/// machine's own recording and never the driver's.
struct FixedDriver {
    state: Option<RunVerdict>,
    cause: Option<Box<dyn Fn() -> RunCause + Send + Sync>>,
    unmetered: bool,
    observed: i64,
    clean: bool,
    report: &'static str,
}

impl FixedDriver {
    fn succeeded() -> Self {
        Self {
            state: Some(RunVerdict::Succeeded),
            cause: None,
            unmetered: false,
            observed: 120,
            clean: true,
            report: "all done",
        }
    }

    fn unmetered() -> Self {
        Self {
            state: Some(RunVerdict::Succeeded),
            cause: None,
            unmetered: true,
            observed: 120,
            clean: true,
            report: "all done",
        }
    }

    fn stopped(state: RunVerdict, make: impl Fn() -> RunCause + Send + Sync + 'static) -> Self {
        Self {
            state: Some(state),
            cause: Some(Box::new(make)),
            unmetered: false,
            observed: 40,
            clean: false,
            report: "",
        }
    }

    fn silent() -> Self {
        Self {
            state: None,
            cause: Some(Box::new(|| RunCause::Cancelled)),
            unmetered: false,
            observed: 10,
            clean: false,
            report: "",
        }
    }
}

impl RunDriver for FixedDriver {
    fn run(&self, _plan: &RunPlan) -> DriverReport {
        DriverReport {
            state: self.state,
            cause: self.cause.as_ref().map(|make| make()),
            observed: self.observed,
            clean: self.clean,
            unmetered: self.unmetered,
            report: self.report.to_string(),
            ..DriverReport::default()
        }
    }
}

/// A driver that opens a second executor for the same run from inside the first,
/// which is the only way one process can show the run's lease is exclusive.
struct NestedDriver {
    store_dir: PathBuf,
    clock: ClockArc,
    trust: Box<dyn Fn(&str) -> bool + Send + Sync>,
    policy: RunPolicy,
    second: std::sync::Mutex<Option<(bool, Option<String>)>>,
}

impl NestedDriver {
    fn new(
        store_dir: &Path,
        clock: ClockArc,
        trust: Box<dyn Fn(&str) -> bool + Send + Sync>,
        policy: &RunPolicy,
    ) -> Self {
        Self {
            store_dir: store_dir.to_path_buf(),
            clock,
            trust,
            policy: *policy,
            second: std::sync::Mutex::new(None),
        }
    }

    fn second(&self) -> Option<(bool, Option<String>)> {
        self.second.lock().unwrap().clone()
    }
}

impl RunDriver for NestedDriver {
    fn run(&self, plan: &RunPlan) -> DriverReport {
        let other = RunStore::at(&self.store_dir, self.clock.clone()).expect("second handle");
        let refused = other.exec(
            &self.policy,
            &plan.trigger_id,
            &*self.trust,
            Some(&IdleDriver),
        );
        *self.second.lock().unwrap() = Some((
            refused.settled,
            refused.cause.map(|c| c.wire_code().to_string()),
        ));
        FixedDriver::succeeded().run(plan)
    }
}

struct IdleDriver;

impl RunDriver for IdleDriver {
    fn run(&self, _plan: &RunPlan) -> DriverReport {
        DriverReport {
            state: Some(RunVerdict::Succeeded),
            observed: 999,
            clean: true,
            report: "the loser must not record".to_string(),
            ..DriverReport::default()
        }
    }
}

#[derive(Default)]
struct RecordingDriver(std::sync::Mutex<Option<RunPlan>>);

impl RecordingDriver {
    fn plan(&self) -> RunPlan {
        self.0.lock().unwrap().clone().expect("the driver ran")
    }
}

impl RunDriver for RecordingDriver {
    fn run(&self, plan: &RunPlan) -> DriverReport {
        *self.0.lock().unwrap() = Some(plan.clone());
        FixedDriver::succeeded().run(plan)
    }
}
