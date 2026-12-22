//! Ported from Go `internal/state/schedule/policy_test.go`.

use std::time::Duration;

use super::{ABSOLUTE_MIN_INTERVAL_MINUTES, Error, Overrides, Policy, resolve};

fn some(v: i64) -> Option<i64> {
    Some(v)
}

#[test]
fn default_policy_matches_owner_decision() {
    let p = Policy::default();
    assert_eq!(p.min_interval_minutes, 60);
    assert_eq!(p.per_run_tokens, 250_000);
    assert_eq!(p.global_tokens_day, 1_200_000);
    assert_eq!(p.global_tokens_week, 5_000_000);
    assert_eq!(p.lifetime_tokens, 3_000_000);
    assert_eq!(p.expiry_days, 30);
    assert_eq!(p.max_consecutive_fails, 3);
    assert_eq!(p.max_repeat_parks, 3);
}

#[test]
fn resolve_user_overrides_apply() {
    let user = Overrides {
        per_run_tokens: some(100),
        min_interval_minutes: some(120),
        global_tokens_day: some(9_000_000),
        ..Overrides::default()
    };
    let (p, ignored) = resolve(user, Overrides::default()).unwrap();
    assert!(ignored.is_empty());
    assert_eq!(p.per_run_tokens, 100);
    assert_eq!(p.min_interval_minutes, 120);
    assert_eq!(p.global_tokens_day, 9_000_000);
}

#[test]
fn resolve_project_cannot_loosen_any_limit() {
    let d = Policy::default();
    let loose = Overrides {
        min_interval_minutes: some(d.min_interval_minutes - 1),
        per_run_tokens: some(d.per_run_tokens + 1),
        per_run_wall_seconds: some(d.per_run_wall_seconds + 1),
        per_run_steps: some(d.per_run_steps + 1),
        max_runs_per_schedule_day: some(d.max_runs_per_schedule_day + 1),
        max_runs_global_day: some(d.max_runs_global_day + 1),
        global_tokens_day: some(d.global_tokens_day + 1),
        global_tokens_week: some(d.global_tokens_week + 1),
        lifetime_tokens: some(d.lifetime_tokens + 1),
        expiry_days: some(d.expiry_days + 1),
        max_schedules: some(d.max_schedules + 1),
        max_consecutive_fails: some(d.max_consecutive_fails + 1),
        max_repeat_parks: some(d.max_repeat_parks + 1),
    };
    let (p, ignored) = resolve(Overrides::default(), loose).unwrap();
    assert_eq!(p, d, "the project layer loosened the policy");
    assert_eq!(ignored.len(), 13, "every loosening must be reported");
    assert!(
        ignored
            .iter()
            .all(|i| i.reason == "project configuration cannot loosen this limit"),
        "{ignored:?}"
    );
}

#[test]
fn resolve_project_can_tighten() {
    let user = Overrides {
        per_run_tokens: some(400_000),
        ..Overrides::default()
    };
    let project = Overrides {
        per_run_tokens: some(50_000),
        min_interval_minutes: some(180),
        ..Overrides::default()
    };
    let (p, ignored) = resolve(user, project).unwrap();
    assert!(ignored.is_empty());
    assert_eq!(p.per_run_tokens, 50_000);
    assert_eq!(p.min_interval_minutes, 180);
}

#[test]
fn resolve_project_cannot_exceed_user_raised_value() {
    let user = Overrides {
        per_run_tokens: some(400_000),
        ..Overrides::default()
    };
    let project = Overrides {
        per_run_tokens: some(500_000),
        ..Overrides::default()
    };
    let (p, ignored) = resolve(user, project).unwrap();
    assert_eq!(p.per_run_tokens, 400_000);
    assert_eq!(ignored.len(), 1);
    assert_eq!(ignored[0].key, "per_run_tokens");
}

#[test]
fn resolve_rejects_bad_user_values() {
    for user in [
        Overrides {
            per_run_tokens: some(0),
            ..Overrides::default()
        },
        Overrides {
            expiry_days: some(-1),
            ..Overrides::default()
        },
    ] {
        let err = resolve(user, Overrides::default()).unwrap_err();
        assert!(matches!(err, Error::PolicyInvalid { .. }), "got {err}");
    }
}

#[test]
fn min_interval_is_user_lowerable_above_the_hard_floor() {
    let (p, ignored) = resolve(
        Overrides {
            min_interval_minutes: some(15),
            ..Overrides::default()
        },
        Overrides::default(),
    )
    .unwrap();
    assert!(ignored.is_empty());
    assert_eq!(p.min_interval_minutes, 15);
    assert_eq!(p.min_interval(), Duration::from_secs(15 * 60));

    let (p, ignored) = resolve(
        Overrides {
            min_interval_minutes: some(5),
            ..Overrides::default()
        },
        Overrides::default(),
    )
    .unwrap();
    assert_eq!(p.min_interval_minutes, ABSOLUTE_MIN_INTERVAL_MINUTES);
    assert_eq!(ignored.len(), 1);
    assert_eq!(ignored[0].key, "min_interval_minutes");
    assert!(ignored[0].reason.contains("hard floor"));

    let (p, ignored) = resolve(
        Overrides {
            min_interval_minutes: some(15),
            ..Overrides::default()
        },
        Overrides {
            min_interval_minutes: some(10),
            ..Overrides::default()
        },
    )
    .unwrap();
    assert_eq!(
        p.min_interval_minutes, 15,
        "a project cannot shorten the interval"
    );
    assert_eq!(ignored.len(), 1);

    let hand = Policy {
        min_interval_minutes: 1,
        ..Policy::default()
    };
    assert_eq!(
        hand.min_interval(),
        Duration::from_secs(ABSOLUTE_MIN_INTERVAL_MINUTES as u64 * 60),
        "a hand-built policy is floored too"
    );
}

#[test]
fn resolve_ignores_non_positive_project_value() {
    let (p, ignored) = resolve(
        Overrides::default(),
        Overrides {
            per_run_tokens: some(0),
            ..Overrides::default()
        },
    )
    .unwrap();
    assert_eq!(p, Policy::default());
    assert_eq!(ignored.len(), 1);
    assert_eq!(ignored[0].reason, "not positive");
}

#[test]
fn project_cannot_raise_the_repeat_park_limit() {
    let (p, ignored) = resolve(
        Overrides::default(),
        Overrides {
            max_repeat_parks: some(50),
            ..Overrides::default()
        },
    )
    .unwrap();
    assert_eq!(p.max_repeat_parks, 3);
    assert_eq!(ignored.len(), 1);
    let (p, _) = resolve(
        Overrides::default(),
        Overrides {
            max_repeat_parks: some(2),
            ..Overrides::default()
        },
    )
    .unwrap();
    assert_eq!(p.max_repeat_parks, 2, "a project may tighten it");
}

#[test]
fn default_budget_is_the_policy_ceiling() {
    let p = Policy::default();
    let b = p.default_budget();
    assert_eq!(b.per_run_tokens, p.per_run_tokens);
    assert_eq!(b.per_run_wall_sec, p.per_run_wall_seconds);
    assert_eq!(b.per_run_steps, p.per_run_steps);
    assert_eq!(b.max_runs_per_day, p.max_runs_per_schedule_day);
    assert_eq!(b.lifetime_tokens, p.lifetime_tokens);
    assert_eq!(p.expiry(), Duration::from_secs(30 * 24 * 60 * 60));
}
