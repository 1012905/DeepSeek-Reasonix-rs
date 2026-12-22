//! Go-compatible JSON names, string wire vocabularies, and the time codec.

use std::borrow::Cow;
use std::fmt;

use chrono::{DateTime, SecondsFormat, TimeZone, Utc};
use serde::de::Error as _;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// Declares one Go string-valued enumeration as an open wire name.
///
/// Unknown spellings survive a load: Go's `encoding/json` accepts any string,
/// and a manifest written by a newer build must read back rather than be
/// quarantined, which would pause every schedule on the machine.
macro_rules! wire_name {
    ($name:ident, $label:literal { $($field:ident : $value:literal),* $(,)? }) => {
        #[doc = $label]
        #[derive(Debug, Clone, PartialEq, Eq, Hash)]
        pub struct $name(Cow<'static, str>);

        impl $name {
            $(pub const $field: $name = $name::literal($value);)*

            pub const fn literal(value: &'static str) -> Self {
                Self(Cow::Borrowed(value))
            }

            pub fn new(value: impl Into<String>) -> Self {
                Self(Cow::Owned(value.into()))
            }

            pub fn as_str(&self) -> &str {
                self.0.as_ref()
            }

            pub fn is_empty(&self) -> bool {
                self.0.is_empty()
            }
        }

        impl Default for $name {
            fn default() -> Self {
                Self(Cow::Borrowed(""))
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(self.as_str())
            }
        }

        impl Serialize for $name {
            fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
            where
                S: Serializer,
            {
                serializer.serialize_str(self.as_str())
            }
        }

        impl<'de> Deserialize<'de> for $name {
            fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
            where
                D: Deserializer<'de>,
            {
                Ok(Self(Cow::Owned(
                    Option::<String>::deserialize(deserializer)?.unwrap_or_default(),
                )))
            }
        }
    };
}

/// Go's `time.Time{}`: the zero value a missing or empty field decodes to.
pub(crate) fn zero_time() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(1, 1, 1, 0, 0, 0)
        .single()
        .expect("the Go zero time is representable")
}

pub(crate) fn is_zero_time(value: &DateTime<Utc>) -> bool {
    *value == zero_time()
}

/// Go `time.Time` JSON form: RFC 3339 with a trailing-zero-trimmed fraction.
fn format_time(value: DateTime<Utc>) -> String {
    let seconds = value.to_rfc3339_opts(SecondsFormat::Secs, true);
    let nanos = value.timestamp_subsec_nanos();
    if nanos == 0 {
        return seconds;
    }
    let mut fraction = format!("{nanos:09}");
    while fraction.ends_with('0') {
        fraction.pop();
    }
    let split = seconds.len() - 1;
    format!("{}.{fraction}{}", &seconds[..split], &seconds[split..])
}

pub(crate) fn serialize_time<S>(value: &DateTime<Utc>, serializer: S) -> Result<S::Ok, S::Error>
where
    S: Serializer,
{
    serializer.serialize_str(&format_time(*value))
}

/// Go's decode of a `time.Time`: a missing key, `null`, or `""` is the zero time.
pub(crate) fn deserialize_time<'de, D>(deserializer: D) -> Result<DateTime<Utc>, D::Error>
where
    D: Deserializer<'de>,
{
    let raw = Option::<String>::deserialize(deserializer)?;
    match raw.as_deref() {
        None | Some("") => Ok(zero_time()),
        Some(text) => DateTime::parse_from_rfc3339(text)
            .map(|value| value.with_timezone(&Utc))
            .map_err(|source| {
                D::Error::custom(format!("{text:?} is not an RFC 3339 time: {source}"))
            }),
    }
}

wire_name!(TriggerKind, "Go `schedule.TriggerKind`." {
    AT: "at",
    EVERY: "every",
});

wire_name!(Status, "Go `schedule.Status`." {
    ACTIVE: "active",
    PAUSED: "paused",
    EXPIRED: "expired",
    CIRCUIT_OPEN: "circuit-open",
});

wire_name!(RunState, "Go `schedule.RunState`." {
    CLAIMED: "claimed",
    RUNNING: "running",
    SUCCEEDED: "succeeded",
    FAILED: "failed",
    BLOCKED: "blocked",
    BUDGET_STOPPED: "budget_stopped",
    INTERRUPTED: "interrupted",
    SKIPPED: "skipped",
});

wire_name!(PauseReason, "Go `schedule.PauseReason`: a typed code, never prose." {
    USER: "user",
    CORRUPT: "corrupt",
    BREAKER: "breaker",
    LIFETIME: "lifetime_budget",
    FAILURES: "consecutive_failures",
});

wire_name!(SkipReason, "Go `schedule.SkipReason`." {
    MISSED: "missed",
    LEASE_HELD: "lease_held",
    BUDGET_WINDOW: "budget_window",
    CONCURRENCY: "concurrency",
});

impl RunState {
    /// Go's states that settle a run: `Finish` refuses any other.
    pub fn settles(&self) -> bool {
        self == &Self::SUCCEEDED
            || self == &Self::FAILED
            || self == &Self::BLOCKED
            || self == &Self::BUDGET_STOPPED
            || self == &Self::INTERRUPTED
    }
}

/// Go `schedule.ConfirmedByHuman`.
pub const CONFIRMED_BY_HUMAN: &str = "human-frontend";
/// Go `schedule.ConfirmedViaTerminal`.
pub const CONFIRMED_VIA_TERMINAL: &str = "terminal";
