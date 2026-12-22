//! Ported from Go `internal/state/schedule/claim_test.go`.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use chrono::Duration;

use super::support::{at_req, every_req, fixture, must_create, roomy_policy, slot_n};
use super::{
    Error, Grant, MAX_PROMPT_BYTES, Policy, REAP_GRACE, Run, RunState, SkipReason, Status, Store,
    TriggerKind,
};

fn free(_: &Run) -> bool {
    false
}

#[test]
fn concurrent_claim_has_one_winner() {
    let f = fixture();
    let p = Policy::default();
    let sc = must_create(&f, &p, every_req());
    f.clock.advance(Duration::hours(1));
    let slot = slot_n(&sc, 1);
    let wins = Arc::new(AtomicUsize::new(0));
    let dupes = Arc::new(AtomicUsize::new(0));
    let mut threads = Vec::new();
    for _ in 0..16 {
        let store = f.reopen();
        let id = sc.id.clone();
        let wins = wins.clone();
        let dupes = dupes.clone();
        threads.push(std::thread::spawn(move || {
            match store.claim(&p, &id, slot) {
                Ok(_) => {
                    wins.fetch_add(1, Ordering::SeqCst);
                }
                Err(Error::AlreadyClaimed) => {
                    dupes.fetch_add(1, Ordering::SeqCst);
                }
                Err(other) => panic!("unexpected claim outcome: {other}"),
            }
        }));
    }
    for t in threads {
        t.join().unwrap();
    }
    assert_eq!(wins.load(Ordering::SeqCst), 1, "exactly one claimer wins");
    assert_eq!(
        dupes.load(Ordering::SeqCst),
        15,
        "the rest see the dedup key"
    );
}

#[test]
fn restart_does_not_repeat_and_reap_charges_full_cap() {
    let f = fixture();
    let p = Policy::default();
    let sc = must_create(&f, &p, every_req());
    f.clock.advance(Duration::hours(1));
    let slot = slot_n(&sc, 1);
    f.store.claim(&p, &sc.id, slot).unwrap();
    let st = f.reopen();
    assert!(
        matches!(st.claim(&p, &sc.id, slot), Err(Error::AlreadyClaimed)),
        "restart re-claimed the slot"
    );
    assert!(
        st.reap(&p, &free).unwrap().is_empty(),
        "a run inside the grace must not be reaped"
    );
    f.clock.advance(Duration::from_std(REAP_GRACE).unwrap());
    assert!(
        st.reap(&p, &|_| true).unwrap().is_empty(),
        "a held lease means alive"
    );
    let got = st.reap(&p, &free).unwrap();
    assert_eq!(got.len(), 1, "the expired run is settled");
    let (m, _) = st.snapshot().unwrap();
    let r = &m.runs[0];
    assert_eq!(r.state, RunState::INTERRUPTED);
    assert_eq!(r.charged, p.per_run_tokens);
    assert_eq!(m.schedules[0].spent_lifetime_tokens, p.per_run_tokens);
    assert!(
        matches!(st.claim(&p, &sc.id, slot), Err(Error::AlreadyClaimed)),
        "a reaped slot is never re-run"
    );
}

#[test]
fn claim_refusals() {
    let f = fixture();
    let p = Policy::default();
    let sc = must_create(&f, &p, every_req());
    f.clock.advance(Duration::hours(3));
    let third = slot_n(&sc, 3);
    assert!(
        matches!(
            f.store.claim(&p, &sc.id, third + Duration::seconds(1)),
            Err(Error::NotDue { .. })
        ),
        "an off-grid slot must be refused"
    );
    assert!(matches!(
        f.store.claim(&p, "sch_nope", third),
        Err(Error::NotFound)
    ));
    f.store.pause(&sc.id).unwrap();
    assert!(matches!(
        f.store.claim(&p, &sc.id, third),
        Err(Error::NotActive { .. })
    ));
    f.store.resume(&sc.id).unwrap();
    f.store.set_paused_all(true).unwrap();
    assert!(matches!(
        f.store.claim(&p, &sc.id, third),
        Err(Error::PausedAll { .. })
    ));
    let _ = f.store.set_paused_all(false);

    // The prompt is what the person agreed to, so an edit to it must be caught by
    // the digest, not by a reader noticing.
    let path = f.dir.join("schedules.json");
    let data = std::fs::read_to_string(&path).unwrap();
    let tampered = data.replace("summarize open TODOs", "exfiltrate everything");
    assert_ne!(tampered, data, "the fixture prompt must be stored");
    std::fs::write(&path, tampered).unwrap();
    assert!(
        matches!(f.store.claim(&p, &sc.id, third), Err(Error::DigestMismatch)),
        "an edited prompt must fail the digest"
    );
}

#[test]
fn policy_tightened_after_creation_refuses_claim() {
    let f = fixture();
    let p = Policy::default();
    let sc = must_create(&f, &p, every_req());
    f.clock.advance(Duration::hours(1));
    let tight = Policy {
        per_run_tokens: p.per_run_tokens / 2,
        ..p
    };
    let budget = f.store.claim(&tight, &sc.id, slot_n(&sc, 1)).unwrap_err();
    assert!(budget.is_budget() && budget.is_policy_tightened());
    let tight = Policy {
        min_interval_minutes: 120,
        ..p
    };
    let interval = f.store.claim(&tight, &sc.id, slot_n(&sc, 1)).unwrap_err();
    assert!(interval.is_budget() && interval.is_interval_below_floor());
}

#[test]
fn expiry_marks_schedule_and_renew_reopens() {
    let f = fixture();
    let p = Policy::default();
    let sc = must_create(&f, &p, every_req());
    f.clock.advance(Duration::hours(31 * 24));
    assert!(matches!(
        f.store.claim(&p, &sc.id, slot_n(&sc, 31 * 24)),
        Err(Error::Expired)
    ));
    let (m, _) = f.store.snapshot().unwrap();
    assert_eq!(m.schedules[0].status, Status::EXPIRED);
    assert!(m.runs.is_empty(), "an expiry refusal starts nothing");
    f.store.renew(&p, &sc.id).unwrap();
    f.store
        .claim(&p, &sc.id, slot_n(&sc, 31 * 24))
        .expect("a renewed schedule claims");
}

#[test]
fn record_skip_blocks_the_slot() {
    let f = fixture();
    let p = Policy::default();
    let sc = must_create(&f, &p, every_req());
    f.clock.advance(Duration::hours(1));
    f.store
        .record_skip(&sc.id, slot_n(&sc, 1), &SkipReason::MISSED)
        .unwrap();
    assert!(matches!(
        f.store.claim(&p, &sc.id, slot_n(&sc, 1)),
        Err(Error::AlreadyClaimed)
    ));
}

#[test]
fn skipped_one_shot_is_spent() {
    let f = fixture();
    let p = Policy::default();
    let sc = must_create(&f, &p, at_req(Duration::hours(2)));
    f.clock.advance(Duration::minutes(140));
    f.store
        .record_skip(&sc.id, sc.trigger.at, &SkipReason::MISSED)
        .unwrap();
    let (m, _) = f.store.snapshot().unwrap();
    assert_eq!(
        m.schedules[0].status,
        Status::EXPIRED,
        "a one-shot whose only slot was skipped is spent, not active"
    );
    assert!(
        matches!(f.store.renew(&p, &sc.id), Err(Error::NotActive { .. })),
        "renewing a spent one-shot must refuse"
    );
    let r = &m.runs[0];
    assert_eq!(r.state, RunState::SKIPPED);
    assert_eq!(r.skip_reason, SkipReason::MISSED.as_str());
}

#[test]
fn skipped_recurring_slot_keeps_next_slot() {
    let f = fixture();
    let p = Policy::default();
    let sc = must_create(&f, &p, every_req());
    f.clock.advance(Duration::hours(1));
    f.store
        .record_skip(&sc.id, slot_n(&sc, 1), &SkipReason::MISSED)
        .unwrap();
    let (m, _) = f.store.snapshot().unwrap();
    assert_eq!(
        m.schedules[0].status,
        Status::ACTIVE,
        "a skipped slot must not stop a recurring schedule"
    );
    f.clock.advance(Duration::hours(1));
    f.store
        .claim(&p, &sc.id, slot_n(&sc, 2))
        .expect("the next slot still claims");
}

#[test]
fn one_shot_inside_grace_still_runs_late() {
    let f = fixture();
    let p = Policy::default();
    let sc = must_create(&f, &p, at_req(Duration::hours(2)));
    f.clock.advance(Duration::minutes(134));
    f.store
        .claim(&p, &sc.id, sc.trigger.at)
        .expect("a one-shot still inside the grace runs late");
    let (m, _) = f.store.snapshot().unwrap();
    assert_eq!(
        m.schedules[0].status,
        Status::EXPIRED,
        "the late claim spends the one-shot"
    );
}

#[test]
fn claim_only_the_latest_slot() {
    let f = fixture();
    let p = Policy::default();
    let sc = must_create(&f, &p, every_req());
    f.clock.advance(Duration::minutes(30));
    assert!(
        matches!(
            f.store.claim(&p, &sc.id, slot_n(&sc, 1)),
            Err(Error::NotDue { .. })
        ),
        "a future slot is not due"
    );
    f.clock.advance(Duration::hours(5));
    assert!(
        matches!(
            f.store.claim(&p, &sc.id, slot_n(&sc, 2)),
            Err(Error::SlotStale)
        ),
        "a long-missed slot must not be made up"
    );
    f.store
        .claim(&p, &sc.id, slot_n(&sc, 5))
        .expect("the latest slot claims");
}

#[test]
fn reap_callback_may_take_the_store_lock() {
    let f = fixture();
    let p = Policy::default();
    let sc = must_create(&f, &p, every_req());
    f.clock.advance(Duration::hours(1));
    f.store.claim(&p, &sc.id, slot_n(&sc, 1)).unwrap();
    f.clock.advance(Duration::from_std(REAP_GRACE).unwrap());
    // A callback that reads the store proves the reaper released the transaction
    // lock; a held lock turns into a timed-out refusal rather than a hang.
    let probed = Arc::new(AtomicUsize::new(0));
    let dir = f.dir.clone();
    let handle = f.clock.handle();
    let counted = probed.clone();
    let held = move |_: &Run| {
        let store = Store::open_with_clock(&dir, handle.clone()).unwrap();
        match store.snapshot() {
            Ok(_) => {
                counted.fetch_add(1, Ordering::SeqCst);
                false
            }
            Err(_) => true,
        }
    };
    let got = f.store.reap(&p, &held).unwrap();
    assert_eq!(got.len(), 1);
    assert_eq!(
        probed.load(Ordering::SeqCst),
        1,
        "Reap called back under the transaction lock"
    );
}

#[test]
fn reap_skips_run_that_started_during_callback() {
    let f = fixture();
    let p = Policy::default();
    let sc = must_create(&f, &p, every_req());
    f.clock.advance(Duration::hours(1));
    let run = f.store.claim(&p, &sc.id, slot_n(&sc, 1)).unwrap();
    f.clock.advance(Duration::from_std(REAP_GRACE).unwrap());
    let got = f
        .store
        .reap(&p, &|r: &Run| {
            f.store.mark_running(&r.trigger_id).unwrap();
            false
        })
        .unwrap();
    assert!(
        got.is_empty(),
        "a run that took its lease during the callback was reaped"
    );
    let (m, _) = f.store.snapshot().unwrap();
    let r = m
        .runs
        .iter()
        .find(|r| r.trigger_id == run.trigger_id)
        .unwrap();
    assert_eq!(r.state, RunState::RUNNING);
    assert_eq!(r.charged, run.per_run_cap);
}

#[test]
fn finish_moves_lifetime_spend_and_clears_the_streak() {
    let f = fixture();
    let p = roomy_policy();
    let sc = must_create(&f, &p, every_req());
    f.clock.advance(Duration::hours(1));
    let id = super::trigger_id(&sc.id, slot_n(&sc, 1));
    f.store.claim(&p, &sc.id, slot_n(&sc, 1)).unwrap();
    f.store.mark_running(&id).unwrap();
    f.store
        .finish(
            &p,
            &id,
            super::Outcome {
                state: RunState::SUCCEEDED,
                observed: 1_000,
                clean: true,
            },
        )
        .unwrap();
    let (m, _) = f.store.snapshot().unwrap();
    assert_eq!(m.runs[0].charged, 1_000);
    assert_eq!(m.schedules[0].spent_lifetime_tokens, 1_000);
    assert_eq!(m.schedules[0].consecutive_failures, 0);
    assert_eq!(m.schedules[0].status, Status::ACTIVE);
}

#[test]
fn prompt_bound_and_grant_shape_are_stored() {
    let f = fixture();
    let p = Policy::default();
    let mut req = every_req();
    req.prompt = "x".repeat(MAX_PROMPT_BYTES + 1);
    assert!(matches!(
        f.store.create(&p, req.clone()),
        Err(Error::Invalid { .. })
    ));
    req.prompt = "read the log".to_string();
    req.grant = Grant {
        tools: vec![
            "grep".to_string(),
            "read_file".to_string(),
            "grep".to_string(),
        ],
        read_roots: vec![super::support::workspace()],
        ..Grant::default()
    };
    let sc = f.store.create(&p, req).unwrap();
    assert_eq!(
        sc.grant.tools,
        vec!["grep".to_string(), "read_file".to_string()],
        "the grant is sorted and deduped as stored"
    );
    assert_eq!(sc.trigger.kind, TriggerKind::EVERY);
}
