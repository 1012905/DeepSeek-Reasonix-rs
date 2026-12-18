//! The Studio host's schedule-ticker gate (host.md §6.5), written where the
//! reference writes it: inside the per-tick closure, so a change to the tray
//! setting or to how many panes are open reaches the next tick without a
//! restart. The ticker's own loop and its per-run reports land with the
//! scheduler machine.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

/// One machine ticks once: the lock every kernel on it contends for (Go
/// `scheduler.lock` beside the schedule store).
pub const SCHEDULER_LOCK_FILE: &str = "scheduler.lock";

/// Go `scheduleEligible`: a supervised lifetime and something the person can
/// see. An orphan, or a kernel nobody can see, never spends on anyone's behalf.
pub fn schedule_eligible(supervised: bool, icon_live: bool, panes: usize) -> bool {
    supervised && (icon_live || panes > 0)
}

/// Go `Roots.ScheduleDir`: the schedule store sits under the state root.
pub fn scheduler_store_dir(state_dir: &Path) -> PathBuf {
    state_dir.join("schedules")
}

/// The lock path the ticker takes, in the store directory it was given.
pub fn scheduler_lock_path(state_dir: &Path) -> PathBuf {
    scheduler_store_dir(state_dir).join(SCHEDULER_LOCK_FILE)
}

/// The held machine-wide lock; dropping it lets the next tick run.
pub type SchedulerLock = reasonix_core::filelock::FileLockGuard;

#[derive(Debug, thiserror::Error)]
pub enum SchedulerLockError {
    #[error("create the schedule store: {0}")]
    Store(std::io::Error),
    #[error(transparent)]
    Lock(#[from] reasonix_core::filelock::FileLockError),
}

/// Takes the machine-wide lock without waiting. `Lock(Held)` is the answer a
/// second kernel gives on a machine that is already ticking.
pub fn acquire_scheduler_lock(state_dir: &Path) -> Result<SchedulerLock, SchedulerLockError> {
    std::fs::create_dir_all(scheduler_store_dir(state_dir)).map_err(SchedulerLockError::Store)?;
    Ok(reasonix_core::filelock::try_acquire(&scheduler_lock_path(
        state_dir,
    ))?)
}

/// What `studioTray.IconLive` answers: the status icon is up unless the user
/// setting says off. Re-read per call, because a window that turns the icon
/// back on must start being seen without a restart.
pub fn icon_live(desktop_tray: &str) -> bool {
    !desktop_tray.eq_ignore_ascii_case("off")
}

/// The live tray answer for one tick (Go `studioTray.IconLive`), and the live
/// open-pane count. Both are asked per tick, never captured at startup.
pub type LiveSetting = Arc<dyn Fn() -> String + Send + Sync>;
pub type LivePanes = Arc<dyn Fn() -> usize + Send + Sync>;

/// The host half of Go's `scheduler.Loop`: what may tick, and the lock a tick
/// has to hold.
pub struct ScheduleGate {
    state_dir: PathBuf,
    supervised: bool,
    tray: LiveSetting,
    panes: LivePanes,
}

impl ScheduleGate {
    pub fn new(state_dir: PathBuf, supervised: bool, tray: LiveSetting, panes: LivePanes) -> Self {
        Self {
            state_dir,
            supervised,
            tray,
            panes,
        }
    }

    pub fn eligible(&self) -> bool {
        let tray = (self.tray)();
        schedule_eligible(
            self.supervised,
            crate::host_tray::icon_live(&tray),
            (self.panes)(),
        )
    }

    /// Claims this machine's tick: nothing at all when the kernel may not
    /// schedule, and nothing when another kernel holds the lock.
    pub fn claim(&self) -> Option<Result<SchedulerLock, SchedulerLockError>> {
        self.eligible()
            .then(|| acquire_scheduler_lock(&self.state_dir))
    }
}

/// How often a loop considers a tick when no cadence was named (Go
/// `scheduler.DefaultEvery`).
pub const DEFAULT_EVERY: Duration = Duration::from_secs(60);

/// One tick's outcome (Go `scheduler.Result`): what the tick ran and what it
/// skipped. The store claim and runner itself land with the scheduler
/// machine; this type carries whatever the tick closure reports back.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct TickOutcome {
    pub ran: Vec<String>,
    pub skipped: Vec<(String, String)>,
}

/// The tick closure (Go `Loop.Tick`): builds what it needs afresh each call.
pub type TickRunner = Arc<dyn Fn() -> TickOutcome + Send + Sync>;
/// The outcome callback (Go `Loop.Done`): sees what each tick did.
pub type TickDone = Arc<dyn Fn(&TickOutcome) + Send + Sync>;

/// Go `scheduler.Loop`: ticks on an interval, but only while eligible and
/// while holding the machine's one ticker lock. It never decides what runs:
/// the tick closure does.
pub struct ScheduleLoop {
    gate: Arc<ScheduleGate>,
    tick: TickRunner,
    done: Option<TickDone>,
    every: Option<Duration>,
}

impl ScheduleLoop {
    pub fn new(gate: Arc<ScheduleGate>, tick: TickRunner, done: Option<TickDone>) -> Self {
        Self {
            gate,
            tick,
            done,
            every: None,
        }
    }

    /// Override the cadence; otherwise the loop keeps [`DEFAULT_EVERY`].
    pub fn every(mut self, every: Duration) -> Self {
        self.every = Some(every);
        self
    }

    /// Go `Loop.once`: skip when ineligible, skip when another kernel holds
    /// the lock, otherwise run the tick under the guard and hand the outcome
    /// to the done callback before releasing it.
    fn once(&self) {
        if !self.gate.eligible() {
            return;
        }
        let guard = match self.gate.claim() {
            None => return,
            Some(Err(_)) => return,
            Some(Ok(guard)) => guard,
        };
        let outcome = (self.tick)();
        if let Some(done) = &self.done {
            done(&outcome);
        }
        drop(guard);
    }

    /// Go `Loop.Run`: blocks until the stop flag is set.
    pub async fn run(self, stop: Arc<AtomicBool>) {
        let every = self.every.unwrap_or(DEFAULT_EVERY);
        let mut ticker = tokio::time::interval(every);
        while !stop.load(Ordering::Relaxed) {
            tokio::select! {
                _ = ticker.tick() => self.once(),
            }
        }
    }

    /// Spawn the loop on the runtime; the caller owns the stop flag and drops
    /// the handle at process exit, matching the host's fire-and-forget task.
    pub fn spawn(self, stop: Arc<AtomicBool>) -> tokio::task::JoinHandle<()> {
        tokio::spawn(async move { self.run(stop).await })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use reasonix_core::filelock::FileLockError;
    use std::sync::atomic::AtomicUsize;

    fn temp_dir(name: &str) -> PathBuf {
        let base =
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../target/tmp/assembly-host");
        let dir = base.join(name);
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn an_unsupervised_kernel_is_never_eligible() {
        for (icon, panes) in [(false, 0), (true, 0), (false, 3), (true, 3)] {
            assert!(!schedule_eligible(false, icon, panes));
        }
    }

    #[test]
    fn a_supervised_kernel_needs_something_the_person_can_see() {
        assert!(!schedule_eligible(true, false, 0));
        assert!(schedule_eligible(true, true, 0));
        assert!(schedule_eligible(true, false, 1));
        assert!(schedule_eligible(true, true, 1));
    }

    #[test]
    fn the_lock_lives_beside_the_schedule_store() {
        let path = scheduler_lock_path(Path::new("/state"));
        assert_eq!(
            path,
            PathBuf::from("/state")
                .join("schedules")
                .join("scheduler.lock")
        );
    }

    #[test]
    fn one_lock_is_held_at_a_time_on_this_machine() {
        let state = temp_dir("scheduler-lock");
        // The store directory is created by the acquisition, not by the caller.
        assert!(!scheduler_store_dir(&state).exists());
        let held = acquire_scheduler_lock(&state).expect("first lock");
        assert!(scheduler_store_dir(&state).is_dir());
        let second = acquire_scheduler_lock(&state);
        assert!(
            matches!(second, Err(SchedulerLockError::Lock(FileLockError::Held))),
            "a second kernel got {second:?} while the first held the lock"
        );
        drop(held);
        drop(acquire_scheduler_lock(&state).expect("the lock returns once released"));
    }

    fn gate(
        state: &Path,
        tray: Arc<std::sync::Mutex<String>>,
        panes: Arc<std::sync::Mutex<usize>>,
    ) -> ScheduleGate {
        let live_tray = tray.clone();
        let live_panes = panes.clone();
        ScheduleGate::new(
            state.to_path_buf(),
            true,
            Arc::new(move || live_tray.lock().unwrap().clone()),
            Arc::new(move || *live_panes.lock().unwrap()),
        )
    }

    #[test]
    fn the_gate_asks_its_sources_on_every_tick() {
        let state = temp_dir("schedule-gate");
        let tray = Arc::new(std::sync::Mutex::new("off".to_owned()));
        let panes = Arc::new(std::sync::Mutex::new(0usize));
        let gate = gate(&state, tray.clone(), panes.clone());
        assert!(!gate.eligible());
        assert!(gate.claim().is_none(), "an unseen kernel claims nothing");

        *tray.lock().unwrap() = "auto".to_owned();
        assert!(gate.eligible(), "the icon went up without a restart");

        *tray.lock().unwrap() = "off".to_owned();
        *panes.lock().unwrap() = 1;
        assert!(gate.eligible(), "an open pane is seen too");

        *panes.lock().unwrap() = 0;
        assert!(!gate.eligible());
    }

    #[test]
    fn a_second_kernel_finds_the_tick_already_claimed() {
        let state = temp_dir("schedule-gate-locked");
        let tray = Arc::new(std::sync::Mutex::new("auto".to_owned()));
        let panes = Arc::new(std::sync::Mutex::new(0usize));
        let first = gate(&state, tray.clone(), panes.clone());
        let second = gate(&state, tray, panes);
        let _held = first.claim().expect("eligible").expect("free");
        assert!(matches!(
            second.claim(),
            Some(Err(SchedulerLockError::Lock(FileLockError::Held)))
        ));
    }

    #[test]
    fn an_ineligible_kernel_does_not_even_take_the_lock() {
        let state = temp_dir("schedule-gate-ineligible");
        let tray = Arc::new(std::sync::Mutex::new("off".to_owned()));
        let panes = Arc::new(std::sync::Mutex::new(0usize));
        let gate = gate(&state, tray, panes);
        assert!(gate.claim().is_none());
        assert!(
            !scheduler_store_dir(&state).exists(),
            "a kernel that may not schedule leaves the store alone"
        );
    }

    #[tokio::test]
    async fn loop_never_ticks_while_ineligible() {
        let state = temp_dir("loop-ineligible");
        let tray = Arc::new(std::sync::Mutex::new("off".to_owned()));
        let panes = Arc::new(std::sync::Mutex::new(0usize));
        let gate = Arc::new(gate(&state, tray.clone(), panes.clone()));
        let ticks = Arc::new(AtomicUsize::new(0));
        let counted = ticks.clone();
        let loop_ = ScheduleLoop::new(
            gate,
            Arc::new(move || {
                counted.fetch_add(1, Ordering::Relaxed);
                TickOutcome::default()
            }),
            None,
        )
        .every(Duration::from_millis(5));
        let stop = Arc::new(AtomicBool::new(false));
        let handle = loop_.spawn(stop.clone());
        tokio::time::sleep(Duration::from_millis(80)).await;
        stop.store(true, Ordering::Relaxed);
        handle.await.expect("loop task joins");
        assert_eq!(ticks.load(Ordering::Relaxed), 0);
    }

    #[tokio::test]
    async fn loop_stands_by_while_another_kernel_holds_the_lock() {
        let state = temp_dir("loop-lock-held");
        let tray = Arc::new(std::sync::Mutex::new("auto".to_owned()));
        let panes = Arc::new(std::sync::Mutex::new(0usize));
        let _held = acquire_scheduler_lock(&state).expect("first lock");
        let gate = Arc::new(gate(&state, tray, panes));
        let ticks = Arc::new(AtomicUsize::new(0));
        let counted = ticks.clone();
        let loop_ = ScheduleLoop::new(
            gate,
            Arc::new(move || {
                counted.fetch_add(1, Ordering::Relaxed);
                TickOutcome::default()
            }),
            None,
        )
        .every(Duration::from_millis(5));
        let stop = Arc::new(AtomicBool::new(false));
        let handle = loop_.spawn(stop.clone());
        tokio::time::sleep(Duration::from_millis(80)).await;
        stop.store(true, Ordering::Relaxed);
        handle.await.expect("loop task joins");
        assert_eq!(ticks.load(Ordering::Relaxed), 0);
    }

    #[tokio::test]
    async fn loop_ticks_under_the_lock_and_releases_it() {
        let state = temp_dir("loop-ticks");
        let tray = Arc::new(std::sync::Mutex::new("auto".to_owned()));
        let panes = Arc::new(std::sync::Mutex::new(0usize));
        let gate = Arc::new(gate(&state, tray, panes));
        let ticks = Arc::new(AtomicUsize::new(0));
        let seen = Arc::new(AtomicUsize::new(0));
        let counted = ticks.clone();
        let seen_count = seen.clone();
        let loop_ = ScheduleLoop::new(
            gate,
            Arc::new(move || {
                counted.fetch_add(1, Ordering::Relaxed);
                TickOutcome::default()
            }),
            Some(Arc::new(move |_out| {
                seen_count.fetch_add(1, Ordering::Relaxed);
            })),
        )
        .every(Duration::from_millis(5));
        let stop = Arc::new(AtomicBool::new(false));
        let handle = loop_.spawn(stop.clone());
        tokio::time::sleep(Duration::from_millis(80)).await;
        stop.store(true, Ordering::Relaxed);
        handle.await.expect("loop task joins");
        assert!(
            ticks.load(Ordering::Relaxed) > 0,
            "the loop ticked under the lock"
        );
        assert_eq!(
            seen.load(Ordering::Relaxed),
            ticks.load(Ordering::Relaxed),
            "the done callback saw every tick"
        );
        // Every tick's guard is released: a fresh acquire succeeds afterward.
        acquire_scheduler_lock(&state).expect("lock released after the ticks");
    }

    #[tokio::test]
    async fn two_loops_on_one_lock_file_never_tick_together() {
        let state = temp_dir("loop-two-kernels");
        let tray = Arc::new(std::sync::Mutex::new("auto".to_owned()));
        let panes = Arc::new(std::sync::Mutex::new(0usize));
        let inside = Arc::new(AtomicUsize::new(0));
        let overlap = Arc::new(AtomicUsize::new(0));
        let ticks = Arc::new(AtomicUsize::new(0));
        let mut handles = Vec::new();
        let stops: Vec<_> = (0..2).map(|_| Arc::new(AtomicBool::new(false))).collect();
        for _ in 0..2 {
            let gate = Arc::new(gate(&state, tray.clone(), panes.clone()));
            let inside = inside.clone();
            let overlap = overlap.clone();
            let ticks = ticks.clone();
            let loop_ = ScheduleLoop::new(
                gate,
                Arc::new(move || {
                    let at = inside.fetch_add(1, Ordering::SeqCst) + 1;
                    if at > 1 {
                        overlap.fetch_add(1, Ordering::SeqCst);
                    }
                    ticks.fetch_add(1, Ordering::Relaxed);
                    std::thread::sleep(Duration::from_millis(12));
                    inside.fetch_sub(1, Ordering::SeqCst);
                    TickOutcome::default()
                }),
                None,
            )
            .every(Duration::from_millis(5));
            handles.push(loop_.spawn(stops[handles.len()].clone()));
        }
        tokio::time::sleep(Duration::from_millis(150)).await;
        for stop in &stops {
            stop.store(true, Ordering::Relaxed);
        }
        for h in handles {
            h.await.expect("loop task joins");
        }
        assert!(ticks.load(Ordering::Relaxed) > 0, "both loops got a tick");
        assert_eq!(
            overlap.load(Ordering::Relaxed),
            0,
            "no two ticks overlap on one machine"
        );
    }
}
