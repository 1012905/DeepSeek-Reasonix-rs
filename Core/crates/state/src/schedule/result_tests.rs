//! Ported from Go `internal/state/schedule/result_test.go`.

use chrono::Duration;

use super::support::{claimed_run, fixture};
use super::{
    clip_report, Error, MAX_REPORT_BYTES, MAX_RESULT_PENDING, MAX_RESULTS, Outcome, Pending,
    Policy, Posture, RunResult, RunState,
};

const MAX_PENDING_DETAIL: usize = 4 << 10;

#[test]
fn put_result_cleans_and_bounds_what_it_stores() {
    let f = fixture();
    let (_, run) = claimed_run(&f);
    let pending: Vec<Pending> = (0..MAX_RESULT_PENDING + 5)
        .map(|i| Pending {
            id: format!("p{i}"),
            kind: "ask".to_string(),
            source: "ask".to_string(),
            summary: "s\u{202e}".to_string(),
            detail: format!("d\0{}", "y".repeat(10 << 10)),
            ..Pending::default()
        })
        .collect();
    let in_ = RunResult {
        report: format!("a\0b\u{202e}c{}", "é".repeat(MAX_REPORT_BYTES)),
        pending,
        session_path: "p\u{1b}/".to_string(),
        posture: Posture {
            name: "observe".to_string(),
            remote_content: true,
            ..Posture::default()
        },
        ..RunResult::default()
    };
    f.store.put_result(&run.trigger_id, in_).unwrap();
    let got = f.store.get_result(&run.trigger_id).unwrap();
    assert!(
        !got.report.contains('\0') && !got.report.contains('\u{202e}'),
        "an invisible character survived"
    );
    assert!(got.report.len() <= MAX_REPORT_BYTES);
    assert!(got.report_truncated);
    assert!(
        !got.report.chars().any(|c| c == '\u{fffd}'),
        "the report was cut in the middle of a character"
    );
    assert_eq!(got.pending.len(), MAX_RESULT_PENDING);
    assert_eq!(got.pending_dropped, 5);
    let p = &got.pending[0];
    assert!(p.summary == "s" && !p.detail.contains('\0'));
    assert!(p.detail.len() <= MAX_PENDING_DETAIL);
    assert!(p.untrusted, "a parked detail is model-visible text");
    assert!(!got.posture.remote_content);
    assert_eq!(got.session_path, "");
    assert!(got.report_untrusted);
    assert_eq!(got.trigger_id, run.trigger_id);
}

#[test]
fn put_result_refuses_a_settled_or_unknown_run() {
    let f = fixture();
    let (_, run) = claimed_run(&f);
    assert!(matches!(
        f.store.put_result("sch_x/1", RunResult::default()),
        Err(Error::RunNotFound)
    ));
    f.store
        .finish(
            &Policy::default(),
            &run.trigger_id,
            Outcome {
                state: RunState::SUCCEEDED,
                observed: 1,
                clean: true,
            },
        )
        .unwrap();
    assert!(matches!(
        f.store.put_result(
            &run.trigger_id,
            RunResult {
                report: "late".to_string(),
                ..RunResult::default()
            }
        ),
        Err(Error::RunSettled)
    ));
    assert!(
        matches!(
            f.store.get_result(&run.trigger_id),
            Err(Error::ResultNotFound)
        ),
        "a refused result must not be stored"
    );
}

#[test]
fn results_are_a_ring() {
    let f = fixture();
    let (_, run) = claimed_run(&f);
    let rdir = f.dir.join("results");
    std::fs::create_dir_all(&rdir).unwrap();
    for i in 0..(MAX_RESULTS + 20) {
        std::fs::write(rdir.join(format!("{i:032}.json")), "{}").unwrap();
    }
    f.store
        .put_result(
            &run.trigger_id,
            RunResult {
                report: "new".to_string(),
                ..RunResult::default()
            },
        )
        .unwrap();
    let kept = std::fs::read_dir(&rdir).unwrap().count();
    assert_eq!(kept, MAX_RESULTS, "result files kept");
    f.store
        .get_result(&run.trigger_id)
        .expect("the newest result was pruned");
}

#[test]
fn run_lease_is_exclusive_and_dies_with_its_holder() {
    let f = fixture();
    let (_, run) = claimed_run(&f);
    assert!(!f.store.run_held(&run), "a fresh run reads as held");
    let held = f.store.hold_run(&run.trigger_id).unwrap();
    assert!(matches!(
        f.store.hold_run(&run.trigger_id),
        Err(Error::RunHeld)
    ));
    assert!(f.store.run_held(&run), "a held lease reads as free");
    drop(held);
    assert!(!f.store.run_held(&run), "a released lease reads as held");
}

#[test]
fn reap_dead_settles_only_runs_whose_lease_is_free() {
    let f = fixture();
    let (_, run) = claimed_run(&f);
    let held = f.store.hold_run(&run.trigger_id).unwrap();
    f.clock.advance(Duration::from_std(super::REAP_GRACE).unwrap() + Duration::minutes(1));
    assert!(
        f.store.reap_dead(&Policy::default()).unwrap().is_empty(),
        "a run with a live lease was reaped"
    );
    drop(held);
    let reaped = f.store.reap_dead(&Policy::default()).unwrap();
    assert_eq!(reaped.len(), 1);
    let (m, _) = f.store.snapshot().unwrap();
    let r = &m.runs[0];
    assert_eq!(r.state, RunState::INTERRUPTED);
    assert_eq!(r.charged, r.per_run_cap);
}

#[test]
fn start_admits_only_the_token_holder_once() {
    let f = fixture();
    let (_, run) = claimed_run(&f);
    assert!(
        matches!(
            f.store.start(&run.trigger_id, "x"),
            Err(Error::RunSettled)
        ),
        "a claimed run cannot start"
    );
    let token = f.store.mark_running(&run.trigger_id).unwrap();
    let raw = std::fs::read_to_string(f.dir.join("schedules.json")).unwrap();
    assert!(!raw.contains(&token), "the token itself is in the manifest");
    assert!(raw.contains("startHash"), "only its hash is stored");
    assert!(matches!(
        f.store.start(&run.trigger_id, "guess"),
        Err(Error::RunToken)
    ));
    f.store.start(&run.trigger_id, &token).unwrap();
    assert!(
        matches!(
            f.store.start(&run.trigger_id, &token),
            Err(Error::RunStarted)
        ),
        "a run starts once"
    );
}

#[test]
fn supervision_keeps_a_run_alive_across_the_executor_leaving() {
    let f = fixture();
    let (_, run) = claimed_run(&f);
    let held = f.store.hold_supervision(&run.trigger_id).unwrap();
    assert!(matches!(
        f.store.hold_supervision(&run.trigger_id),
        Err(Error::RunHeld)
    ));
    f.clock.advance(Duration::from_std(super::REAP_GRACE).unwrap() + Duration::minutes(1));
    assert!(
        f.store.reap_dead(&Policy::default()).unwrap().is_empty(),
        "a supervised run was reaped"
    );
    drop(held);
    assert_eq!(f.store.reap_dead(&Policy::default()).unwrap().len(), 1);
}

#[test]
fn session_path_must_lie_under_the_state_root() {
    let f = fixture();
    // Kept: a transcript in a sessions directory under the state root.
    let dir = f.state_root().join("projects").join("p").join("sessions");
    std::fs::create_dir_all(&dir).unwrap();
    let inside = dir.join("a.jsonl");
    let inside = inside.to_string_lossy().into_owned();
    assert_eq!(f.store.session_path_or_empty(&inside), inside);

    // Dropped: outside the root, beside the root, the root's own sessions-less
    // parent, a directory named sessions holding a non-transcript, and a relative path.
    let loose = f.state_root().join("loose.jsonl");
    std::fs::create_dir_all(loose.parent().unwrap()).unwrap();
    assert_eq!(f.store.session_path_or_empty(&loose.to_string_lossy()), "");
    let escaped = std::env::temp_dir().join("x.jsonl");
    assert_eq!(
        f.store.session_path_or_empty(&escaped.to_string_lossy()),
        ""
    );
    let not_transcript = dir.join("creds.json");
    assert_eq!(
        f.store.session_path_or_empty(&not_transcript.to_string_lossy()),
        ""
    );
    assert_eq!(f.store.session_path_or_empty("relative.jsonl"), "");
    assert_eq!(f.store.session_path_or_empty(""), "");

    let (_, run) = claimed_run(&f);
    f.store
        .put_result(
            &run.trigger_id,
            RunResult {
                report: "x".to_string(),
                session_path: inside.clone(),
                ..RunResult::default()
            },
        )
        .unwrap();
    let got = f.store.get_result(&run.trigger_id).unwrap();
    assert!(got.report_untrusted, "a report must be marked untrusted");
    assert_eq!(got.session_path, inside);
}

#[test]
fn clip_report_cuts_at_the_bound_and_says_so() {
    let short = "all done".to_string();
    let (text, cut) = clip_report(&short);
    assert_eq!(text, short);
    assert!(!cut);
    let long = "x".repeat(MAX_REPORT_BYTES + 10);
    let (text, cut) = clip_report(&long);
    assert!(cut);
    assert_eq!(text.len(), MAX_REPORT_BYTES);
    let wide = "é".repeat(MAX_REPORT_BYTES);
    let (text, cut) = clip_report(&wide);
    assert!(cut);
    assert_eq!(text.chars().count(), MAX_REPORT_BYTES / 2);
}
