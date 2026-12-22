//! Slot arithmetic, the dedup key, and the confirmed-content digest.

use std::path::Path;

use chrono::{DateTime, TimeZone, Timelike, Utc};
use reasonix_contract::gojson;
use sha2::{Digest as _, Sha256};

use super::error::Error;
use super::types::{Budget, Grant, Model, Schedule, Target, Trigger};
use super::wire::TriggerKind;
use crate::schedule::policy::Policy;

/// Go `schedule.MinAtLead`: how far ahead a one-shot must sit when created.
pub const MIN_AT_LEAD_SECONDS: i64 = 60;

/// Go `schedule.TriggerID`: the dedup key of one slot — the schedule and the
/// slot's Unix second, so the same slot names the same record in every zone.
pub fn trigger_id(schedule_id: &str, slot: DateTime<Utc>) -> String {
    format!("{schedule_id}/{}", slot.timestamp())
}

/// Go `schedule.Trigger.IsSlot`: is `slot` exactly a slot of this trigger.
/// Interval slots are `anchor + k*every` for `k >= 1`, so they never drift.
pub fn is_slot(t: &Trigger, slot: DateTime<Utc>) -> bool {
    if t.kind == TriggerKind::AT {
        return slot.timestamp() == t.at.timestamp();
    }
    if t.kind != TriggerKind::EVERY || t.every_sec <= 0 {
        return false;
    }
    let delta = slot.timestamp() - t.anchor.timestamp();
    delta >= t.every_sec && delta % t.every_sec == 0
}

/// Go `schedule.Trigger.LatestSlot`: the most recent slot at or before `now`.
/// Only the latest is returned, so a long absence yields one slot, not a backlog.
pub fn latest_slot(t: &Trigger, now: DateTime<Utc>) -> Option<DateTime<Utc>> {
    if t.kind == TriggerKind::AT {
        return if now < t.at { None } else { Some(t.at) };
    }
    if t.kind != TriggerKind::EVERY || t.every_sec <= 0 {
        return None;
    }
    let delta = now.timestamp() - t.anchor.timestamp();
    if delta < t.every_sec {
        return None;
    }
    let steps = delta / t.every_sec;
    Utc.timestamp_opt(t.anchor.timestamp() + steps * t.every_sec, 0)
        .single()
}

/// Go `schedule.Trigger.validate`.
pub(super) fn validate(t: &Trigger, p: &Policy, now: DateTime<Utc>) -> Result<(), Error> {
    if t.kind == TriggerKind::AT {
        if t.at < now + chrono::Duration::seconds(MIN_AT_LEAD_SECONDS) {
            return Err(Error::Invalid {
                detail: format!("at must be at least {MIN_AT_LEAD_SECONDS}s ahead"),
            });
        }
        return Ok(());
    }
    if t.kind == TriggerKind::EVERY {
        let min = p.min_interval();
        if t.every_sec < min.num_seconds() {
            return Err(Error::IntervalBelowFloor {
                detail: format!("every {}s, minimum {}s", t.every_sec, min.num_seconds()),
            });
        }
        return Ok(());
    }
    Err(Error::Invalid {
        detail: format!("unknown trigger kind {:?}", t.kind.as_str()),
    })
}

/// The canonical record of what a person agreed to, in Go's field order.
#[derive(serde::Serialize)]
struct Canonical<'a> {
    trigger: &'a Trigger,
    target: &'a Target,
    prompt: &'a str,
    model: &'a Model,
    grant: &'a Grant,
    budget: &'a Budget,
}

/// Go `schedule.Digest`: sha256 over everything a person confirmed. Expiry and
/// status stay out of it, because renewing or pausing is not a change of what
/// was agreed to.
pub fn digest(s: &Schedule) -> String {
    let canon = Canonical {
        trigger: &s.trigger,
        target: &s.target,
        prompt: &s.prompt.as_str(),
        model: &s.model,
        grant: &s.grant,
        budget: &s.budget,
    };
    let bytes = gojson::marshal(&canon).unwrap_or_else(|_| String::new());
    hex_sha256(bytes.as_bytes())
}

pub(super) fn hex_sha256(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    let out = hasher.finalize();
    let mut hex = String::with_capacity(out.len() * 2);
    for byte in out {
        hex.push_str(&format!("{byte:02x}"));
    }
    hex
}

/// Go's `filepath.IsAbs`, for the workspace and read-root checks.
pub(super) fn is_absolute(path: &str) -> bool {
    !path.is_empty() && Path::new(path).is_absolute()
}

/// Go's `time.Time.Truncate(time.Second)` in UTC.
pub(super) fn truncate_second(value: DateTime<Utc>) -> DateTime<Utc> {
    value.with_nanosecond(0).unwrap_or(value)
}
