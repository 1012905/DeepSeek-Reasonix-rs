//! Ported from Go `internal/state/schedule/budget_test.go`.

use chrono::{DateTime, Duration, Utc};

use super::support::{Fixture, epoch, every_req, fixture, must_create, roomy_policy, slot_n};
use super::{
    Budget, CreateRequest, DAY_SECONDS, Error, MAX_RUNS, MAX_SKIPS, Manifest, Outcome, Policy, Run,
    RunState, Schedule, Status, Trigger, TriggerKind, WEEK_SECONDS, admit, charge_for,
};

/// Go `claimAndFinish`: the claim and its settlement are one story, so a test of
/// a window reads as the two calls a supervisor makes.
fn claim_and_finish(
    p: &Policy,
    f: &Fixture,
    sc: &Schedule,
    n: i64,
    o: Outcome,
) -> Result<(), Error> {
    let slot = slot_n(sc, n);
    f.store.claim(p, &sc.id, slot)?;
    f.store.finish(p, &super::trigger_id(&sc.id, slot), o)
}

/// A schedule whose only constraint is the windows under test.
fn window_schedule(p: &Policy) -> Schedule {
    Schedule {
        id: "sch_w".to_string(),
        status: Status::ACTIVE,
        budget: p.default_budget(),
        expires_at: epoch() + Duration::weeks(10),
        trigger: Trigger {
            kind: TriggerKind::EVERY,
            every_sec: 3600,
            ..Trigger::default()
        },
        ..Schedule::default()
    }
}

fn run(schedule_id: &str, claimed_at: DateTime<Utc>, state: RunState, charged: i64) -> Run {
    Run {
        trigger_id: format!("{schedule_id}/{claimed_at}",),
        schedule_id: schedule_id.to_string(),
        claimed_at,
        state,
        charged,
        ..Run::default()
    }
}

#[test]
fn charge_for_is_pessimistic() {
    const CAP: i64 = 250_000;
    let cases = [
        (
            "clean uses observed",
            Outcome {
                state: RunState::SUCCEEDED,
                observed: 10_000,
                clean: true,
            },
            10_000,
        ),
        (
            "killed charges cap",
            Outcome {
                state: RunState::BUDGET_STOPPED,
                observed: 10_000,
                clean: false,
            },
            CAP,
        ),
        (
            "crash charges cap",
            Outcome {
                state: RunState::INTERRUPTED,
                observed: 0,
                clean: false,
            },
            CAP,
        ),
        (
            "cut stream charges cap",
            Outcome {
                state: RunState::FAILED,
                observed: 1,
                clean: false,
            },
            CAP,
        ),
        (
            "observed above cap is not hidden",
            Outcome {
                state: RunState::BUDGET_STOPPED,
                observed: CAP + 5,
                clean: true,
            },
            CAP + 5,
        ),
        (
            "observed above cap when killed",
            Outcome {
                state: RunState::BUDGET_STOPPED,
                observed: CAP * 2,
                clean: false,
            },
            CAP * 2,
        ),
    ];
    for (name, o, want) in cases {
        assert_eq!(charge_for(CAP, &o), want, "{name}");
    }
}

#[test]
fn global_day_window_reserves_full_cap() {
    let f = fixture();
    let base = Policy::default();
    let p = Policy {
        global_tokens_day: 2 * base.per_run_tokens + 1,
        ..base
    };
    let sc = must_create(&f, &p, every_req());
    let clean = Outcome {
        state: RunState::SUCCEEDED,
        observed: 1,
        clean: true,
    };
    for n in 1..=2 {
        f.clock.advance(Duration::hours(1));
        claim_and_finish(&p, &f, &sc, n, clean.clone()).unwrap();
    }
    f.clock.advance(Duration::hours(1));
    f.store
        .claim(&p, &sc.id, slot_n(&sc, 3))
        .expect("two tiny runs settled at 1 token leave room for a full reservation");
}

#[test]
fn killed_runs_exhaust_the_daily_window() {
    let f = fixture();
    let p = Policy::default();
    let sc = must_create(&f, &p, every_req());
    let killed = Outcome {
        state: RunState::BUDGET_STOPPED,
        observed: 5,
        clean: false,
    };
    let mut refused: Option<Error> = None;
    for n in 1..=6 {
        f.clock.advance(Duration::hours(1));
        if let Err(error) = claim_and_finish(&p, &f, &sc, n, killed.clone()) {
            refused = Some(error);
            break;
        }
    }
    let error = refused.expect("killed runs charged at the full cap must stop the schedule");
    assert!(
        error.is_budget() || matches!(error, Error::NotActive { .. }),
        "got {error}"
    );
}

#[test]
fn global_windows_roll_and_cap_tokens() {
    let f = fixture();
    let base = Policy::default();
    let p = Policy {
        max_consecutive_fails: 100,
        global_tokens_day: 2 * base.per_run_tokens,
        max_runs_per_schedule_day: 100,
        max_runs_global_day: 100,
        ..base
    };
    let budget = Budget {
        max_runs_per_day: 100,
        lifetime_tokens: base.lifetime_tokens,
        ..p.default_budget()
    };
    let sc = must_create(
        &f,
        &p,
        CreateRequest {
            budget: Some(budget),
            ..every_req()
        },
    );
    let full = Outcome {
        state: RunState::SUCCEEDED,
        observed: p.per_run_tokens,
        clean: true,
    };
    f.clock.advance(Duration::hours(1));
    claim_and_finish(&p, &f, &sc, 1, full.clone()).unwrap();
    f.clock.advance(Duration::hours(1));
    claim_and_finish(&p, &f, &sc, 2, full).unwrap();
    f.clock.advance(Duration::hours(1));
    assert!(
        matches!(
            f.store.claim(&p, &sc.id, slot_n(&sc, 3)),
            Err(Error::Budget { .. })
        ),
        "the 24h token window must refuse"
    );
    f.clock.advance(Duration::hours(23));
    f.store
        .claim(&p, &sc.id, slot_n(&sc, 26))
        .expect("the window rolls");
}

#[test]
fn weekly_window() {
    let base = Policy::default();
    let p = Policy {
        global_tokens_week: 300_000,
        ..base
    };
    let sc = window_schedule(&p);
    let mut m = Manifest::default();
    m.runs.push(run(
        "other",
        epoch() - Duration::days(3),
        RunState::SUCCEEDED,
        100_000,
    ));
    assert!(
        matches!(admit(&p, &m, &sc, epoch()), Err(Error::Budget { .. })),
        "100k plus a 250k reserve is over a 300k week"
    );
    admit(&p, &m, &sc, epoch() + Duration::days(5))
        .expect("the run fell out of the seven day window");
}

#[test]
fn lifetime_circuit_breaker() {
    let f = fixture();
    let base = Policy::default();
    let p = roomy_policy();
    let budget = Budget {
        max_runs_per_day: 100,
        lifetime_tokens: 2 * base.per_run_tokens + 10,
        ..p.default_budget()
    };
    let sc = must_create(
        &f,
        &p,
        CreateRequest {
            budget: Some(budget),
            ..every_req()
        },
    );
    let full = Outcome {
        state: RunState::SUCCEEDED,
        observed: base.per_run_tokens,
        clean: true,
    };
    for n in 1..=2 {
        f.clock.advance(Duration::hours(1));
        claim_and_finish(&p, &f, &sc, n, full.clone()).unwrap();
    }
    let (m, _) = f.store.snapshot().unwrap();
    let got = &m.schedules[0];
    assert_eq!(got.status, Status::CIRCUIT_OPEN);
    assert_eq!(got.paused_reason.as_str(), "lifetime_budget");
    f.clock.advance(Duration::hours(1));
    assert!(
        matches!(
            f.store.claim(&p, &sc.id, slot_n(&sc, 3)),
            Err(Error::NotActive { .. })
        ),
        "an open circuit must refuse"
    );
    assert!(matches!(f.store.resume(&sc.id), Err(Error::LifetimeSpent)));
    let (m, _) = f.store.snapshot().unwrap();
    assert_eq!(
        m.schedules[0].status,
        Status::CIRCUIT_OPEN,
        "a refused resume must leave the circuit open"
    );
}

#[test]
fn consecutive_failure_breaker() {
    let f = fixture();
    let p = roomy_policy();
    let budget = Budget {
        max_runs_per_day: 100,
        ..p.default_budget()
    };
    let sc = must_create(
        &f,
        &p,
        CreateRequest {
            budget: Some(budget),
            ..every_req()
        },
    );
    let fail = Outcome {
        state: RunState::FAILED,
        observed: 10,
        clean: true,
    };
    for n in 1..=3 {
        f.clock.advance(Duration::hours(1));
        claim_and_finish(&p, &f, &sc, n, fail.clone()).unwrap();
    }
    let (m, _) = f.store.snapshot().unwrap();
    assert_eq!(m.schedules[0].status, Status::CIRCUIT_OPEN);
    assert_eq!(
        m.schedules[0].paused_reason.as_str(),
        "consecutive_failures"
    );
}

#[test]
fn concurrency_and_settle_errors() {
    let f = fixture();
    let p = Policy::default();
    let sc = must_create(&f, &p, every_req());
    f.clock.advance(Duration::hours(1));
    f.store.claim(&p, &sc.id, slot_n(&sc, 1)).unwrap();
    f.clock.advance(Duration::hours(1));
    assert!(
        matches!(
            f.store.claim(&p, &sc.id, slot_n(&sc, 2)),
            Err(Error::Concurrency)
        ),
        "one in-flight run machine-wide"
    );
    let id = super::trigger_id(&sc.id, slot_n(&sc, 1));
    f.store.mark_running(&id).unwrap();
    let ok = Outcome {
        state: RunState::SUCCEEDED,
        observed: 1,
        clean: true,
    };
    f.store.finish(&p, &id, ok.clone()).unwrap();
    assert!(
        matches!(f.store.finish(&p, &id, ok.clone()), Err(Error::RunSettled)),
        "a run settles once"
    );
    assert!(matches!(
        f.store.finish(&p, "sch_x/1", ok),
        Err(Error::RunNotFound)
    ));
    assert!(
        matches!(
            f.store.finish(
                &p,
                &id,
                Outcome {
                    state: RunState::CLAIMED,
                    observed: 0,
                    clean: false,
                }
            ),
            Err(Error::Invalid { .. })
        ),
        "an unsettled state is not an outcome"
    );
}

#[test]
fn prune_never_drops_charged_record_in_window() {
    let mut m = Manifest::default();
    m.runs.push(run(
        "s",
        epoch() - Duration::days(3),
        RunState::SUCCEEDED,
        250_000,
    ));
    m.runs.last_mut().unwrap().trigger_id = "s/charged".to_string();
    for i in 0..600 {
        m.runs.push(Run {
            trigger_id: format!("s/skip{i}"),
            schedule_id: "s".to_string(),
            claimed_at: epoch() - Duration::minutes(i),
            state: RunState::SKIPPED,
            ..Run::default()
        });
    }
    super::claim::prune(&mut m, epoch());
    let skips = m
        .runs
        .iter()
        .filter(|r| r.state == RunState::SKIPPED)
        .count();
    assert!(
        skips <= MAX_SKIPS,
        "skips are bounded on their own: {skips}"
    );
    assert!(
        m.runs.iter().any(|r| r.trigger_id == "s/charged"),
        "skips crowded a charged record out of the weekly window"
    );
    // The charged record still counts: a week cap just above it must refuse.
    let base = Policy::default();
    let p = Policy {
        global_tokens_week: 300_000,
        ..base
    };
    let sc = window_schedule(&p);
    assert!(
        matches!(admit(&p, &m, &sc, epoch()), Err(Error::Budget { .. })),
        "the weekly usage lost the charged record"
    );
}

#[test]
fn prune_over_cap_drops_only_settled_outside_window() {
    let mut m = Manifest::default();
    m.runs.push(Run {
        trigger_id: "s/live".to_string(),
        state: RunState::RUNNING,
        claimed_at: epoch() - Duration::days(10),
        ..Run::default()
    });
    for i in 0..(MAX_RUNS as i64 + 5) {
        let age = if i >= MAX_RUNS as i64 {
            Duration::hours(1)
        } else {
            Duration::days(10)
        };
        m.runs.push(Run {
            trigger_id: format!("s/{i}"),
            claimed_at: epoch() - age,
            state: RunState::SUCCEEDED,
            charged: 1,
            ..Run::default()
        });
    }
    super::claim::prune(&mut m, epoch());
    assert!(
        m.runs.iter().any(|r| r.trigger_id == "s/live"),
        "in-flight record dropped"
    );
    for i in (MAX_RUNS as i64)..(MAX_RUNS as i64 + 5) {
        let name = format!("s/{i}");
        assert!(
            m.runs.iter().any(|r| r.trigger_id == name),
            "in-window record {name} dropped"
        );
    }
    assert_eq!(m.runs.len(), MAX_RUNS);
    m.runs[1].claimed_at =
        epoch() - Duration::seconds(super::RUN_RETENTION_SECONDS) - Duration::hours(1);
    let before = m.runs.len();
    super::claim::prune(&mut m, epoch());
    assert_eq!(m.runs.len(), before - 1, "retention drops the aged record");
}

#[test]
fn week_window_boundary() {
    let base = Policy::default();
    let p = Policy {
        global_tokens_week: 300_000,
        ..base
    };
    let sc = window_schedule(&p);
    let at = |claimed: DateTime<Utc>| {
        let mut m = Manifest::default();
        m.runs
            .push(run("other", claimed, RunState::SUCCEEDED, 100_000));
        admit(&p, &m, &sc, epoch())
    };
    assert!(
        matches!(
            at(epoch() - Duration::seconds(WEEK_SECONDS)),
            Err(Error::Budget { .. })
        ),
        "a run exactly seven days old still counts"
    );
    at(epoch() - Duration::seconds(WEEK_SECONDS + 1))
        .expect("seven days plus a second is outside the window");
    assert_eq!(DAY_SECONDS, 86_400);
}

#[test]
fn should_reap_with_backward_clock() {
    let r = Run {
        state: RunState::CLAIMED,
        claimed_at: epoch(),
        ..Run::default()
    };
    let back = epoch() - Duration::hours(1);
    assert!(
        super::should_reap(&r, false, back),
        "a negative age with a free lease must be reaped, or the global concurrency cap wedges"
    );
    assert!(!super::should_reap(&r, true, back), "a held lease is alive");
    assert!(
        !super::should_reap(&r, false, epoch() + Duration::minutes(1)),
        "inside the grace"
    );
}

#[test]
fn policy_tightening_is_identifiable() {
    let base = Policy::default();
    let sc = window_schedule(&base);
    let p = Policy {
        per_run_tokens: base.per_run_tokens / 2,
        ..base
    };
    let err = admit(&p, &Manifest::default(), &sc, epoch()).unwrap_err();
    assert!(err.is_budget());
    assert!(err.is_policy_tightened());
}
