//! The Studio tray answers (host.md §6.4), read from the user file on every
//! ask: what is set is what is up, so a window that turns the icon back on
//! starts being seen without a restart. The state fold ([`Tracker`]) lives
//! here; the prefs endpoint belongs to the serve surface, not to this host.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use reasonix_serve::sink::{AuditForwarder, Event, Sink};

/// Go `studioTray.IconLive`: off is the only setting that hides the kernel.
pub fn icon_live(desktop_tray: &str) -> bool {
    !desktop_tray.eq_ignore_ascii_case("off")
}

/// The setting as the user file states it right now. Go's `LoadForEdit` is the
/// tolerant read: a file that cannot be parsed leaves the documented default
/// standing rather than answering "off" for a setting nobody turned off.
pub fn tray_setting(user_path: &Path) -> String {
    serve_config(user_path)
        .map(|config| config.desktop_tray().to_owned())
        .unwrap_or_default()
}

/// The live source the schedule gate asks on every tick.
pub fn tray_setting_source(user_path: PathBuf) -> Arc<dyn Fn() -> String + Send + Sync> {
    Arc::new(move || tray_setting(&user_path))
}

fn serve_config(user_path: &Path) -> Option<reasonix_serve::boot::Config> {
    reasonix_serve::boot::reasonix_config::Config::load(std::slice::from_ref(&user_path)).ok()
}

// --- The tray state fold (Go `internal/frontend/traystate`) -----------------

const TURN_STARTED: &str = "turn_started";
const TURN_DONE: &str = "turn_done";
const APPROVAL_REQUEST: &str = "approval_request";
const ASK_REQUEST: &str = "ask_request";
const TOOL_DISPATCH: &str = "tool_dispatch";
const TOOL_RESULT: &str = "tool_result";
const MESSAGE: &str = "message";
const TEXT: &str = "text";

/// The one glyph an icon gets, ranked by what the person has to act on: being
/// needed outranks being busy, and busy outranks quiet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mood {
    Idle,
    Working,
    Attention,
}

/// What every open pane adds up to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct TrayState {
    pub panes: usize,
    pub working: usize,
    pub attention: usize,
    /// Background jobs still running: a hidden window with a dev server in it
    /// is the ghost this count exists to prevent.
    pub jobs: usize,
}

impl TrayState {
    pub fn mood(self) -> Mood {
        match () {
            _ if self.attention > 0 => Mood::Attention,
            _ if self.working > 0 => Mood::Working,
            _ => Mood::Idle,
        }
    }

    /// Whether closing the window would leave work behind.
    pub fn busy(self) -> bool {
        self.working > 0 || self.attention > 0 || self.jobs > 0
    }
}

#[derive(Default)]
struct Pane {
    working: bool,
    attention: bool,
}

struct Fold {
    panes: BTreeMap<String, Pane>,
    jobs: usize,
    last: Option<TrayState>,
    changed: Option<Arc<dyn Fn(TrayState) + Send + Sync>>,
}

impl Fold {
    fn state_locked(&self) -> TrayState {
        let mut out = TrayState {
            panes: self.panes.len(),
            jobs: self.jobs,
            ..TrayState::default()
        };
        for pane in self.panes.values() {
            if pane.attention {
                out.attention += 1;
            }
            if pane.working {
                out.working += 1;
            }
        }
        out
    }
}

/// Folds what the panes emit into the state the icon reads. Panes emit from
/// their own goroutines, so it is safe for concurrent use, and it never calls
/// back while holding the fold's lock.
pub struct Tracker {
    fold: Mutex<Fold>,
    /// Serialises reports: a callback must not publish from inside itself.
    paint: Mutex<()>,
}

impl Tracker {
    /// A pure accumulator when `changed` is `None`; otherwise every change is
    /// reported to it.
    pub fn new(changed: Option<Arc<dyn Fn(TrayState) + Send + Sync>>) -> Arc<Self> {
        Arc::new(Self {
            fold: Mutex::new(Fold {
                panes: BTreeMap::new(),
                jobs: 0,
                last: None,
                changed,
            }),
            paint: Mutex::new(()),
        })
    }

    /// Installs the callback after construction and reports the current fold
    /// to it at once: an icon that starts blank until the next event would be
    /// wrong for however long that takes.
    pub fn set_on_change(self: &Arc<Self>, changed: Arc<dyn Fn(TrayState) + Send + Sync>) {
        {
            let mut fold = self.fold.lock().unwrap_or_else(|e| e.into_inner());
            fold.changed = Some(changed);
        }
        self.report();
    }

    /// Wraps a pane's sink so its events reach the fold on the way through.
    pub fn watch(self: &Arc<Self>, pane: &str, inner: Arc<dyn Sink>) -> Arc<dyn Sink> {
        {
            let mut fold = self.fold.lock().unwrap_or_else(|e| e.into_inner());
            fold.panes.entry(pane.to_owned()).or_default();
        }
        self.publish();
        Arc::new(PaneSink {
            forwarder: AuditForwarder::new(inner),
            tracker: self.clone(),
            pane: pane.to_owned(),
        })
    }

    /// Forgets a closed pane: what it was doing stops counting immediately.
    pub fn drop_pane(&self, pane: &str) {
        {
            let mut fold = self.fold.lock().unwrap_or_else(|e| e.into_inner());
            fold.panes.remove(pane);
        }
        self.publish();
    }

    /// Records how many background jobs are still running. It is pulled on a
    /// timer rather than folded from the stream: a job announces itself in a
    /// sentence, and a fold that read those words would be the guess this
    /// codebase keeps retiring.
    pub fn set_jobs(&self, running: usize) {
        {
            let mut fold = self.fold.lock().unwrap_or_else(|e| e.into_inner());
            fold.jobs = running;
        }
        self.publish();
    }

    /// The current fold.
    pub fn state(&self) -> TrayState {
        let fold = self.fold.lock().unwrap_or_else(|e| e.into_inner());
        fold.state_locked()
    }

    /// Reports a change once, outside the fold's lock: a callback that paints
    /// an icon has no business running inside the fold every pane emits into.
    fn publish(&self) {
        let changed = {
            let mut fold = self.fold.lock().unwrap_or_else(|e| e.into_inner());
            let next = fold.state_locked();
            let changed = fold.last != Some(next);
            fold.last = Some(next);
            changed
        };
        if changed {
            self.report();
        }
    }

    /// Paints serialised, and always describes the fold as it stands now: two
    /// panes changing at once take their folds under the lock and report
    /// outside it, so a late loser cannot strand the icon on an old state.
    fn report(&self) {
        let Some(callback) = ({
            let fold = self.fold.lock().unwrap_or_else(|e| e.into_inner());
            fold.changed.clone()
        }) else {
            return;
        };
        let _paint = self.paint.lock().unwrap_or_else(|e| e.into_inner());
        let now = {
            let fold = self.fold.lock().unwrap_or_else(|e| e.into_inner());
            fold.state_locked()
        };
        callback(now);
    }

    fn observe(&self, pane: &str, event: &Event) {
        {
            let mut fold = self.fold.lock().unwrap_or_else(|e| e.into_inner());
            let pane_state = fold.panes.entry(pane.to_owned()).or_default();
            match event.kind.as_str() {
                TURN_STARTED => {
                    pane_state.working = true;
                    pane_state.attention = false;
                }
                TURN_DONE => {
                    pane_state.working = false;
                    pane_state.attention = false;
                }
                APPROVAL_REQUEST | ASK_REQUEST => pane_state.attention = true,
                answered if is_answered(answered) => pane_state.attention = false,
                _ => {}
            }
        }
        self.publish();
    }
}

/// The first thing the run produces after a question settles it: nothing on
/// the wire announces an answer, so the resolution reads off the next event.
fn is_answered(kind: &str) -> bool {
    matches!(kind, TOOL_DISPATCH | TOOL_RESULT | MESSAGE | TEXT)
}

struct PaneSink {
    forwarder: AuditForwarder,
    tracker: Arc<Tracker>,
    pane: String,
}

impl Sink for PaneSink {
    fn emit(&self, event: Event) {
        // Forward first: the fold is a side effect of the stream and must
        // never come between an event and the frontend rendering it.
        self.forwarder.inner.emit(event.clone());
        self.tracker.observe(&self.pane, &event);
    }

    fn record_turn_completion(&self) {
        self.forwarder.record_turn_completion();
    }

    fn record_memory_recall(&self, a: reasonix_serve::sink::MemoryRecallAudit) {
        self.forwarder.record_memory_recall(a);
    }

    fn record_delegation_audit(&self, a: reasonix_serve::sink::DelegationAudit) {
        self.forwarder.record_delegation_audit(a);
    }

    fn record_workspace_mutation(&self, m: reasonix_serve::sink::WorkspaceMutation) {
        self.forwarder.record_workspace_mutation(m);
    }

    fn record_run_budget(&self, s: reasonix_serve::sink::RunBudgetSample) {
        self.forwarder.record_run_budget(s);
    }

    fn capture_usage_scope(&self) -> Option<Arc<dyn std::any::Any + Send + Sync>> {
        self.forwarder.capture_usage_scope()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let base =
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../target/tmp/assembly-host");
        let dir = base.join(name);
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn an_off_tray_is_the_only_setting_that_hides_the_kernel() {
        for setting in ["auto", "on", "always", "", " Off "] {
            assert!(icon_live(setting), "{setting} keeps the icon live");
        }
        assert!(!icon_live("off"));
        assert!(!icon_live("OFF"));
    }

    #[test]
    fn the_answer_follows_the_user_file_as_it_is_now() {
        let dir = temp_dir("tray-setting");
        let path = dir.join("config.toml");
        // Absent: the documented default, which shows an icon.
        assert!(icon_live(&tray_setting(&path)));
        std::fs::write(&path, "[desktop]\ntray = \"off\"\n").unwrap();
        assert!(!icon_live(&tray_setting(&path)));
        std::fs::write(&path, "[desktop]\ntray = \"auto\"\n").unwrap();
        assert!(icon_live(&tray_setting(&path)));
    }

    #[test]
    fn a_file_that_does_not_parse_is_not_an_off_switch() {
        let dir = temp_dir("tray-corrupt");
        let path = dir.join("config.toml");
        std::fs::write(&path, "[desktop\ntray = broken\n").unwrap();
        assert!(icon_live(&tray_setting(&path)));
    }

    #[test]
    fn a_project_file_cannot_set_the_tray() {
        // The source is handed the user path alone; a workspace file beside it
        // is never one of the layers it reads.
        let dir = temp_dir("tray-project");
        let user = dir.join("config.toml");
        std::fs::write(&user, "[desktop]\ntray = \"off\"\n").unwrap();
        std::fs::write(dir.join("reasonix.toml"), "[desktop]\ntray = \"auto\"\n").unwrap();
        let source = tray_setting_source(user);
        assert!(!icon_live(&source()));
    }

    fn emit(sink: &Arc<dyn Sink>, kinds: &[&str]) {
        for kind in kinds {
            sink.emit(Event {
                kind: (*kind).to_owned(),
                ..Event::default()
            });
        }
    }

    fn discard() -> Arc<dyn Sink> {
        Arc::new(reasonix_serve::sink::Discard)
    }

    // Being needed outranks being busy: a window hidden while one pane waits
    // for an answer has to say "waiting", not "busy".
    #[test]
    fn attention_outranks_work_across_panes() {
        let tracker = Tracker::new(None);
        let first = tracker.watch("a", discard());
        let second = tracker.watch("b", discard());

        emit(&first, &[TURN_STARTED]);
        emit(&second, &[TURN_STARTED]);
        let state = tracker.state();
        assert_eq!(state.mood(), Mood::Working);
        assert_eq!(state.working, 2);
        assert_eq!(state.panes, 2);

        emit(&second, &[APPROVAL_REQUEST]);
        let state = tracker.state();
        assert_eq!(state.mood(), Mood::Attention);
        assert_eq!(state.attention, 1);
        assert_eq!(state.working, 2);
    }

    // The next thing the run produces after a blocked question is its
    // resolution; a turn blocked on approval produces nothing until answered.
    #[test]
    fn the_next_thing_the_run_does_clears_the_question() {
        let tracker = Tracker::new(None);
        let sink = tracker.watch("a", discard());
        emit(&sink, &[TURN_STARTED, APPROVAL_REQUEST]);
        assert_eq!(tracker.state().mood(), Mood::Attention);

        emit(&sink, &[TOOL_DISPATCH]);
        let state = tracker.state();
        assert_eq!(state.mood(), Mood::Working);
        assert_eq!(state.attention, 0);

        emit(&sink, &[TURN_DONE]);
        let state = tracker.state();
        assert_eq!(state.mood(), Mood::Idle);
        assert_eq!(state.working, 0);
    }

    // A pane that is gone stops counting at once: the icon speaks for what is
    // open now, and a closed pane's last state would otherwise sit in it.
    #[test]
    fn a_closed_pane_stops_counting() {
        let tracker = Tracker::new(None);
        let sink = tracker.watch("a", discard());
        emit(&sink, &[TURN_STARTED, APPROVAL_REQUEST]);
        tracker.drop_pane("a");
        assert_eq!(tracker.state(), TrayState::default());
    }

    // A window with no turn running is not idle if it left a dev server behind.
    #[test]
    fn background_jobs_count_as_work_left_behind() {
        let tracker = Tracker::new(None);
        tracker.watch("a", discard());
        tracker.set_jobs(2);
        let state = tracker.state();
        assert_eq!(state.jobs, 2);
        assert!(state.busy());
        // A background job is not something to interrupt for: mood stays idle.
        assert_eq!(state.mood(), Mood::Idle);
    }

    // The callback runs only on an actual change, outside the fold's lock, so
    // it may ask the tracker for its own state without deadlocking.
    #[test]
    fn changes_are_reported_once_and_outside_the_lock() {
        let seen: Arc<Mutex<Vec<TrayState>>> = Arc::new(Mutex::new(Vec::new()));
        let tracker = {
            let seen = seen.clone();
            Tracker::new(Some(Arc::new(move |state: TrayState| {
                seen.lock().unwrap_or_else(|e| e.into_inner()).push(state);
            })))
        };
        let sink = tracker.watch("a", discard());
        emit(&sink, &[TURN_STARTED, "reasoning", "reasoning", TURN_DONE]);

        let seen = seen.lock().unwrap_or_else(|e| e.into_inner());
        // Watch, TurnStarted, TurnDone. The reasoning deltas changed nothing.
        assert_eq!(seen.len(), 3);
    }

    #[test]
    fn concurrent_panes_fold_safely() {
        let tracker = Tracker::new(Some(Arc::new(|_: TrayState| {})));
        let mut handles = Vec::new();
        for n in 0..8 {
            let tracker = tracker.clone();
            handles.push(std::thread::spawn(move || {
                let sink = tracker.watch(&n.to_string(), discard());
                for _ in 0..50 {
                    emit(&sink, &[TURN_STARTED, TOOL_DISPATCH, TURN_DONE]);
                }
            }));
        }
        for handle in handles {
            handle.join().unwrap();
        }
        let state = tracker.state();
        assert_eq!(state.panes, 8);
        assert_eq!(state.working, 0);
        assert_eq!(state.attention, 0);
    }

    // Folds are taken under the lock and painted outside it, so two panes
    // changing at once can reach the callback in either order; the last paint
    // must still describe the current fold.
    #[test]
    fn the_last_paint_describes_the_current_fold() {
        for _ in 0..200 {
            let last: Arc<Mutex<TrayState>> = Arc::new(Mutex::new(TrayState::default()));
            let tracker = {
                let last = last.clone();
                Tracker::new(Some(Arc::new(move |state: TrayState| {
                    *last.lock().unwrap_or_else(|e| e.into_inner()) = state;
                })))
            };
            let a = tracker.watch("a", discard());
            let b = tracker.watch("b", discard());
            emit(&a, &[TURN_STARTED]);

            let a2 = a.clone();
            let b2 = b.clone();
            let h1 = std::thread::spawn(move || emit(&a2, &[TURN_DONE]));
            let h2 = std::thread::spawn(move || emit(&b2, &[TURN_STARTED]));
            h1.join().unwrap();
            h2.join().unwrap();

            let painted = *last.lock().unwrap_or_else(|e| e.into_inner());
            assert_eq!(painted, tracker.state());
        }
    }
}
