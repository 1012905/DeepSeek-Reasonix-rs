//! Ported from Go `internal/session/control/schedules_test.go`, plus the byte
//! pins for the confirmation digest and the view key sets. Everything runs on
//! an injected clock inside `target/test-tmp`; nothing touches the user's real
//! state root, network, or model.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use chrono::{DateTime, TimeZone, Utc};

use reasonix_agent::schedule::{Facts, UserModels};
use reasonix_state::schedule::{
    Budget, CONFIRMED_BY_HUMAN, CreateRequest, Model, Outcome, Pending, Policy, Posture, RunResult,
    Store, Target, Trigger, TriggerKind,
};
use reasonix_state::workspacelist;

use super::board::{BoardFacts, ScheduleError, Schedules};
use super::confirm::{confirm_body, confirm_token};
use super::views::{ScheduleDraft, zero_time};

pub(super) type ClockHandle = Arc<Mutex<DateTime<Utc>>>;
pub(super) type ClockArc = Arc<dyn Fn() -> DateTime<Utc> + Send + Sync>;

fn fixed_clock(t0: DateTime<Utc>) -> (ClockHandle, ClockArc) {
    let handle: ClockHandle = Arc::new(Mutex::new(t0));
    let weak_holder = Arc::clone(&handle);
    let clock: ClockArc = Arc::new(move || *weak_holder.lock().unwrap());
    (handle, clock)
}

pub(super) fn t0() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 6, 1, 0, 0, 0).single().unwrap()
}

/// `\\?\` is a Win32 artifact, never part of a path a test compares.
#[cfg(windows)]
fn strip_verbatim(path: &Path) -> PathBuf {
    let text = path.to_string_lossy();
    if let Some(rest) = text.strip_prefix(r"\\?\") {
        return PathBuf::from(rest);
    }
    path.to_path_buf()
}

#[cfg(not(windows))]
fn strip_verbatim(path: &Path) -> PathBuf {
    path.to_path_buf()
}

fn test_dir(name: &str) -> PathBuf {
    let base = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../target/test-tmp/schedules")
        .join(name);
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(&base).expect("create the test-tmp base");
    let real = std::fs::canonicalize(&base).expect("canonicalize the test base");
    strip_verbatim(&real)
}

struct FakeHost {
    root: Mutex<String>,
    list_path: PathBuf,
    trust: Mutex<HashMap<String, String>>,
    trustable: bool,
}

impl BoardFacts for FakeHost {
    fn workspace_root(&self) -> String {
        self.root.lock().unwrap().clone()
    }

    fn workspace_list_path(&self) -> Option<PathBuf> {
        Some(self.list_path.clone())
    }

    fn is_folder_trusted(&self, path: &str) -> bool {
        self.trust.lock().unwrap().get(path).map(String::as_str) == Some("trusted")
    }

    fn workspace_trust(&self) -> String {
        let root = self.workspace_root();
        self.trust
            .lock()
            .unwrap()
            .get(&root)
            .cloned()
            .unwrap_or_default()
    }

    fn trustable_folder(&self, _path: &str) -> bool {
        self.trustable
    }
}

struct FakeModels;

impl UserModels for FakeModels {
    fn default_reference(&self, _workspace: &str) -> Result<String, String> {
        Ok("local/fake-model".to_string())
    }

    fn resolve_reference(
        &self,
        _workspace: &str,
        reference: &str,
    ) -> Result<Option<Model>, String> {
        if reference == "local/fake-model" {
            return Ok(Some(Model {
                provider: "local".to_string(),
                model: "fake-model".to_string(),
                effort: String::new(),
            }));
        }
        Ok(None)
    }
}

pub(super) struct Fixture {
    pub(super) board: Schedules,
    host: Arc<FakeHost>,
    pub(super) store_dir: PathBuf,
    now: ClockHandle,
    pub(super) clock: ClockArc,
    pub(super) ws: String,
    pub(super) policy: Policy,
}

impl Fixture {
    pub(super) fn new(name: &str, policy: Policy) -> Self {
        Self::with_root(name, policy, "")
    }

    /// `root` is Go's `Options.WorkspaceRoot`: the open project the board may
    /// offer for trust.
    fn with_root(name: &str, policy: Policy, root: &str) -> Self {
        let base = test_dir(name);
        let ws = base.join("project");
        std::fs::create_dir_all(&ws).unwrap();
        let state_root = base.join("state");
        std::fs::create_dir_all(&state_root).unwrap();
        let store_dir = state_root.join("schedules");
        let list_path = workspacelist::workspaces_file(&state_root);
        let ws_text = ws.to_string_lossy().into_owned();
        std::fs::write(
            &list_path,
            serde_json::json!({"paths": [ws_text], "launch": ""}).to_string(),
        )
        .unwrap();
        let mut trust = HashMap::new();
        trust.insert(ws_text.clone(), "trusted".to_string());
        let host = Arc::new(FakeHost {
            root: Mutex::new(root.to_string()),
            list_path,
            trust: Mutex::new(trust),
            trustable: true,
        });
        let (now, clock) = fixed_clock(t0());
        let store = Store::open_with_clock(&store_dir, Arc::clone(&clock)).unwrap();
        let board = Schedules::new(
            store,
            policy,
            Arc::clone(&host) as Arc<dyn BoardFacts>,
            Arc::new(FakeModels),
        )
        .with_clock(clock.clone());
        Self {
            board,
            host,
            store_dir,
            now,
            clock,
            ws: ws_text,
            policy,
        }
    }

    /// A second handle on the same on-disk store, as the tick side would have.
    pub(super) fn store(&self) -> Store {
        Store::open_with_clock(&self.store_dir, self.clock.clone()).unwrap()
    }

    pub(super) fn advance(&self, secs: i64) {
        let mut now = self.now.lock().unwrap();
        *now += chrono::Duration::seconds(secs);
    }

    pub(super) fn trust(&self, path: &str, answer: &str) {
        self.host
            .trust
            .lock()
            .unwrap()
            .insert(path.to_string(), answer.to_string());
    }

    /// The trust answer a run child is refused or admitted by (Go
    /// `scheduleRun.load`'s `scheduler.Match`).
    pub(super) fn trusted(&self) -> Box<dyn Fn(&str) -> bool + Send + Sync> {
        let host = Arc::clone(&self.host);
        Box::new(move |path| host.is_folder_trusted(path))
    }

    /// Rewrite the remembered-project list (Go `workspacelist.Update`).
    fn set_list(&self, paths: &[String]) {
        std::fs::write(
            &self.host.list_path,
            serde_json::json!({"paths": paths, "launch": ""}).to_string(),
        )
        .unwrap();
    }
}

pub(super) fn draft_in(ws: &str) -> ScheduleDraft {
    ScheduleDraft {
        label: "morning".to_string(),
        every_sec: 7200,
        at_unix: 0,
        workspace: ws.to_string(),
        prompt: "summarize the TODOs".to_string(),
        model: String::new(),
    }
}

fn err_code(err: &ScheduleError) -> &str {
    err.wire_code()
}

/// Go `TestAScheduleIsCreatedOnlyWithTheConfirmationOfItsOwnPreview`.
#[test]
fn a_schedule_is_created_only_with_the_confirmation_of_its_own_preview() {
    let fx = Fixture::new("confirm-roundtrip", Policy::default());
    let prev = fx.board.preview(&draft_in(&fx.ws)).expect("preview");
    assert!(!prev.confirm.is_empty());
    assert_eq!(prev.model, "local/fake-model");
    assert_eq!(prev.per_run_tokens, 250_000);
    assert_eq!(prev.per_day_max, 1_000_000);
    assert_eq!(prev.first_run_unix, t0().timestamp() + 7200);
    assert_eq!(prev.expires_at_unix, t0().timestamp() + 30 * 24 * 3600);

    for mutate in [
        (|d: &mut ScheduleDraft| d.prompt = "something else".to_string()) as fn(&mut ScheduleDraft),
        |d: &mut ScheduleDraft| d.every_sec = 3600,
        |d: &mut ScheduleDraft| d.label = "other".to_string(),
    ] {
        let mut d = draft_in(&fx.ws);
        mutate(&mut d);
        let err = fx.board.create(&d, &prev.confirm).unwrap_err();
        assert!(matches!(err, ScheduleError::ConfirmMismatch), "{err}");
        assert_eq!(err_code(&err), "schedule.digest_mismatch");
    }
    let err = fx.board.create(&draft_in(&fx.ws), "").unwrap_err();
    assert!(matches!(err, ScheduleError::ConfirmMismatch));
    assert_eq!(fx.board.board().unwrap().schedules.len(), 0);

    let sc = fx
        .board
        .create(&draft_in(&fx.ws), &prev.confirm)
        .expect("create");
    assert_eq!(sc.status, "active");
    assert_eq!(sc.every_sec, 7200);
    assert_eq!(sc.at_unix, 0);
    assert_eq!(sc.model, "local/fake-model");
    assert_eq!(sc.expires_at_unix, prev.expires_at_unix);
    let board = fx.board.board().unwrap();
    assert_eq!(board.schedules.len(), 1);
    assert_eq!(board.policy.min_interval_minutes, 60);
    assert_eq!(board.policy.max_schedules, 8);
    assert_eq!(board.current, None);
}

/// Go `TestSchedulesAreRefusedWithTypedReasons`.
#[test]
fn schedules_are_refused_with_typed_reasons() {
    let fx = Fixture::new("typed-refusals", Policy::default());
    let mut d = draft_in(&fx.ws);
    d.every_sec = 60;
    let prev = fx.board.preview(&d).expect("the floor binds at create");
    let err = fx.board.create(&d, &prev.confirm).unwrap_err();
    assert!(matches!(
        err,
        ScheduleError::Store(reasonix_state::schedule::Error::IntervalBelowFloor { .. })
    ));
    assert_eq!(err_code(&err), "schedule.interval_too_short");

    let cases: Vec<(&str, ScheduleError, ScheduleDraft)> = {
        let mut out = Vec::new();
        for (name, draft) in [
            (
                "no trigger",
                ScheduleDraft {
                    workspace: fx.ws.clone(),
                    prompt: "x".into(),
                    ..ScheduleDraft::default()
                },
            ),
            (
                "both",
                ScheduleDraft {
                    every_sec: 7200,
                    at_unix: 4102444800,
                    workspace: fx.ws.clone(),
                    prompt: "x".into(),
                    ..ScheduleDraft::default()
                },
            ),
            ("no folder", draft_in(&(fx.ws.clone() + "/nope"))),
            (
                "unknown model",
                ScheduleDraft {
                    model: "nobody/none".into(),
                    ..draft_in(&fx.ws)
                },
            ),
        ] {
            let err = match fx.board.preview(&draft) {
                Ok(_) => panic!("{name}: accepted"),
                Err(err) => err,
            };
            out.push((name, err, draft));
        }
        out
    };
    let want = [
        "schedule.bad_trigger",
        "schedule.bad_trigger",
        "schedule.workspace_unknown",
        "schedule.model_unconfigured",
    ];
    for ((name, err, draft), code) in cases.iter().zip(want) {
        assert_eq!(err_code(err), code, "{name}");
        // The create refuses with the same identity, before anything is written.
        let create_err = fx.board.create(draft, "anything").unwrap_err();
        assert_eq!(err_code(&create_err), code, "{name}");
    }
    assert!(fx.board.board().unwrap().schedules.is_empty());
}

/// Go `TestSchedulesCanBePausedResumedRenewedAndDeleted`.
#[test]
fn schedules_can_be_paused_resumed_renewed_and_deleted() {
    let fx = Fixture::new("lifecycle", Policy::default());
    let prev = fx.board.preview(&draft_in(&fx.ws)).unwrap();
    let sc = fx.board.create(&draft_in(&fx.ws), &prev.confirm).unwrap();
    let status = || -> String {
        let b = fx.board.board().unwrap();
        b.schedules
            .first()
            .map(|s| s.status.clone())
            .unwrap_or("gone".into())
    };
    fx.board.pause(&sc.id).unwrap();
    assert_eq!(status(), "paused");
    let board = fx.board.board().unwrap();
    assert_eq!(board.schedules[0].paused_reason, "user");
    fx.board.resume(&sc.id).unwrap();
    assert_eq!(status(), "active");
    let expires_before = fx.board.board().unwrap().schedules[0].expires_at_unix;
    fx.advance(3600);
    fx.board.renew(&sc.id).unwrap();
    assert_eq!(
        fx.board.board().unwrap().schedules[0].expires_at_unix,
        expires_before + 3600
    );
    fx.board.set_paused_all(true).unwrap();
    assert!(fx.board.board().unwrap().paused_all);
    fx.board.delete(&sc.id).unwrap();
    assert_eq!(status(), "gone");
    let err = fx.board.pause("sch_missing").unwrap_err();
    assert_eq!(err_code(&err), "schedule.not_found");
}

/// Go `TestAResultThatWasNeverRecordedIsATypedNotFound`.
#[test]
fn a_result_that_was_never_recorded_is_a_typed_not_found() {
    let fx = Fixture::new("result-missing", Policy::default());
    let err = fx.board.result("sch_x/1").unwrap_err();
    assert_eq!(err_code(&err), "schedule.not_found");
    assert!(matches!(
        err,
        ScheduleError::Store(reasonix_state::schedule::Error::ResultNotFound)
    ));
}

/// Go `TestAScheduleOnlyEverReadsATrustedProjectAndTheBoardListsThem`.
#[test]
fn a_schedule_only_ever_reads_a_trusted_project_and_the_board_lists_them() {
    let fx = Fixture::new("trusted-folders", Policy::default());
    let board = fx.board.board().unwrap();
    assert_eq!(board.folders.len(), 1);
    assert_eq!(board.folders[0].path, fx.ws);
    assert_eq!(
        board.folders[0].name,
        Path::new(&fx.ws).file_name().unwrap().to_string_lossy()
    );

    let base = Path::new(&fx.ws).parent().unwrap();
    let untrusted = base.join("untrusted");
    std::fs::create_dir_all(&untrusted).unwrap();
    let untrusted = untrusted.to_string_lossy().into_owned();
    let missing = format!("{}/gone", fx.ws);
    let through_parent = format!("{}/..", fx.ws);
    for folder in [
        untrusted.as_str(),
        base.to_str().unwrap(),
        through_parent.as_str(),
        ".",
        missing.as_str(),
    ] {
        let err = fx.board.preview(&draft_in(folder)).unwrap_err();
        assert!(
            matches!(
                err,
                ScheduleError::Draft(reasonix_agent::schedule::DraftError::FolderUnknown)
            ),
            "{folder}: {err}"
        );
        assert_eq!(err_code(&err), "schedule.workspace_unknown");
        let err = fx.board.create(&draft_in(folder), "anything").unwrap_err();
        assert_eq!(err_code(&err), "schedule.workspace_unknown");
    }
    assert!(fx.board.board().unwrap().schedules.is_empty());

    let declined = base.join("declined");
    std::fs::create_dir_all(&declined).unwrap();
    let declined = declined.to_string_lossy().into_owned();
    fx.set_list(&[fx.ws.clone(), declined.clone()]);
    fx.trust(&declined, "declined");
    assert!(
        !fx.board
            .board()
            .unwrap()
            .folders
            .iter()
            .any(|f| f.path == declined)
    );
    let err = fx.board.preview(&draft_in(&declined)).unwrap_err();
    assert_eq!(err_code(&err), "schedule.workspace_unknown");
}

/// Go `TestTheBoardOffersTheOpenProjectForTrustUntilItIsTrusted`.
#[test]
fn the_board_offers_the_open_project_for_trust_until_it_is_trusted() {
    let base = test_dir("open-project");
    let open = base.join("open");
    std::fs::create_dir_all(&open).unwrap();
    let open = open.to_string_lossy().into_owned();
    let fx = Fixture::with_root("open-project-host", Policy::default(), &open);
    // Re-point the fixture's host at the freshly-open project.
    *fx.host.root.lock().unwrap() = open.clone();
    let board = fx.board.board().unwrap();
    let current = board.current.clone().expect("the open project is offered");
    assert_eq!(current.path, open);
    assert_eq!(current.trust, "");
    assert!(current.trustable);

    fx.trust(&open, "trusted");
    let board = fx.board.board().unwrap();
    assert_eq!(board.current, None);
    assert!(board.folders.iter().any(|f| f.path == open));
}

fn roomy_policy() -> Policy {
    Policy {
        per_run_tokens: 1_000,
        max_runs_per_schedule_day: 40,
        max_runs_global_day: 40,
        global_tokens_day: 1_000_000,
        global_tokens_week: 10_000_000,
        lifetime_tokens: 100_000,
        ..Policy::default()
    }
}

/// Go's cap-to-last-20, newest first (the `slices.Backward` loop).
#[test]
fn the_board_shows_the_twenty_newest_runs_first() {
    let fx = Fixture::new("run-order", roomy_policy());
    let draft = ScheduleDraft {
        label: "hourly".to_string(),
        every_sec: 3600,
        workspace: fx.ws.clone(),
        prompt: "tick".to_string(),
        ..ScheduleDraft::default()
    };
    let prev = fx.board.preview(&draft).unwrap();
    let sc = fx.board.create(&draft, &prev.confirm).unwrap();
    let store = fx.store();
    let anchor = t0().timestamp();
    for i in 1..=25i64 {
        fx.advance(3600);
        let slot = DateTime::from_timestamp(anchor + i * 3600, 0).unwrap();
        let run = store
            .claim(&roomy_policy(), &sc.id, slot)
            .unwrap_or_else(|e| panic!("claim {i}: {e}"));
        // A claimed run blocks the next slot until it settles (Go `ErrConcurrency`),
        // so 24 settle and the newest stays in flight.
        if i < 25 {
            store
                .finish(
                    &roomy_policy(),
                    &run.trigger_id,
                    Outcome {
                        state: reasonix_state::schedule::RunState::SUCCEEDED.clone(),
                        observed: 500,
                        clean: true,
                    },
                )
                .expect("finish");
        }
    }
    let board = fx.board.board().unwrap();
    assert_eq!(board.runs.len(), 20);
    assert_eq!(board.runs[0].slot_unix, anchor + 25 * 3600);
    for pair in board.runs.windows(2) {
        assert!(pair[0].slot_unix > pair[1].slot_unix);
    }
    let run = &board.runs[0];
    assert_eq!(run.schedule_id, sc.id);
    assert_eq!(run.trigger_id, format!("{}/{}", sc.id, anchor + 25 * 3600));
    assert_eq!(run.state, "claimed");
    assert_eq!(run.charged_tokens, 1_000);
    assert_eq!(run.ended_unix, 0);
    assert_eq!(run.skip_reason, "");
    assert_eq!(board.runs[1].state, "succeeded");
    assert!(board.runs[1].ended_unix > 0);
    let mut run_keys: Vec<String> = serde_json::to_value(run)
        .unwrap()
        .as_object()
        .unwrap()
        .keys()
        .cloned()
        .collect();
    run_keys.sort();
    assert_eq!(
        run_keys,
        [
            "chargedTokens",
            "scheduleId",
            "slotUnix",
            "state",
            "triggerId"
        ]
    );
}

/// Go's `ScheduleResult` view shapes, from a run the store actually holds.
#[test]
fn the_result_view_projects_what_a_run_left() {
    let fx = Fixture::new("result-shape", roomy_policy());
    let draft = ScheduleDraft {
        label: "hourly".to_string(),
        every_sec: 3600,
        workspace: fx.ws.clone(),
        prompt: "tick".to_string(),
        ..ScheduleDraft::default()
    };
    let prev = fx.board.preview(&draft).unwrap();
    let sc = fx.board.create(&draft, &prev.confirm).unwrap();
    let store = fx.store();
    fx.advance(3600);
    let slot = t0() + chrono::Duration::seconds(3600);
    let run = store.claim(&roomy_policy(), &sc.id, slot).unwrap();
    store
        .put_result(
            &run.trigger_id,
            RunResult {
                trigger_id: "stale".to_string(),
                report: "two TODOs remain".to_string(),
                pending: vec![Pending {
                    id: "p1".to_string(),
                    kind: "approval".to_string(),
                    summary: "allow deleting the cache".to_string(),
                    detail: "the cache is 4 GB".to_string(),
                    ..Pending::default()
                }],
                posture: Posture {
                    name: "scheduled".to_string(),
                    enforcement: "landlock".to_string(),
                    ..Posture::default()
                },
                ..RunResult::default()
            },
        )
        .unwrap();
    let view = fx.board.result(&run.trigger_id).unwrap();
    assert_eq!(view.trigger_id, run.trigger_id);
    assert_eq!(view.report, "two TODOs remain");
    assert!(!view.report_truncated);
    assert_eq!(view.pending.len(), 1);
    assert_eq!(view.pending[0].kind, "approval");
    assert_eq!(view.pending[0].summary, "allow deleting the cache");
    assert_eq!(view.pending_dropped, 0);
    assert_eq!(view.enforcement, "landlock");
    assert_eq!(view.recorded_unix, t0().timestamp() + 3600);
}

fn fixture_row(
    label: &str,
    trigger: Trigger,
    prompt: &str,
    model: &Model,
    budget: &Budget,
    per_day_max: i64,
) -> (CreateRequest, Facts) {
    let req = CreateRequest {
        label: label.to_string(),
        trigger: trigger.clone(),
        target: Target {
            workspace: "/srv/projects/fixture".to_string(),
        },
        prompt: prompt.to_string(),
        model: model.clone(),
        budget: Some(budget.clone()),
        confirmed_by: CONFIRMED_BY_HUMAN.to_string(),
        ..CreateRequest::default()
    };
    let facts = Facts {
        trigger: trigger.clone(),
        first_run: t0(),
        folder: "/srv/projects/fixture".to_string(),
        model: model.clone(),
        prompt: prompt.to_string(),
        budget: budget.clone(),
        per_day_max,
        lifetime: 3_000_000,
        expires_at: t0() + chrono::Duration::days(30),
    };
    (req, facts)
}

/// The digest is byte-pinned against Go's `confirmToken` output. Rows 0-2 come
/// from a live Go run of `internal/session/control`'s anonymous struct.
#[test]
fn the_confirm_digest_is_byte_pinned_to_go() {
    let every = || Trigger {
        kind: TriggerKind::EVERY,
        at: zero_time(),
        every_sec: 7200,
        anchor: zero_time(),
    };
    let default_budget = Budget {
        per_run_tokens: 250_000,
        per_run_wall_sec: 900,
        per_run_steps: 40,
        max_runs_per_day: 4,
        lifetime_tokens: 3_000_000,
    };
    let plain_model = Model {
        provider: "local".to_string(),
        model: "fake-model".to_string(),
        effort: String::new(),
    };

    let (req, facts) = fixture_row(
        "morning",
        every(),
        "summarize the <TODOs> & notes",
        &plain_model,
        &default_budget,
        1_000_000,
    );
    assert_eq!(
        confirm_body(&req, &facts, 30),
        r#"{"Label":"morning","Trigger":{"kind":"every","everySec":7200},"Folder":"/srv/projects/fixture","Model":{"provider":"local","model":"fake-model"},"Prompt":"summarize the \u003cTODOs\u003e \u0026 notes","Budget":{"perRunTokens":250000,"perRunWallSec":900,"perRunSteps":40,"maxRunsPerDay":4,"lifetimeTokens":3000000},"PerDayMax":1000000,"Expiry":30}"#
    );
    assert_eq!(
        confirm_token(&req, &facts, 30),
        "3b58e2db26e009e608eb240a223da97fc1f2bbddf13815bb9a049704d99987c6"
    );

    let at_trigger = Trigger {
        kind: TriggerKind::AT,
        at: chrono::DateTime::parse_from_rfc3339("2026-01-01T00:00:00Z")
            .unwrap()
            .with_timezone(&Utc),
        every_sec: 0,
        anchor: zero_time(),
    };
    let (req, facts) = fixture_row(
        "one shot",
        at_trigger,
        "x",
        &plain_model,
        &default_budget,
        1_000_000,
    );
    assert_eq!(
        confirm_body(&req, &facts, 30),
        r#"{"Label":"one shot","Trigger":{"kind":"at","at":"2026-01-01T00:00:00Z"},"Folder":"/srv/projects/fixture","Model":{"provider":"local","model":"fake-model"},"Prompt":"x","Budget":{"perRunTokens":250000,"perRunWallSec":900,"perRunSteps":40,"maxRunsPerDay":4,"lifetimeTokens":3000000},"PerDayMax":1000000,"Expiry":30}"#
    );
    assert_eq!(
        confirm_token(&req, &facts, 30),
        "7718242fc1594b2d15bb31e245f59ea7211a14b24eb7cb199ccacfba5b2defed"
    );

    let (req, facts) = fixture_row(
        "",
        Trigger {
            kind: TriggerKind::EVERY,
            at: zero_time(),
            every_sec: 86400,
            anchor: zero_time(),
        },
        "",
        &Model {
            provider: "p".to_string(),
            model: "m".to_string(),
            effort: "high".to_string(),
        },
        &Budget {
            per_run_tokens: 1,
            per_run_wall_sec: 2,
            per_run_steps: 3,
            max_runs_per_day: 4,
            lifetime_tokens: 5,
        },
        6,
    );
    assert_eq!(
        confirm_body(&req, &facts, 7),
        r#"{"Label":"","Trigger":{"kind":"every","everySec":86400},"Folder":"/srv/projects/fixture","Model":{"provider":"p","model":"m","effort":"high"},"Prompt":"","Budget":{"perRunTokens":1,"perRunWallSec":2,"perRunSteps":3,"maxRunsPerDay":4,"lifetimeTokens":5},"PerDayMax":6,"Expiry":7}"#
    );
    assert_eq!(
        confirm_token(&req, &facts, 7),
        "1f9418f07f269dc66dcaa478d226d1bbe086948ff5c3a6de3a71253ddced6483"
    );
}

/// Every view's JSON keys are the Go tags, both the camelCase spelling and the
/// omitempty set (a frontend reads these names and no other). The key sets are
/// read from `schedules.go` and `port/schedule.ts`, never from the Rust names.
#[test]
fn the_views_carry_the_go_json_keys() {
    let fx = Fixture::new("view-keys", Policy::default());
    let prev = fx.board.preview(&draft_in(&fx.ws)).unwrap();
    let mut preview_keys: Vec<String> = serde_json::to_value(&prev)
        .unwrap()
        .as_object()
        .unwrap()
        .keys()
        .cloned()
        .collect();
    preview_keys.sort();
    assert_eq!(
        preview_keys,
        [
            "confirm",
            "expiresAtUnix",
            "firstRunUnix",
            "lifetimeTokens",
            "model",
            "perDayMax",
            "perRunSteps",
            "perRunTokens",
            "perRunWallSec",
            "prompt",
            "workspace"
        ]
    );

    let sc = fx.board.create(&draft_in(&fx.ws), &prev.confirm).unwrap();
    let mut view_keys: Vec<String> = serde_json::to_value(&sc)
        .unwrap()
        .as_object()
        .unwrap()
        .keys()
        .cloned()
        .collect();
    view_keys.sort();
    assert_eq!(
        view_keys,
        [
            "everySec",
            "expiresAtUnix",
            "id",
            "label",
            "lifetimeTokens",
            "model",
            "perRunTokens",
            "prompt",
            "spentLifetimeTokens",
            "status",
            "workspace"
        ]
    );

    let board = fx.board.board().unwrap();
    let mut board_keys: Vec<String> = serde_json::to_value(&board)
        .unwrap()
        .as_object()
        .unwrap()
        .keys()
        .cloned()
        .collect();
    board_keys.sort();
    assert_eq!(
        board_keys,
        ["folders", "pausedAll", "policy", "runs", "schedules"]
    );

    let mut policy_keys: Vec<String> = serde_json::to_value(board.policy.clone())
        .unwrap()
        .as_object()
        .unwrap()
        .keys()
        .cloned()
        .collect();
    policy_keys.sort();
    assert_eq!(
        policy_keys,
        [
            "expiryDays",
            "globalTokensDay",
            "maxSchedules",
            "minIntervalMinutes"
        ]
    );

    // The draft's incoming keys: what a frontend sends must parse here.
    let wire: serde_json::Value = serde_json::from_str(
        r#"{"label":"x","everySec":7200,"workspace":"/w","prompt":"p","model":"a/b","atUnix":9}"#,
    )
    .unwrap();
    let parsed: ScheduleDraft = serde_json::from_value(wire).unwrap();
    assert_eq!(parsed.at_unix, 9);
    assert_eq!(parsed.every_sec, 7200);
    assert_eq!(parsed.model, "a/b");
}
