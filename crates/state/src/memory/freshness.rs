use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};

use super::model::{FactType, Memory, Volatility, present_memory_time};

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Freshness {
    #[default]
    Fresh,
    Current,
    Stale,
    Expired,
}

impl Freshness {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Fresh => "fresh",
            Self::Current => "current",
            Self::Stale => "stale",
            Self::Expired => "expired",
        }
    }
}

pub fn freshness_for(memory: &Memory, now: DateTime<Utc>) -> Freshness {
    if memory
        .expires_at
        .filter(present_memory_time)
        .is_some_and(|expiry| now > expiry)
    {
        return Freshness::Expired;
    }
    let mut updated = memory
        .updated_at
        .filter(present_memory_time)
        .or_else(|| memory.created_at.filter(present_memory_time));
    if let Some(verified) = memory.last_verified_at.filter(present_memory_time)
        && updated.is_none_or(|time| verified > time)
    {
        updated = Some(verified);
    }
    let Some(updated) = updated.filter(|time| *time <= now) else {
        return Freshness::Current;
    };
    let Some((fresh, current, evergreen)) = freshness_windows(memory) else {
        return Freshness::Fresh;
    };
    if evergreen {
        return Freshness::Fresh;
    }
    let age = now.signed_duration_since(updated);
    if age <= fresh {
        Freshness::Fresh
    } else if age <= current {
        Freshness::Current
    } else {
        Freshness::Stale
    }
}

fn freshness_windows(memory: &Memory) -> Option<(Duration, Duration, bool)> {
    match memory.volatility {
        Some(Volatility::Evergreen) => Some((Duration::zero(), Duration::zero(), true)),
        Some(Volatility::Stable) => Some((Duration::days(90), Duration::days(365), false)),
        Some(Volatility::Volatile) => Some((Duration::days(7), Duration::days(30), false)),
        None => match memory.fact_type {
            FactType::Reference => Some((Duration::days(14), Duration::days(45), false)),
            FactType::User | FactType::Feedback => {
                Some((Duration::days(90), Duration::days(365), false))
            }
            _ => Some((Duration::days(30), Duration::days(180), false)),
        },
    }
}
