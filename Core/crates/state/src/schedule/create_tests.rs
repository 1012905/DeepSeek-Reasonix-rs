//! Ported from Go `internal/state/schedule/create_test.go`.

use chrono::Duration;

use super::support::{at_req, every_req, fixture, must_create, workspace};
use super::{
    Budget, CONFIRMED_BY_HUMAN, CreateRequest, Error, Grant, MIN_AT_LEAD_SECONDS, Overrides,
    Policy, Schedule, Status, Trigger, TriggerKind, digest, is_slot, latest_slot, resolve,
    trigger_id,
};

/// One edit that must be refused, and the identity it must refuse with.
type Case = (fn(&mut CreateRequest), fn(&Error) -> bool);

#[test]
fn create_validation() {
    let cases: [Case; 9] = [
        (
            |r| r.confirmed_by = "model".to_string(),
            |e| matches!(e, Error::NotHuman),
        ),
        (
            |r| r.trigger.every_sec = 3599,
            |e| matches!(e, Error::IntervalBelowFloor { .. }),
        ),
        (
            |r| {
                r.trigger = Trigger {
                    kind: TriggerKind::AT,
                    at: super::support::epoch() + Duration::seconds(30),
                    ..Trigger::default()
                };
            },
            |e| matches!(e, Error::Invalid { .. }),
        ),
        (
            |r| r.grant.tools = vec!["bash".to_string()],
            |e| matches!(e, Error::GrantExceedsCeil { .. }),
        ),
        (
            |r| r.grant.read_only_bash = true,
            |e| matches!(e, Error::GrantExceedsCeil { .. }),
        ),
        (
            |r| {
                r.budget = Some(Budget {
                    per_run_tokens: Policy::default().per_run_tokens + 1,
                    ..r.budget.clone().unwrap_or_default()
                });
            },
            |e| matches!(e, Error::Invalid { .. }),
        ),
        (
            |r| r.prompt = " ".to_string(),
            |e| matches!(e, Error::Invalid { .. }),
        ),
        (
            |r| r.target.workspace = "repo".to_string(),
            |e| matches!(e, Error::Invalid { .. }),
        ),
        (
            |r| r.model.model = String::new(),
            |e| matches!(e, Error::Invalid { .. }),
        ),
    ];
    for (edit, want) in cases {
        let f = fixture();
        let p = Policy::default();
        let mut req = every_req();
        edit(&mut req);
        let err = f
            .store
            .create(&p, req)
            .expect_err("the edited request must be refused");
        assert!(want(&err), "got {err}");
        let (m, _) = f.store.snapshot().unwrap();
        assert!(m.schedules.is_empty(), "a refused create must not persist");
    }
}

#[test]
fn create_fills_policy_defaults_and_expiry() {
    let f = fixture();
    let p = Policy::default();
    let sc = must_create(&f, &p, every_req());
    assert_eq!(sc.status, Status::ACTIVE);
    assert_eq!(sc.expires_at, super::support::epoch() + Duration::days(30));
    assert_eq!(sc.budget, p.default_budget());
    assert_eq!(sc.confirmed.digest, digest(&sc));
    assert_eq!(sc.confirmed.by, CONFIRMED_BY_HUMAN);
    assert_eq!(sc.grant.read_roots, vec![workspace()]);
}

#[test]
fn create_enforces_schedule_limit() {
    let f = fixture();
    let p = Policy {
        max_schedules: 2,
        ..Policy::default()
    };
    must_create(&f, &p, every_req());
    must_create(&f, &p, every_req());
    assert!(matches!(
        f.store.create(&p, every_req()),
        Err(Error::TooMany { limit: 2 })
    ));
}

#[test]
fn trigger_slots() {
    let epoch = super::support::epoch();
    let tr = Trigger {
        kind: TriggerKind::EVERY,
        every_sec: 3600,
        anchor: epoch,
        ..Trigger::default()
    };
    assert!(latest_slot(&tr, epoch + Duration::minutes(59)).is_none());
    let got = latest_slot(&tr, epoch + Duration::minutes(320)).expect("five hours");
    assert_eq!(got, epoch + Duration::hours(5));
    assert!(is_slot(&tr, epoch + Duration::hours(2)));
    assert!(!is_slot(
        &tr,
        epoch + Duration::hours(2) + Duration::seconds(1)
    ));
    assert!(!is_slot(&tr, epoch), "the first slot is k = 1");
    let at = Trigger {
        kind: TriggerKind::AT,
        at: epoch + Duration::hours(1),
        ..Trigger::default()
    };
    assert!(
        latest_slot(&at, epoch).is_none(),
        "an at trigger is not due yet"
    );
    assert_eq!(
        trigger_id("sch_x", got),
        format!("sch_x/{}", got.timestamp()),
        "the dedup key is the slot's Unix second"
    );
}

#[test]
fn one_shot_is_spent_after_claim() {
    let f = fixture();
    let p = Policy::default();
    let sc = must_create(&f, &p, at_req(Duration::hours(2)));
    f.clock.advance(Duration::hours(2));
    f.store.claim(&p, &sc.id, sc.trigger.at).unwrap();
    let (m, _) = f.store.snapshot().unwrap();
    assert_eq!(m.schedules[0].status, Status::EXPIRED);
    assert!(matches!(
        f.store.renew(&p, &sc.id),
        Err(Error::NotActive { .. })
    ));
}

#[test]
fn create_accepts_user_lowered_interval() {
    let f = fixture();
    let (p, ignored) = resolve(
        Overrides {
            min_interval_minutes: Some(15),
            ..Overrides::default()
        },
        Overrides::default(),
    )
    .unwrap();
    assert!(ignored.is_empty());
    let mut req = every_req();
    req.trigger.every_sec = 15 * 60;
    must_create(&f, &p, req.clone());
    req.trigger.every_sec = 14 * 60;
    assert!(matches!(
        f.store.create(&p, req),
        Err(Error::IntervalBelowFloor { .. })
    ));
}

#[test]
fn a_one_shot_must_lead_the_clock() {
    let f = fixture();
    let p = Policy::default();
    let req = CreateRequest {
        trigger: Trigger {
            kind: TriggerKind::AT,
            at: f.clock.now() + Duration::seconds(MIN_AT_LEAD_SECONDS - 1),
            ..Trigger::default()
        },
        ..every_req()
    };
    assert!(matches!(
        f.store.create(&p, req),
        Err(Error::Invalid { .. })
    ));
}

#[test]
fn status_and_expiry_leave_the_digest_and_content_breaks_it() {
    let f = fixture();
    let p = Policy::default();
    let sc = must_create(&f, &p, every_req());
    assert_eq!(sc.confirmed.digest, digest(&sc));
    f.store.pause(&sc.id).unwrap();
    f.store.resume(&sc.id).unwrap();
    f.store.renew(&p, &sc.id).unwrap();
    let (m, _) = f.store.snapshot().unwrap();
    let stored: &Schedule = &m.schedules[0];
    assert_eq!(
        stored.confirmed.digest,
        digest(stored),
        "pausing, resuming and renewing are not a change of what was agreed to"
    );
    let mut moved = stored.clone();
    moved.prompt = "do something else".to_string();
    assert_ne!(stored.confirmed.digest, digest(&moved));
    let mut widened = stored.clone();
    widened.grant = Grant {
        tools: vec!["read_file".to_string()],
        ..Grant::default()
    };
    assert_ne!(stored.confirmed.digest, digest(&widened));
}
