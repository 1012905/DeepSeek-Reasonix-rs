//! Shared fixtures: a controllable clock over a disposable store directory.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use chrono::{DateTime, Duration, TimeZone, Utc};

use super::{CreateRequest, Grant, Model, Policy, Schedule, Store, Target, Trigger, TriggerKind};

/// Go `helpers_test.go` `epoch`.
pub(super) fn epoch() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 10, 1, 0, 0, 0)
        .single()
        .expect("the fixture epoch is representable")
}

/// Go `helpers_test.go` `fakeClock`: the store's only source of time, so a test
/// watches a run age past the reap grace without waiting for it.
pub(super) struct Clock {
    at: Arc<Mutex<DateTime<Utc>>>,
}

impl Clock {
    fn new(at: DateTime<Utc>) -> Self {
        Self {
            at: Arc::new(Mutex::new(at)),
        }
    }

    pub(super) fn now(&self) -> DateTime<Utc> {
        *self.at.lock().unwrap()
    }

    pub(super) fn advance(&self, by: Duration) {
        *self.at.lock().unwrap() += by;
    }

    pub(super) fn handle(&self) -> Arc<dyn Fn() -> DateTime<Utc> + Send + Sync> {
        let at = self.at.clone();
        Arc::new(move || *at.lock().unwrap())
    }
}

/// Go `helpers_test.go` `newTestStore`.
pub(super) fn fixture() -> Fixture {
    Fixture::new()
}

/// One store, its clock, and the temporary state root holding it. The store
/// directory is a child of that root because a result's session path is judged
/// against the root, exactly as the state layout places `schedules` beside
/// `projects`.
pub(super) struct Fixture {
    pub(super) dir: PathBuf,
    pub(super) clock: Clock,
    pub(super) store: Store,
    _root: tempfile::TempDir,
}

impl Fixture {
    pub(super) fn new() -> Self {
        let root = tempfile::TempDir::new().expect("a disposable state root");
        let dir = root.path().join("schedules");
        let clock = Clock::new(epoch());
        let store = Store::open_with_clock(&dir, clock.handle()).expect("open the store");
        Self {
            dir,
            clock,
            store,
            _root: root,
        }
    }

    /// Go `reopen`: a second view of the same files, as a restart is.
    pub(super) fn reopen(&self) -> Store {
        Store::open_with_clock(&self.dir, self.clock.handle()).expect("reopen the store")
    }

    /// The state root the store directory sits in.
    pub(super) fn state_root(&self) -> &Path {
        self.dir.parent().expect("a store directory has a parent")
    }
}

/// Go `helpers_test.go` `everyReq`: a valid hourly schedule prompt. The
/// workspace is derived rather than literal so no path spelling is per-OS.
pub(super) fn every_req() -> CreateRequest {
    CreateRequest {
        trigger: Trigger {
            kind: TriggerKind::EVERY,
            every_sec: 3600,
            ..Trigger::default()
        },
        target: Target {
            workspace: workspace(),
        },
        prompt: "summarize open TODOs".to_string(),
        model: Model {
            provider: "deepseek".to_string(),
            model: "deepseek-chat".to_string(),
            ..Model::default()
        },
        grant: Grant {
            tools: vec!["read_file".to_string(), "grep".to_string()],
            ..Grant::default()
        },
        confirmed_by: super::CONFIRMED_BY_HUMAN.to_string(),
        tool_ceiling: vec![
            "read_file".to_string(),
            "grep".to_string(),
            "glob".to_string(),
        ],
        ..CreateRequest::default()
    }
}

pub(super) fn workspace() -> String {
    std::env::temp_dir()
        .join("reasonix-schedule-work")
        .join("repo")
        .to_string_lossy()
        .into_owned()
}

pub(super) fn at_req(offset: Duration) -> CreateRequest {
    CreateRequest {
        trigger: Trigger {
            kind: TriggerKind::AT,
            at: epoch() + offset,
            ..Trigger::default()
        },
        ..every_req()
    }
}

pub(super) fn must_create(f: &Fixture, p: &Policy, req: CreateRequest) -> Schedule {
    f.store
        .create(p, req)
        .expect("the fixture request is a valid schedule")
}

/// Go `helpers_test.go` `slotN`: the n-th slot of an interval trigger.
pub(super) fn slot_n(sc: &Schedule, n: i64) -> DateTime<Utc> {
    sc.trigger.anchor + Duration::seconds(n * sc.trigger.every_sec)
}

/// A policy generous enough that only the behaviour under test refuses.
pub(super) fn roomy_policy() -> Policy {
    Policy {
        global_tokens_day: 100_000_000,
        global_tokens_week: 100_000_000,
        max_runs_global_day: 100,
        max_runs_per_schedule_day: 100,
        ..Policy::default()
    }
}

/// One claimed run: the fixture Go `result_test.go` `claimedRun` returns.
pub(super) fn claimed_run(f: &Fixture) -> (Schedule, super::Run) {
    let p = Policy::default();
    let sc = must_create(f, &p, every_req());
    f.clock.advance(Duration::seconds(sc.trigger.every_sec + 1));
    let run = f
        .store
        .claim(&p, &sc.id, slot_n(&sc, 1))
        .expect("the first slot claims");
    (sc, run)
}
