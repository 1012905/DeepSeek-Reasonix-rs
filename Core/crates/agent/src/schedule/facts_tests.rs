//! Facts computation at an injected instant, and the model pin (Go
//! `runtime/scheduler/facts.go`).

use chrono::{DateTime, Duration, TimeZone, Utc};

use reasonix_state::schedule::{CreateRequest, Model, Policy, Target, Trigger, TriggerKind};

use super::{UserModels, facts_for, pin_model};

struct Fixed;

impl UserModels for Fixed {
    fn default_reference(&self, _workspace: &str) -> Result<String, String> {
        Ok("local/fake-model".to_string())
    }

    fn resolve_reference(
        &self,
        _workspace: &str,
        reference: &str,
    ) -> Result<Option<Model>, String> {
        Ok(match reference {
            "local/fake-model" => Some(Model {
                provider: "local".to_string(),
                model: "fake-model".to_string(),
                effort: String::new(),
            }),
            _ => None,
        })
    }
}

fn now() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 12, 1, 8, 0, 0).single().unwrap()
}

// chrono's `DateTime<Utc>::default()` is the wall clock; Go's zero time is the
// unset spelling that keeps `at` and `anchor` out of the marshalled trigger.
fn zero() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(1, 1, 1, 0, 0, 0).single().unwrap()
}

fn every_request(sec: i64) -> CreateRequest {
    CreateRequest {
        trigger: Trigger {
            kind: TriggerKind::EVERY,
            every_sec: sec,
            at: zero(),
            anchor: zero(),
        },
        target: Target {
            workspace: "/srv/projects/fixture".to_string(),
        },
        prompt: "summarize the TODOs".to_string(),
        ..CreateRequest::default()
    }
}

#[test]
fn an_interval_facts_pack_off_the_injected_clock() {
    let p = Policy::default();
    let f = facts_for(&every_request(7200), &p, now());
    assert_eq!(f.first_run, now() + Duration::hours(2));
    assert_eq!(f.expires_at, now() + Duration::days(p.expiry_days));
    assert_eq!(f.per_day_max, 1_000_000); // 250_000 * 4, under the 1_200_000 day ceiling
    assert_eq!(f.lifetime, 3_000_000);
    assert_eq!(f.budget.per_run_tokens, p.per_run_tokens);
    assert_eq!(f.folder, "/srv/projects/fixture");
    assert_eq!(f.prompt, "summarize the TODOs");
}

#[test]
fn an_at_facts_pack_carries_its_own_instant_as_the_first_run() {
    let at = Utc.with_ymd_and_hms(2027, 1, 1, 0, 0, 0).single().unwrap();
    let mut req = every_request(0);
    req.trigger = Trigger {
        kind: TriggerKind::AT,
        every_sec: 0,
        at,
        anchor: zero(),
    };
    let f = facts_for(&req, &Policy::default(), now());
    assert_eq!(f.first_run, at);
}

#[test]
fn a_stated_budget_is_the_budget_the_person_confirms() {
    let mut req = every_request(7200);
    req.budget = Some(reasonix_state::schedule::Budget {
        per_run_tokens: 100,
        per_run_wall_sec: 1,
        per_run_steps: 2,
        max_runs_per_day: 3,
        lifetime_tokens: 400,
    });
    let f = facts_for(&req, &Policy::default(), now());
    assert_eq!(f.per_day_max, 300); // 100 * 3 beats the global day ceiling
    assert_eq!(f.lifetime, 400);
    assert_eq!(f.budget.per_run_steps, 2);
}

#[test]
fn the_day_ceiling_never_exceeds_the_global_window() {
    let mut req = every_request(7200);
    req.budget = Some(reasonix_state::schedule::Budget {
        per_run_tokens: 1_000_000,
        per_run_wall_sec: 900,
        per_run_steps: 40,
        max_runs_per_day: 9,
        lifetime_tokens: 3_000_000,
    });
    let f = facts_for(&req, &Policy::default(), now());
    assert_eq!(f.per_day_max, 1_200_000);
}

#[test]
fn an_empty_reference_pins_the_default_model() {
    let m = pin_model("", "/srv/projects/fixture", &Fixed).unwrap();
    assert_eq!(
        (m.provider.as_str(), m.model.as_str()),
        ("local", "fake-model")
    );
    assert!(pin_model("local/fake-model", "/w", &Fixed).is_ok());
}

#[test]
fn a_name_nobody_declared_refuses_typed() {
    let err = pin_model("nobody/none", "/w", &Fixed).unwrap_err();
    assert!(err.contains("nobody/none"), "reason = {err}");
}
