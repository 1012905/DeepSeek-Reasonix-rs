//! The scheduled-run machine: one supervisor tick over the store, and the child's
//! claim-to-settle protocol (Go `runtime/scheduler.Scheduler.Tick` and
//! `frontend/schedulerun.scheduleRun.exec`).
//!
//! The child reads the run it was named for from the store and never from its
//! arguments. Two things the Go child gets from its supervisor are minted here
//! instead, because no supervisor is ported: the start token (Go receives it over
//! the schedrun pipe) and the claim itself (Go's ticker makes it). A run store
//! drives the store's own transitions and nothing else, so the ceilings a person
//! confirmed are the ones the run is admitted and settled against.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Duration as ChronoDuration, TimeZone, Timelike, Utc};

use reasonix_state::schedule::{
    CONFIRMED_BY_HUMAN, Error as StoreError, Outcome, Pending, Policy, Posture, Run, RunResult,
    RunState, Schedule, SkipReason, Status, Store, TriggerKind, digest, latest_slot, trigger_id,
};

/// Go `scheduler.DefaultLateGrace`: how late a slot may still start.
pub const DEFAULT_LATE_GRACE: Duration = Duration::from_secs(15 * 60);

/// The clock a run store reads, so a scan and its claim agree on one instant.
pub type Clock = Arc<dyn Fn() -> DateTime<Utc> + Send + Sync>;

/// The ceilings a claim is admitted against and a settlement reads its charge
/// from. Carried as a session value because ADR-0001 keeps `reasonix-state` below
/// any crate that has not already been granted it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RunPolicy(Policy);

impl RunPolicy {
    /// The built-in ceilings, for a caller that reads no user configuration.
    pub fn defaults() -> Self {
        Self(Policy::default())
    }

    /// A policy the caller resolved from user configuration (Go
    /// `scheduler.OpenUserStore`, which reads `[schedule]` and nothing else).
    pub fn resolved(policy: Policy) -> Self {
        Self(policy)
    }
}

/// How a run ended, in the vocabulary the store settles with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunVerdict {
    Succeeded,
    Failed,
    Blocked,
    BudgetStopped,
    Interrupted,
}

impl RunVerdict {
    fn state(self) -> RunState {
        match self {
            RunVerdict::Succeeded => RunState::SUCCEEDED,
            RunVerdict::Failed => RunState::FAILED,
            RunVerdict::Blocked => RunState::BLOCKED,
            RunVerdict::BudgetStopped => RunState::BUDGET_STOPPED,
            RunVerdict::Interrupted => RunState::INTERRUPTED,
        }
    }

    /// The wire spelling the run record and the board row carry.
    pub fn as_str(self) -> &'static str {
        match self {
            RunVerdict::Succeeded => "succeeded",
            RunVerdict::Failed => "failed",
            RunVerdict::Blocked => "blocked",
            RunVerdict::BudgetStopped => "budget_stopped",
            RunVerdict::Interrupted => "interrupted",
        }
    }
}

/// Why a run did not reach a result, or why the machine stopped it. The variant
/// is the identity a caller branches on; [`wire_code`](Self::wire_code) is the
/// dotted spelling the log line and the run record carry, spelled as Go's
/// `schedrun.Code*` constants so both kernels name one cause with one string.
#[derive(Debug)]
pub enum RunCause {
    /// The state root the schedule store lives under is unknown.
    NoStateDir,
    /// Go `schedrun.CodeNotFound`: no run, or no schedule behind it.
    NotFound,
    /// Go `schedrun.CodeRunHeld`: another executor holds the run's lease.
    RunHeld,
    /// Go `schedrun.CodeRunStarted`: this run's work already began.
    RunStarted,
    /// Go `schedrun.CodeRunToken`: the start token is not this run's.
    RunToken,
    /// Go `schedrun.CodeRunSettled`: the run is past its in-flight states.
    RunSettled,
    /// Go `schedrun.CodeDigest`: not exactly what a person confirmed.
    Digest,
    /// Go `schedrun.CodeWorkspaceUntrust`: the project left the trusted list.
    WorkspaceUntrusted,
    /// Go `tool.CodeRootMissing`: the confirmed workspace is not a directory.
    WorkspaceMissing,
    /// Go `schedrun.CodeBuild`: the confirmed grant names what this build refuses.
    GrantRefused,
    /// Go `schedrun.CodeBuild`: nothing in this build runs the claimed turn.
    Unwired,
    /// Go `schedrun.CodeTokenLimit`: the run passed its token ceiling.
    TokenLimit,
    /// Go `schedrun.CodeWallLimit`: the run passed its wall-clock limit.
    WallLimit,
    /// Go `schedrun.CodeUnmetered`: a request answered with no usage report, so
    /// the tokens spent are not known.
    Unmetered,
    /// Go `schedrun.CodeRepeatParked`: the run parked one kind of request too
    /// often.
    RepeatParked,
    /// Go `schedrun.CodeParkLimit`: the run hit its park ceiling.
    ParkLimit,
    /// Go `schedrun.CodeCancelled`: the run was cancelled.
    Cancelled,
    /// Go `schedrun.CodeRunError`: the turn itself failed.
    RunError,
    /// The store refused, or could not be read or written.
    Store(StoreError),
}

impl RunCause {
    /// The dotted code Go's supervisor writes in its log line for this cause.
    pub fn wire_code(&self) -> &'static str {
        match self {
            RunCause::NoStateDir | RunCause::Store(_) => "schedule.store_error",
            RunCause::NotFound => "schedule.not_found",
            RunCause::RunHeld => "schedule.run_held",
            RunCause::RunStarted => "schedule.run_started",
            RunCause::RunToken => "schedule.run_token",
            RunCause::RunSettled => "schedule.run_settled",
            RunCause::Digest => "schedule.digest_mismatch",
            RunCause::WorkspaceUntrusted => "schedule.workspace_untrusted",
            RunCause::WorkspaceMissing => reasonix_tools::roots::CODE_ROOT_MISSING,
            RunCause::GrantRefused | RunCause::Unwired => "schedule.build_failed",
            RunCause::TokenLimit => "schedule.token_limit",
            RunCause::WallLimit => "schedule.wall_limit",
            RunCause::Unmetered => "schedule.unmetered",
            RunCause::RepeatParked => "schedule.repeat_parked",
            RunCause::ParkLimit => "schedule.park_limit",
            RunCause::Cancelled => "schedule.cancelled",
            RunCause::RunError => "schedule.run_error",
        }
    }
}

impl std::fmt::Display for RunCause {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RunCause::NoStateDir => f.write_str("the state directory is unknown"),
            RunCause::NotFound => f.write_str("no run is recorded under this id"),
            RunCause::RunHeld => f.write_str("another executor holds this run"),
            RunCause::RunStarted => f.write_str("this run's work already started"),
            RunCause::RunToken => f.write_str("the start token is not this run's"),
            RunCause::RunSettled => f.write_str("this run already settled"),
            RunCause::Digest => f.write_str("the confirmed content changed"),
            RunCause::WorkspaceUntrusted => f.write_str("the workspace is not trusted"),
            RunCause::WorkspaceMissing => f.write_str("the workspace is not a directory"),
            RunCause::GrantRefused => f.write_str("the confirmed grant is refused"),
            RunCause::Unwired => f.write_str("no machine runs the claimed turn"),
            RunCause::TokenLimit => f.write_str("the run passed its token ceiling"),
            RunCause::WallLimit => f.write_str("the run passed its wall-clock limit"),
            RunCause::Unmetered => f.write_str("the run spent unmeasured tokens"),
            RunCause::RepeatParked => f.write_str("the run parked the same request"),
            RunCause::ParkLimit => f.write_str("the run hit its park ceiling"),
            RunCause::Cancelled => f.write_str("the run was cancelled"),
            RunCause::RunError => f.write_str("the turn failed"),
            RunCause::Store(err) => write!(f, "{err}"),
        }
    }
}

impl std::error::Error for RunCause {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            RunCause::Store(err) => Some(err),
            _ => None,
        }
    }
}

impl From<StoreError> for RunCause {
    fn from(err: StoreError) -> Self {
        match err {
            StoreError::RunHeld => RunCause::RunHeld,
            StoreError::RunStarted => RunCause::RunStarted,
            StoreError::RunToken => RunCause::RunToken,
            StoreError::RunSettled => RunCause::RunSettled,
            StoreError::RunNotFound | StoreError::NotFound => RunCause::NotFound,
            StoreError::DigestMismatch => RunCause::Digest,
            other => RunCause::Store(other),
        }
    }
}

/// What the driver of one claimed run is told: the confirmed schedule projected
/// onto this slot, with each ceiling already cut to what the policy allows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunPlan {
    pub trigger_id: String,
    pub schedule_id: String,
    pub label: String,
    pub workspace: String,
    pub prompt: String,
    /// The `provider/model` reference the person confirmed.
    pub model_ref: String,
    pub effort: String,
    /// The granted tool names; empty denies every one of them.
    pub tools: Vec<String>,
    pub per_run_tokens: i64,
    pub per_run_steps: i64,
    pub per_run_wall_sec: i64,
}

/// What one run's driver reports back (Go `schedrun.Done`). `cause` is the
/// producer's own reason, recorded rather than left for the reader to infer.
#[derive(Debug, Default)]
pub struct DriverReport {
    /// `None` when the driver reached no verdict, which leaves the run in flight.
    pub state: Option<RunVerdict>,
    pub cause: Option<RunCause>,
    /// Tokens the run was seen to spend.
    pub observed: i64,
    /// Whether the usage stream ran to its end, so `observed` is the whole extent.
    pub clean: bool,
    /// Whether a request answered with no usage report, so the extent is unknown.
    pub unmetered: bool,
    pub report: String,
    /// Machine-attached, so a driver that cannot reach state reports a verdict.
    pub(crate) pending: Vec<Pending>,
    pub(crate) posture: Posture,
    pub session_path: String,
}

/// The turn-loop seam a claimed run is driven through. The host that owns the
/// boot machine implements it; nothing below `reasonix-assembly` may.
pub trait RunDriver: Send + Sync {
    fn run(&self, plan: &RunPlan) -> DriverReport;
}

impl DriverReport {
    /// The empty report for a driver outside this crate: the machine-owned
    /// ledger starts at its zero value and only the machine fills it in.
    pub fn blank() -> Self {
        Self::default()
    }
}

/// The admission ceiling `Registry::restrict` accepts; `reasonix-tools` keeps
/// its own alias private to that module, so the grant restates the same type.
type GrantAdmit = Arc<dyn Fn(&dyn reasonix_tools::Tool) -> bool + Send + Sync>;

/// Narrows an opened runtime's registry to exactly the tool names a person
/// confirmed for this schedule; an empty grant leaves the run with no tools.
/// The composition root cannot name `reasonix-tools`, so the ceiling crosses
/// here (Go `observeAdmits`: the grant removes, it never just hides).
pub fn grant_tools(registry: &reasonix_tools::Registry, names: &[String]) {
    let admitted: std::collections::BTreeSet<String> = names.iter().cloned().collect();
    let admit: GrantAdmit = Arc::new(move |tool| admitted.contains(tool.name()));
    registry.restrict(admit);
}

/// One slot a tick claimed for a schedule.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DueSlot {
    pub schedule_id: String,
    pub trigger_id: String,
    pub slot: DateTime<Utc>,
    pub workspace: String,
}

/// Why a slot was recorded as skipped rather than claimed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SkipKind {
    /// Go `schedule.SkipMissed`: the slot aged past the late grace.
    Missed,
    /// Go `schedule.SkipBudgetWindow`: the budget refused it.
    BudgetWindow,
}

impl SkipKind {
    fn reason(self) -> SkipReason {
        match self {
            SkipKind::Missed => SkipReason::MISSED,
            SkipKind::BudgetWindow => SkipReason::BUDGET_WINDOW,
        }
    }
}

/// A slot deliberately not run, and the record that says so.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkippedSlot {
    pub schedule_id: String,
    pub trigger_id: String,
    pub slot: DateTime<Utc>,
    pub reason: SkipKind,
}

/// A slot the store would not admit, by the cause it answered with.
#[derive(Debug)]
pub struct RefusedSlot {
    pub schedule_id: String,
    pub trigger_id: String,
    pub cause: RunCause,
}

/// What one due-scan tick did (Go `scheduler.Result`).
#[derive(Debug, Default)]
pub struct TickReport {
    pub reaped: Vec<String>,
    /// The one slot this tick claimed; a tick never starts a second run.
    pub claimed: Option<DueSlot>,
    pub skipped: Vec<SkippedSlot>,
    pub refused: Vec<RefusedSlot>,
    /// The machine-wide switch was on, so nothing was considered.
    pub paused: bool,
}

/// What the child reached: whether the store carries a final answer for the slot,
/// its state, and the cause the child names.
#[derive(Debug)]
pub struct ChildReport {
    pub settled: bool,
    /// The settled state's wire spelling, empty when nothing settled.
    pub state: String,
    pub cause: Option<RunCause>,
}

impl ChildReport {
    fn unsettled(cause: RunCause) -> Self {
        Self {
            settled: false,
            state: String::new(),
            cause: Some(cause),
        }
    }
}

/// The store one tick or one child drives, opened at the directory the host
/// resolved for it.
pub struct RunStore {
    store: Store,
    dir: PathBuf,
    now: Clock,
}

impl RunStore {
    /// Opens the store at `dir`, on the wall clock.
    pub fn open(dir: impl Into<PathBuf>) -> Result<Self, RunCause> {
        Self::at(dir, Arc::new(Utc::now))
    }

    /// Opens the store at `dir` reading time from `now`. An unresolved root is the
    /// machine's own refusal, never a store opened at a relative path.
    pub fn at(dir: impl Into<PathBuf>, now: Clock) -> Result<Self, RunCause> {
        let dir = dir.into();
        if dir.as_os_str().is_empty() {
            return Err(RunCause::NoStateDir);
        }
        let store = Store::open_with_clock(&dir, Arc::clone(&now)).map_err(RunCause::Store)?;
        Ok(Self {
            dir: store.dir().to_path_buf(),
            store,
            now,
        })
    }

    /// The directory the store, its leases and its results live under.
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Go `Scheduler.Tick`: reaps the runs whose executor is gone, then claims at
    /// most one due slot and records every slot it passed over. The claimed slot is
    /// handed back rather than run: spawning the child is the supervisor's job, and
    /// the Go supervisor has no Rust port.
    pub fn scan(&self, policy: &RunPolicy) -> Result<TickReport, RunCause> {
        let mut out = TickReport {
            reaped: self.store.reap_dead(&policy.0).map_err(RunCause::from)?,
            ..TickReport::default()
        };
        let (manifest, _) = self.store.snapshot().map_err(RunCause::from)?;
        if manifest.paused_all {
            out.paused = true;
            return Ok(out);
        }
        let now = self.instant();
        for sc in manifest
            .schedules
            .iter()
            .filter(|s| s.status == Status::ACTIVE)
        {
            let Some(slot) = latest_slot(&sc.trigger, now) else {
                continue;
            };
            let id = trigger_id(&sc.id, slot);
            if manifest.runs.iter().any(|r| r.trigger_id == id) {
                continue;
            }
            if now - slot > grace_for(sc) {
                out.skipped
                    .extend(self.skipped(&sc.id, &id, slot, SkipKind::Missed));
                continue;
            }
            match self.store.claim(&policy.0, &sc.id, slot) {
                Ok(run) => {
                    out.claimed = Some(DueSlot {
                        schedule_id: sc.id.clone(),
                        trigger_id: run.trigger_id,
                        slot: run.slot_at,
                        workspace: sc.target.workspace.clone(),
                    });
                    return Ok(out);
                }
                Err(err) => {
                    if passes_over(&err) {
                        continue;
                    }
                    if err.is_budget() {
                        out.skipped
                            .extend(self.skipped(&sc.id, &id, slot, SkipKind::BudgetWindow));
                        continue;
                    }
                    out.refused.push(RefusedSlot {
                        schedule_id: sc.id.clone(),
                        trigger_id: id,
                        cause: RunCause::from(err),
                    });
                }
            }
        }
        Ok(out)
    }

    /// The child half (Go `scheduleRun.exec`): holds the lease that says this run
    /// is alive, loads exactly what a person confirmed, opens the run, drives it,
    /// and records both the result and the settlement. `driver` is `None` when
    /// nothing in this build can run the turn, which is recorded as a refusal the
    /// board renders rather than left blank.
    pub fn exec(
        &self,
        policy: &RunPolicy,
        id: &str,
        trust: &dyn Fn(&str) -> bool,
        driver: Option<&dyn RunDriver>,
    ) -> ChildReport {
        match self.carried(policy, id, trust, driver) {
            Ok(report) => report,
            Err(cause) => ChildReport::unsettled(cause),
        }
    }

    fn carried(
        &self,
        policy: &RunPolicy,
        id: &str,
        trust: &dyn Fn(&str) -> bool,
        driver: Option<&dyn RunDriver>,
    ) -> Result<ChildReport, RunCause> {
        let lease = self.store.hold_run(id).map_err(RunCause::from)?;
        let (schedule_id, slot) = split_trigger_id(id).ok_or(RunCause::NotFound)?;
        let (run, sc) = self.load(schedule_id, id, trust)?;
        self.grant_is_carriable(&sc)?;
        let Some(driver) = driver else {
            return Ok(self.refuse_unwired(schedule_id, slot, run));
        };
        if run.is_none() {
            // Go's ticker claims the slot before it spawns, so a child never has
            // to; until that supervisor lands the child claims it here, which
            // leaves the store's own due, dedup, digest and budget rules as the
            // only thing deciding whether a run may start.
            self.store.claim(&policy.0, schedule_id, slot)?;
        }
        let plan = plan_of(&sc, id, &policy.0);
        let token = self.store.mark_running(id).map_err(RunCause::from)?;
        self.store.start(id, &token).map_err(RunCause::from)?;
        let report = driver.run(&plan);
        drop(lease);
        self.settle(policy, id, report)
    }

    /// Reads the run and the schedule behind it (Go `scheduleRun.load`): a slot
    /// already settled is never run twice, and a schedule that is not exactly what
    /// a person confirmed, or whose project left the trusted list, is not read.
    fn load(
        &self,
        schedule_id: &str,
        id: &str,
        trust: &dyn Fn(&str) -> bool,
    ) -> Result<(Option<Run>, Schedule), RunCause> {
        let (manifest, _) = self.store.snapshot().map_err(RunCause::from)?;
        let run = manifest.runs.iter().find(|r| r.trigger_id == id).cloned();
        if let Some(run) = &run
            && !run.in_flight()
        {
            return Err(RunCause::RunSettled);
        }
        let owner = run
            .as_ref()
            .map(|r| r.schedule_id.as_str())
            .unwrap_or(schedule_id);
        let sc = manifest
            .schedules
            .iter()
            .find(|s| s.id == owner)
            .cloned()
            .ok_or(RunCause::NotFound)?;
        if sc.confirmed.by != CONFIRMED_BY_HUMAN || sc.confirmed.digest != digest(&sc) {
            return Err(RunCause::Digest);
        }
        // Trust is the person's to withdraw: a project no longer on the trusted
        // list is not read by a schedule confirmed while it was.
        if !trust(&sc.target.workspace) {
            return Err(RunCause::WorkspaceUntrusted);
        }
        Ok((run, sc))
    }

    /// Go `scheduleRun.workspace`: the confirmed directory has to exist and the
    /// confirmed grant has to name nothing this build will not hand over.
    fn grant_is_carriable(&self, sc: &Schedule) -> Result<(), RunCause> {
        let ws = Path::new(&sc.target.workspace);
        if !ws.is_dir() {
            return Err(RunCause::WorkspaceMissing);
        }
        if sc.grant.read_only_bash
            || sc
                .grant
                .read_roots
                .iter()
                .any(|root| !same_dir(Path::new(root), ws))
        {
            return Err(RunCause::GrantRefused);
        }
        Ok(())
    }

    /// A run no machine in this build can carry: the slot is recorded as skipped
    /// with the cause, so the board renders why rather than an empty row, and a
    /// claim the store already holds is left for the reaper, exactly as Go's
    /// supervisor leaves one it could not spawn.
    fn refuse_unwired(
        &self,
        schedule_id: &str,
        slot: DateTime<Utc>,
        run: Option<Run>,
    ) -> ChildReport {
        let Some(run) = run else {
            let recorded = self
                .store
                .record_skip(
                    schedule_id,
                    slot,
                    &SkipReason::new(RunCause::Unwired.wire_code()),
                )
                .map_err(RunCause::from);
            return match recorded {
                Ok(()) => ChildReport {
                    settled: true,
                    state: RunState::SKIPPED.as_str().to_string(),
                    cause: Some(RunCause::Unwired),
                },
                Err(_) => ChildReport::unsettled(RunCause::Unwired),
            };
        };
        ChildReport {
            settled: false,
            state: run.state.as_str().to_string(),
            cause: Some(RunCause::Unwired),
        }
    }

    fn settle(
        &self,
        policy: &RunPolicy,
        id: &str,
        mut report: DriverReport,
    ) -> Result<ChildReport, RunCause> {
        let Some(state) = report.state else {
            // No verdict leaves the run in flight, and the lease is gone with this
            // process, so the reaper settles it at the whole cap.
            return Err(report.cause.take().unwrap_or(RunCause::RunError));
        };
        // Go's supervisor reads an unmetered run as one whose extent nobody saw,
        // so the charge is the whole cap and the cause is the metering, not the
        // state the child believed.
        let cause = match (report.unmetered, report.cause.take()) {
            (true, code) => Some(code.unwrap_or(RunCause::Unmetered)),
            (false, code) => code,
        };
        let clean = report.clean && !report.unmetered;
        let recorded = result_of(&report, cause.as_ref());
        let put = self
            .store
            .put_result(id, recorded)
            .err()
            .map(RunCause::from);
        self.store.finish(
            &policy.0,
            id,
            Outcome {
                state: state.state(),
                observed: report.observed.max(0),
                clean,
            },
        )?;
        Ok(ChildReport {
            settled: true,
            state: state.as_str().to_string(),
            cause: cause.or(put),
        })
    }

    /// The store's own instant: UTC cut to the whole second, which is what the
    /// manifest records, so a scan never reads a slot the claim then refuses.
    fn instant(&self) -> DateTime<Utc> {
        (self.now)().with_nanosecond(0).unwrap_or_else(Utc::now)
    }

    /// Go `Scheduler.skip`: a slot is reported as skipped only when the record was
    /// written, so a second ticker never reads the same skip as its own.
    fn skipped(
        &self,
        schedule_id: &str,
        id: &str,
        slot: DateTime<Utc>,
        why: SkipKind,
    ) -> Option<SkippedSlot> {
        self.store
            .record_skip(schedule_id, slot, &why.reason())
            .ok()
            .map(|()| SkippedSlot {
                schedule_id: schedule_id.to_string(),
                trigger_id: id.to_string(),
                slot,
                reason: why,
            })
    }
}

/// Go `scheduler.graceFor`: the default, or a quarter of the interval when the
/// schedule ticks faster than the default allows.
pub(crate) fn grace_for(sc: &Schedule) -> ChronoDuration {
    let default = ChronoDuration::seconds(DEFAULT_LATE_GRACE.as_secs() as i64);
    if sc.trigger.kind != TriggerKind::EVERY || sc.trigger.every_sec <= 0 {
        return default;
    }
    ChronoDuration::seconds(sc.trigger.every_sec / 4).min(default)
}

/// The confirmed schedule projected onto one slot, each ceiling cut to what the
/// policy allows (Go `scheduleRun.execute`'s `min` of budget and policy).
fn plan_of(sc: &Schedule, id: &str, policy: &Policy) -> RunPlan {
    let budget = &sc.budget;
    RunPlan {
        trigger_id: id.to_string(),
        schedule_id: sc.id.clone(),
        label: sc.label.clone(),
        workspace: sc.target.workspace.clone(),
        prompt: sc.prompt.clone(),
        model_ref: format!("{}/{}", sc.model.provider, sc.model.model),
        effort: sc.model.effort.clone(),
        tools: sc.grant.tools.clone(),
        per_run_tokens: budget.per_run_tokens.min(policy.per_run_tokens),
        per_run_steps: budget.per_run_steps.min(policy.per_run_steps),
        per_run_wall_sec: budget.per_run_wall_sec.min(policy.per_run_wall_seconds),
    }
}

/// Go's `schedule.TriggerID` read backwards: a trigger id is the schedule id and
/// the slot's Unix second, and anything else names no slot.
fn split_trigger_id(id: &str) -> Option<(&str, DateTime<Utc>)> {
    let (schedule_id, seconds) = id.rsplit_once('/')?;
    if schedule_id.is_empty() {
        return None;
    }
    Utc.timestamp_opt(seconds.parse().ok()?, 0)
        .single()
        .map(|slot| (schedule_id, slot))
}

/// Go `Scheduler.Tick`'s silent arms: another run is in flight, or somebody else
/// holds this slot. Neither is a finding for the person.
fn passes_over(err: &StoreError) -> bool {
    matches!(
        err,
        StoreError::Concurrency
            | StoreError::AlreadyClaimed
            | StoreError::SlotStale
            | StoreError::NotDue { .. }
    )
}

/// The run's result record. Go carries the cause in the supervisor's `Report`, an
/// object with no Rust counterpart, so here the code is what the record says: a
/// reader of the run sees why it stopped instead of only that it did.
fn result_of(report: &DriverReport, cause: Option<&RunCause>) -> RunResult {
    let code = cause.map(RunCause::wire_code).unwrap_or_default();
    let text = match (code.is_empty(), report.report.trim()) {
        (true, _) => report.report.clone(),
        (false, "") => code.to_string(),
        (false, _) => format!("{code}\n{}", report.report),
    };
    RunResult {
        report: text,
        pending: report.pending.clone(),
        posture: report.posture.clone(),
        session_path: report.session_path.clone(),
        ..RunResult::default()
    }
}

/// Go's `os.SameFile` for the directory a confirmed grant is checked against.
fn same_dir(a: &Path, b: &Path) -> bool {
    let (left, right) = (std::fs::canonicalize(a), std::fs::canonicalize(b));
    matches!((left, right), (Ok(l), Ok(r)) if l == r)
}
