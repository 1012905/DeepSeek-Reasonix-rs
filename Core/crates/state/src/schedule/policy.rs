//! The policy ceilings, the layering rule, and one configuration layer's shape.

use std::time::Duration;

use super::error::Error;
use super::types::Budget;

/// Go `schedule.AbsoluteMinInterval`: a guard against a typo burning quota, not
/// a policy. The default is 60 minutes, so this floor locks nothing in.
pub const ABSOLUTE_MIN_INTERVAL_MINUTES: i64 = 10;

/// Go `schedule.Policy`: the resolved ceilings every schedule and claim is held to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Policy {
    pub min_interval_minutes: i64,
    pub per_run_tokens: i64,
    pub per_run_wall_seconds: i64,
    pub per_run_steps: i64,
    pub max_runs_per_schedule_day: i64,
    pub max_runs_global_day: i64,
    pub global_tokens_day: i64,
    pub global_tokens_week: i64,
    pub lifetime_tokens: i64,
    pub expiry_days: i64,
    pub max_schedules: i64,
    pub max_consecutive_fails: i64,
    pub max_repeat_parks: i64,
}

/// Go `schedule.DefaultPolicy`.
impl Default for Policy {
    fn default() -> Self {
        Self {
            min_interval_minutes: 60,
            per_run_tokens: 250_000,
            per_run_wall_seconds: 900,
            per_run_steps: 40,
            max_runs_per_schedule_day: 4,
            max_runs_global_day: 6,
            global_tokens_day: 1_200_000,
            global_tokens_week: 5_000_000,
            lifetime_tokens: 3_000_000,
            expiry_days: 30,
            max_schedules: 8,
            max_consecutive_fails: 3,
            max_repeat_parks: 3,
        }
    }
}

impl Policy {
    /// Go `schedule.DefaultPolicy`.
    pub fn defaults() -> Self {
        Self::default()
    }

    /// Go `Policy.MinInterval`: the hard floor always applies, whatever the layer said.
    pub fn min_interval(&self) -> Duration {
        let minutes = self.min_interval_minutes.max(ABSOLUTE_MIN_INTERVAL_MINUTES);
        Duration::from_secs(minutes as u64 * 60)
    }

    /// Go `Policy.Expiry`.
    pub fn expiry(&self) -> Duration {
        Duration::from_secs(self.expiry_days as u64 * 24 * 60 * 60)
    }

    /// Go `Policy.DefaultBudget`: what a new schedule gets when its creator states none.
    pub fn default_budget(&self) -> Budget {
        Budget {
            per_run_tokens: self.per_run_tokens,
            per_run_wall_sec: self.per_run_wall_seconds,
            per_run_steps: self.per_run_steps,
            max_runs_per_day: self.max_runs_per_schedule_day,
            lifetime_tokens: self.lifetime_tokens,
        }
    }

    /// Go `Policy.fits`: whether a schedule budget stays inside the ceilings.
    pub(super) fn fits(&self, b: &Budget) -> Result<(), Error> {
        let ceilings = [
            ("perRunTokens", b.per_run_tokens, self.per_run_tokens),
            (
                "perRunWallSec",
                b.per_run_wall_sec,
                self.per_run_wall_seconds,
            ),
            ("perRunSteps", b.per_run_steps, self.per_run_steps),
            (
                "maxRunsPerDay",
                b.max_runs_per_day,
                self.max_runs_per_schedule_day,
            ),
            ("lifetimeTokens", b.lifetime_tokens, self.lifetime_tokens),
        ];
        for (name, have, cap) in ceilings {
            if have <= 0 || have > cap {
                return Err(Error::Invalid {
                    detail: format!("budget {name} {have} is outside 1..{cap}"),
                });
            }
        }
        Ok(())
    }
}

/// Go `schedule.Overrides`: one configuration layer's optional values; `None`
/// means the layer never spoke. The keys belong to a `[schedule]` table, which
/// the caller reads — this crate has no TOML and must not gain one.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Overrides {
    pub min_interval_minutes: Option<i64>,
    pub per_run_tokens: Option<i64>,
    pub per_run_wall_seconds: Option<i64>,
    pub per_run_steps: Option<i64>,
    pub max_runs_per_schedule_day: Option<i64>,
    pub max_runs_global_day: Option<i64>,
    pub global_tokens_day: Option<i64>,
    pub global_tokens_week: Option<i64>,
    pub lifetime_tokens: Option<i64>,
    pub expiry_days: Option<i64>,
    pub max_schedules: Option<i64>,
    pub max_consecutive_fails: Option<i64>,
    pub max_repeat_parks: Option<i64>,
}

/// Go `schedule.Ignored`: a project-layer key that was dropped, and why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ignored {
    pub key: &'static str,
    pub reason: String,
}

/// One policy field and its two layer values. `raise` marks the field a
/// *minimum*: raising it tightens, lowering it loosens.
struct Field {
    key: &'static str,
    raise: bool,
    get: fn(&Policy) -> i64,
    set: fn(&mut Policy, i64),
    user: fn(&Overrides) -> Option<i64>,
    project: fn(&Overrides) -> Option<i64>,
}

const FIELDS: &[Field] = &[
    Field {
        key: "min_interval_minutes",
        raise: true,
        get: |p| p.min_interval_minutes,
        set: |p, v| p.min_interval_minutes = v,
        user: |o| o.min_interval_minutes,
        project: |o| o.min_interval_minutes,
    },
    Field {
        key: "per_run_tokens",
        raise: false,
        get: |p| p.per_run_tokens,
        set: |p, v| p.per_run_tokens = v,
        user: |o| o.per_run_tokens,
        project: |o| o.per_run_tokens,
    },
    Field {
        key: "per_run_wall_seconds",
        raise: false,
        get: |p| p.per_run_wall_seconds,
        set: |p, v| p.per_run_wall_seconds = v,
        user: |o| o.per_run_wall_seconds,
        project: |o| o.per_run_wall_seconds,
    },
    Field {
        key: "per_run_steps",
        raise: false,
        get: |p| p.per_run_steps,
        set: |p, v| p.per_run_steps = v,
        user: |o| o.per_run_steps,
        project: |o| o.per_run_steps,
    },
    Field {
        key: "max_runs_per_schedule_day",
        raise: false,
        get: |p| p.max_runs_per_schedule_day,
        set: |p, v| p.max_runs_per_schedule_day = v,
        user: |o| o.max_runs_per_schedule_day,
        project: |o| o.max_runs_per_schedule_day,
    },
    Field {
        key: "max_runs_global_day",
        raise: false,
        get: |p| p.max_runs_global_day,
        set: |p, v| p.max_runs_global_day = v,
        user: |o| o.max_runs_global_day,
        project: |o| o.max_runs_global_day,
    },
    Field {
        key: "tokens_per_day",
        raise: false,
        get: |p| p.global_tokens_day,
        set: |p, v| p.global_tokens_day = v,
        user: |o| o.global_tokens_day,
        project: |o| o.global_tokens_day,
    },
    Field {
        key: "tokens_per_week",
        raise: false,
        get: |p| p.global_tokens_week,
        set: |p, v| p.global_tokens_week = v,
        user: |o| o.global_tokens_week,
        project: |o| o.global_tokens_week,
    },
    Field {
        key: "lifetime_tokens",
        raise: false,
        get: |p| p.lifetime_tokens,
        set: |p, v| p.lifetime_tokens = v,
        user: |o| o.lifetime_tokens,
        project: |o| o.lifetime_tokens,
    },
    Field {
        key: "expiry_days",
        raise: false,
        get: |p| p.expiry_days,
        set: |p, v| p.expiry_days = v,
        user: |o| o.expiry_days,
        project: |o| o.expiry_days,
    },
    Field {
        key: "max_schedules",
        raise: false,
        get: |p| p.max_schedules,
        set: |p, v| p.max_schedules = v,
        user: |o| o.max_schedules,
        project: |o| o.max_schedules,
    },
    Field {
        key: "max_consecutive_failures",
        raise: false,
        get: |p| p.max_consecutive_fails,
        set: |p, v| p.max_consecutive_fails = v,
        user: |o| o.max_consecutive_fails,
        project: |o| o.max_consecutive_fails,
    },
    Field {
        key: "max_repeat_parks",
        raise: false,
        get: |p| p.max_repeat_parks,
        set: |p, v| p.max_repeat_parks = v,
        user: |o| o.max_repeat_parks,
        project: |o| o.max_repeat_parks,
    },
];

/// Go `schedule.Resolve`: the user layer applies over the defaults, then the
/// project layer may tighten the result. A project value that would loosen a
/// limit, or is not positive, is dropped and reported. A user interval under the
/// hard floor is clamped and reported; other bad user values are errors.
pub fn resolve(user: Overrides, project: Overrides) -> Result<(Policy, Vec<Ignored>), Error> {
    let mut policy = Policy::default();
    for f in FIELDS {
        if let Some(v) = (f.user)(&user) {
            if v <= 0 {
                return Err(Error::PolicyInvalid {
                    detail: format!("{} must be positive", f.key),
                });
            }
            (f.set)(&mut policy, v);
        }
    }
    let mut ignored: Vec<Ignored> = Vec::new();
    let floor = ABSOLUTE_MIN_INTERVAL_MINUTES;
    if policy.min_interval_minutes < floor {
        policy.min_interval_minutes = floor;
        ignored.push(Ignored {
            key: "min_interval_minutes",
            reason: format!("clamped to the {floor} minute hard floor"),
        });
    }
    for f in FIELDS {
        let Some(v) = (f.project)(&project) else {
            continue;
        };
        let current = (f.get)(&policy);
        if v <= 0 {
            ignored.push(Ignored {
                key: f.key,
                reason: "not positive".to_string(),
            });
        } else if (f.raise && v < current) || (!f.raise && v > current) {
            ignored.push(Ignored {
                key: f.key,
                reason: "project configuration cannot loosen this limit".to_string(),
            });
        } else {
            (f.set)(&mut policy, v);
        }
    }
    Ok((policy, ignored))
}
