use chrono::{DateTime, Duration, TimeDelta, Utc};
use serde::{Deserialize, Serialize};

use super::model::{Memory, present_memory_time};

pub const RETENTION_CLEAR_MIN: f64 = 0.6;
pub const RETENTION_FADED_MAX: f64 = 0.2;
pub const FADED_WEIGHT_FLOOR: f64 = 0.35;
pub const NEW_FACT_WINDOW: Duration = Duration::days(14);

const NANOS_PER_HOUR: i64 = 3_600_000_000_000;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RetentionState {
    #[default]
    Clear,
    Fuzzy,
    Faded,
}

impl RetentionState {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Clear => "clear",
            Self::Fuzzy => "fuzzy",
            Self::Faded => "faded",
        }
    }
}

impl std::fmt::Display for RetentionState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

pub fn retention_state(retention: f64) -> RetentionState {
    if retention >= RETENTION_CLEAR_MIN {
        RetentionState::Clear
    } else if retention >= RETENTION_FADED_MAX {
        RetentionState::Fuzzy
    } else {
        RetentionState::Faded
    }
}

pub fn retention_weight(retention: f64) -> f64 {
    if retention >= RETENTION_CLEAR_MIN {
        return 1.0;
    }
    if retention.is_nan() {
        return f64::NAN;
    }
    (retention / RETENTION_CLEAR_MIN).max(FADED_WEIGHT_FLOOR)
}

pub(crate) fn retention_anchor(memory: &Memory) -> Option<DateTime<Utc>> {
    let mut anchor = memory.last_used_at.filter(present_memory_time);
    for candidate in [
        memory.last_verified_at,
        memory.updated_at,
        memory.created_at,
    ] {
        let candidate = candidate.filter(present_memory_time);
        if candidate.is_some_and(|time| anchor.is_none_or(|current| time > current)) {
            anchor = candidate;
        }
    }
    anchor
}

pub(crate) fn go_age_days(now: DateTime<Utc>, anchor: DateTime<Utc>) -> f64 {
    let age = now.signed_duration_since(anchor);
    let nanos = age.num_nanoseconds().unwrap_or_else(|| {
        if age < TimeDelta::zero() {
            i64::MIN
        } else {
            i64::MAX
        }
    });
    let hours = nanos / NANOS_PER_HOUR;
    let remainder = nanos % NANOS_PER_HOUR;
    (hours as f64 + remainder as f64 / NANOS_PER_HOUR as f64) / 24.0
}

impl Memory {
    pub fn retention(&self, now: DateTime<Utc>) -> f64 {
        if self.no_decay() {
            return 1.0;
        }
        let Some(anchor) = retention_anchor(self) else {
            return 1.0;
        };
        let days = go_age_days(now, anchor);
        if days <= 0.0 {
            return 1.0;
        }
        (-days / self.strength_days()).exp()
    }

    pub fn retention_state(&self, now: DateTime<Utc>) -> RetentionState {
        retention_state(self.retention(now))
    }

    pub fn awaiting_review(&self, now: DateTime<Utc>) -> bool {
        self.reviewed_at.filter(present_memory_time).is_none()
            && self
                .created_at
                .filter(present_memory_time)
                .is_some_and(|created| now.signed_duration_since(created) < NEW_FACT_WINDOW)
    }

    pub fn clear_for_days(&self, now: DateTime<Utc>) -> i64 {
        if self.no_decay() {
            return 0;
        }
        let anchor = retention_anchor(self).unwrap_or(now);
        let left =
            self.strength_days() * (1.0 / RETENTION_CLEAR_MIN).ln() - go_age_days(now, anchor);
        if left <= 0.0 {
            return 0;
        }
        left.ceil().clamp(0.0, i64::MAX as f64) as i64
    }
}
