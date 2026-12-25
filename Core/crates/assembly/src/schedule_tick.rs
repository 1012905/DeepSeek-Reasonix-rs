//! The tick the booted host runs (Go `cmd/reasonix-studio-host`'s
//! `startScheduleTicker`): one `ScheduleLoop` behind the HOST-024 gate, and the
//! production `RunDriver` that turns a claimed slot into a real turn on the
//! host's own hub. The eligibility rule stays the gate's (see
//! [`crate::host_schedule`]); this module is what the gate lets through, never a
//! second judge beside it.
//!
//! The driver is the Rust shape of Go `frontend/schedulerun`: open a runtime on
//! the confirmed workspace and model, narrow its registry to the confirmed
//! grant, drive one turn, and report what the event stream proved — never what
//! the model claimed. The governor arithmetic (Go `schedrun.Governor`) and the
//! outcome precedence are ported here; the supervisor pipe, the repeat-park
//! ledger and the user-configured run policy have no Rust port, so a parked
//! run ends at its wall limit rather than at a park code.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use reasonix_agent::error::TurnError;
use reasonix_session::controller::Controller;
use reasonix_session::fanout::SubscriptionMode;
use reasonix_session::hub::Hub;
use reasonix_session::model::{OpenRuntimeRequest, RuntimeId};
use reasonix_session::schedules::{
    ChildReport, DriverReport, RunCause, RunDriver, RunPlan, RunPolicy, RunStore, RunVerdict,
    SkipKind, grant_tools,
};
use reasonix_session::seams::ProviderError;
use reasonix_session::turns::{SubmitRefusal, TurnReceipt};

use crate::host_schedule::{ScheduleGate, ScheduleLoop, TickDone, TickOutcome, TickRunner};

/// Go `scheduler.DefaultEvery` — the loop's own cadence unless the caller says
/// otherwise; named here because the tick and its log line are one behavior.
pub const TICK_LOG_PREFIX: &str = "schedule: ";

/// Drives one future to its output from a synchronous seam. On the host's
/// multi-thread runtime the task yields its worker; on a bare thread (the
/// tick's own tests) it gets a private runtime, mirroring Go's per-child
/// process having its own loop.
fn drive<F: std::future::Future>(future: F) -> F::Output {
    match tokio::runtime::Handle::try_current() {
        Ok(handle) => tokio::task::block_in_place(|| handle.block_on(future)),
        Err(_) => {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("a runtime to drive one scheduled run on");
            runtime.block_on(future)
        }
    }
}

/// One run's event accounting, ported field for field from Go
/// `schedrun.Governor` plus `schedulerun.reportSink`.
#[derive(Default)]
struct Accounts {
    ceiling: i64,
    total: i64,
    usages: i64,
    metered: i64,
    requests: i64,
    over_budget: bool,
    unmetered_halted: bool,
    parked_ask: bool,
    turn_done: bool,
    tail: String,
    final_text: String,
}

impl Accounts {
    fn new(ceiling: i64) -> Self {
        Self {
            ceiling,
            ..Default::default()
        }
    }

    /// Go `reportSink.Emit`'s usage and attempt arms: an estimate or a side
    /// call's usage adds tokens but cannot stand in for a request that
    /// reported nothing.
    fn observe(&mut self, json: &serde_json::Value) {
        match json["kind"].as_str().unwrap_or_default() {
            "usage" => {
                let Some(usage) = json.get("usage") else {
                    return;
                };
                let spent = usage["promptTokens"].as_i64().unwrap_or_default()
                    + usage["completionTokens"].as_i64().unwrap_or_default();
                let source = json["source"].as_str().unwrap_or_default();
                let metered =
                    matches!(source, "" | "executor") && usage["estimated"].as_bool() != Some(true);
                self.usages += 1;
                self.metered += i64::from(metered);
                self.total += spent.max(0);
                if self.ceiling > 0 && self.total >= self.ceiling {
                    self.over_budget = true;
                }
            }
            "stream_attempt" => {
                if json["streamAttempt"]["action"].as_str() == Some("commit") {
                    self.requests += 1;
                    if self.metered < self.requests - 1 {
                        self.unmetered_halted = true;
                    }
                }
            }
            "text" => self
                .tail
                .push_str(json["text"].as_str().unwrap_or_default()),
            "message" => {
                let text = json["text"].as_str().unwrap_or_default();
                if !text.trim().is_empty() {
                    self.final_text = text.to_owned();
                }
            }
            "ask_request" | "approval_request" => self.parked_ask = true,
            "turn_done" => self.turn_done = true,
            _ => {}
        }
    }

    /// Go `Governor.Unmetered`: the halt flag, or a request still owed its
    /// usage by the time the run ended.
    fn unmetered(&self) -> bool {
        self.unmetered_halted || self.metered < self.requests
    }

    /// Go `Governor.halt`'s trigger: a ceiling the run crossed, metering that
    /// fell behind, or the wall.
    fn needs_stop(&self) -> bool {
        self.over_budget || self.unmetered_halted
    }

    fn report(&self) -> String {
        if self.final_text.is_empty() {
            self.tail.clone()
        } else {
            self.final_text.clone()
        }
    }
}

/// The production `RunDriver`: one claimed slot, driven as a runtime of the
/// host that ticks. Go ran each slot in its own child process; the kernel host
/// has no schedrun pipe to hand it through, so the run rides the hub's own
/// open/turn/close machine and the host is what its records name.
pub struct HostRunDriver {
    hub: Arc<Hub>,
}

impl HostRunDriver {
    pub fn new(hub: Arc<Hub>) -> Self {
        Self { hub }
    }
}

impl RunDriver for HostRunDriver {
    fn run(&self, plan: &RunPlan) -> DriverReport {
        drive(self.run_turn(plan))
    }
}

impl HostRunDriver {
    async fn run_turn(&self, plan: &RunPlan) -> DriverReport {
        let summary = match self.hub.open_runtime(OpenRuntimeRequest {
            root: plan.workspace.clone(),
            session_path: String::new(),
            model: plan.model_ref.clone(),
            agent_composition: String::new(),
        }) {
            Ok(summary) => summary,
            Err(_) => return build_failed(),
        };
        let id = RuntimeId(summary.id.clone());
        let (Some(ctrl), Some(broadcaster)) = (
            self.hub.turn_controller(id.clone()),
            self.hub.broadcaster(id.clone()),
        ) else {
            let _ = self.hub.close_runtime(&id.0);
            return build_failed();
        };
        let report = Self::one_run(ctrl, broadcaster, plan).await;
        let _ = self.hub.close_runtime(&id.0);
        report
    }

    async fn one_run(
        ctrl: Arc<reasonix_session::turns::TurnController>,
        broadcaster: Arc<dyn reasonix_session::fanout::BroadcasterHandle>,
        plan: &RunPlan,
    ) -> DriverReport {
        // Go `schedulerun.buildRun`: the grant removes tools from the run
        // before the first request, and an empty grant leaves none.
        grant_tools(ctrl.registry(), &plan.tools);
        let mut sub = broadcaster.subscribe(SubscriptionMode::From(0));
        let prompt = plan.prompt.clone();
        let runner = Arc::clone(&ctrl);
        let mut submit = tokio::spawn(async move { runner.submit(&prompt).await });
        let mut accounts = Accounts::new(plan.per_run_tokens.max(0));
        let wall = Duration::from_secs(plan.per_run_wall_sec.max(1) as u64);
        let mut wall_fired = false;
        let mut deadline = std::pin::pin!(tokio::time::sleep(wall));
        let receipt = loop {
            tokio::select! {
                biased;
                done = &mut submit => break done,
                frame = sub.recv() => {
                    let Some(frame) = frame else { continue };
                    let Ok(json) = serde_json::from_slice::<serde_json::Value>(&frame.data)
                    else {
                        continue;
                    };
                    accounts.observe(&json);
                    if accounts.needs_stop() {
                        ctrl.cancel();
                    }
                }
                _ = &mut deadline, if !wall_fired => {
                    wall_fired = true;
                    ctrl.cancel();
                }
            }
        };
        // The turn publishes before its future resolves; give the queue one
        // window to deliver what the run already emitted.
        while let Ok(Some(frame)) =
            tokio::time::timeout(Duration::from_millis(100), sub.recv()).await
        {
            if let Ok(json) = serde_json::from_slice::<serde_json::Value>(&frame.data) {
                accounts.observe(&json);
            }
        }
        let session_path = ctrl.session_path();
        let mut out = DriverReport::blank();
        out.observed = accounts.total;
        out.unmetered = accounts.unmetered();
        // Go `scheduleRun.execute`'s clean flag, computed the same way:
        // settle charges `clean && !unmetered`, so the driver pre-ANDs it.
        out.clean = accounts.turn_done && !out.unmetered;
        out.report = accounts.report();
        out.session_path = session_path;
        Self::settle_verdict(&mut out, &accounts, wall_fired, receipt);
        out
    }

    /// Go `scheduleRun.outcome`'s precedence, over what this host observed.
    fn settle_verdict(
        out: &mut DriverReport,
        accounts: &Accounts,
        wall_fired: bool,
        receipt: Result<Result<TurnReceipt, SubmitRefusal>, tokio::task::JoinError>,
    ) {
        // A failed turn's cause is the finding, but the typed error's text is
        // what the person reads: the record carries both, never only the code.
        let error_text = match &receipt {
            Ok(Ok(turn)) => turn.error.as_ref().map(ToString::to_string),
            _ => None,
        };
        let (state, cause) = if accounts.over_budget {
            (RunVerdict::BudgetStopped, Some(RunCause::TokenLimit))
        } else if accounts.unmetered() {
            (RunVerdict::BudgetStopped, Some(RunCause::Unmetered))
        } else if wall_fired {
            (RunVerdict::BudgetStopped, Some(RunCause::WallLimit))
        } else {
            match &receipt {
                Err(_) => (RunVerdict::Failed, Some(RunCause::RunError)),
                Ok(Err(SubmitRefusal::NoProviderConfigured)) => {
                    (RunVerdict::Failed, Some(RunCause::GrantRefused))
                }
                Ok(Err(SubmitRefusal::Busy)) => (RunVerdict::Failed, Some(RunCause::RunError)),
                Ok(Ok(done)) if done.cancelled || done.error.as_ref().is_some_and(is_cancelled) => {
                    (RunVerdict::Interrupted, Some(RunCause::Cancelled))
                }
                Ok(Ok(done)) if done.error.is_some() => {
                    (RunVerdict::Failed, Some(RunCause::RunError))
                }
                _ if accounts.parked_ask => (RunVerdict::Blocked, None),
                _ => (RunVerdict::Succeeded, None),
            }
        };
        if matches!(cause, Some(RunCause::RunError)) {
            let fallback = match &receipt {
                Ok(Err(SubmitRefusal::Busy)) => {
                    Some("the runtime was busy with another turn".to_owned())
                }
                Err(join) => Some(format!("the scheduled turn task died: {join}")),
                _ => None,
            };
            if let Some(text) = error_text.or(fallback) {
                out.report = text;
            }
        }
        out.state = Some(state);
        out.cause = cause;
    }
}

/// Go `failed(schedrun.CodeBuild)`: this build could not carry the confirmed
/// request; the run is recorded refused, never reported as run.
fn build_failed() -> DriverReport {
    let mut report = DriverReport::blank();
    report.state = Some(RunVerdict::Failed);
    report.cause = Some(RunCause::GrantRefused);
    report.report = "the confirmed schedule could not open a runtime".to_owned();
    report
}

fn is_cancelled(err: &TurnError) -> bool {
    matches!(
        err,
        TurnError::Cancelled | TurnError::Provider(ProviderError::Cancelled)
    )
}

/// One host's scheduler tick: it re-opens the store each call (Go re-reads the
/// roots per tick, so a state root that moved is not a stale one) and carries
/// the claimed slot through the production driver.
pub struct HostTicker {
    hub: Arc<Hub>,
    state_dir: PathBuf,
    home: PathBuf,
}

impl HostTicker {
    pub fn new(hub: Arc<Hub>, state_dir: PathBuf, home: PathBuf) -> Self {
        Self {
            hub,
            state_dir,
            home,
        }
    }

    /// One tick over the board: claim at most one due slot and carry it. The
    /// machine's own dedup, grace and budget rules decide what is due; this
    /// adds no eligibility rule of its own.
    pub fn tick(&self) -> TickOutcome {
        let mut out = TickOutcome::default();
        let store = match RunStore::open(crate::host_schedule::scheduler_store_dir(&self.state_dir))
        {
            Ok(store) => store,
            Err(cause) => {
                out.skipped
                    .push(("store".to_owned(), cause.wire_code().to_owned()));
                return out;
            }
        };
        let policy = RunPolicy::defaults();
        let report = match store.scan(&policy) {
            Ok(report) => report,
            Err(cause) => {
                out.skipped
                    .push(("scan".to_owned(), cause.wire_code().to_owned()));
                return out;
            }
        };
        for slot in &report.skipped {
            let reason = match slot.reason {
                SkipKind::Missed => "missed",
                SkipKind::BudgetWindow => "budget_window",
            };
            out.skipped
                .push((slot.trigger_id.clone(), reason.to_owned()));
        }
        for refused in &report.refused {
            out.skipped.push((
                refused.trigger_id.clone(),
                refused.cause.wire_code().to_owned(),
            ));
        }
        let Some(claimed) = &report.claimed else {
            return out;
        };
        let trust = crate::schedule::trusts(&self.home);
        let ChildReport {
            settled,
            state,
            cause,
        } = store.exec(
            &policy,
            &claimed.trigger_id,
            &trust,
            Some(&HostRunDriver::new(self.hub.clone())),
        );
        let code = cause.as_ref().map(RunCause::wire_code).unwrap_or("");
        if settled {
            out.ran
                .push(format!("{}: {state} {code}", claimed.trigger_id));
        } else {
            out.skipped
                .push((claimed.trigger_id.clone(), code.to_owned()));
        }
        out
    }
}

/// Assembles the Go ticker's two halves over the already-tested gate: the loop
/// asks the gate on every tick, and only under the machine-wide lock does it
/// run one [`HostTicker`] tick and report what each slot became.
pub fn host_schedule_loop(
    ticker: Arc<HostTicker>,
    gate: Arc<ScheduleGate>,
    on_log: Arc<dyn Fn(&str) + Send + Sync>,
) -> ScheduleLoop {
    let running = Arc::clone(&ticker);
    let tick: TickRunner = Arc::new(move || running.tick());
    let logged: TickDone = Arc::new(move |out: &TickOutcome| {
        for entry in &out.ran {
            on_log(&format!("{TICK_LOG_PREFIX}ran {entry}"));
        }
        for (id, reason) in &out.skipped {
            on_log(&format!("{TICK_LOG_PREFIX}skipped {id} {reason}"));
        }
    });
    ScheduleLoop::new(gate, tick, Some(logged))
}

/// Installs this launch's schedule tick. The gate is built here because its two
/// live sources — the tray setting and the open panes — are only both answerable
/// once the hub is, and the loop asks that same gate on every tick rather than
/// running beside it (host.md §6.5, Go `startScheduleTicker`).
pub fn spawn_host_schedule_loop(
    hub: Arc<Hub>,
    supervised: bool,
    on_log: Arc<dyn Fn(&str) + Send + Sync>,
) -> (Arc<ScheduleGate>, Arc<AtomicBool>) {
    let state_dir = reasonix_serve::boot::reasonix_config::reasonix_state_dir();
    let gate = Arc::new(ScheduleGate::new(
        state_dir.clone(),
        supervised,
        crate::host_tray::tray_setting_source(reasonix_serve::boot::user_config_path()),
        {
            let hub = hub.clone();
            Arc::new(move || hub.runtimes().len())
        },
    ));
    let stop = Arc::new(AtomicBool::new(false));
    let ticker = Arc::new(HostTicker::new(
        hub,
        state_dir,
        reasonix_serve::boot::reasonix_config::reasonix_home_dir(),
    ));
    host_schedule_loop(ticker, Arc::clone(&gate), on_log).spawn(stop.clone());
    (gate, stop)
}
