use chrono::{Duration, TimeZone, Utc};

use super::model::present_memory_time;
use super::{FactType, Freshness, Memory, Volatility, freshness_for};

fn now() -> chrono::DateTime<Utc> {
    Utc.timestamp_opt(1_800_000_000, 0).unwrap()
}

fn aged(age: Duration, fact_type: FactType, volatility: Option<Volatility>) -> Memory {
    Memory {
        fact_type,
        volatility,
        updated_at: Some(now() - age),
        ..Memory::default()
    }
}

#[test]
fn freshness_windows_are_inclusive_at_both_boundaries() {
    let cases = [
        (FactType::Project, None, 30, 180),
        (FactType::Constraint, None, 30, 180),
        (FactType::Reference, None, 14, 45),
        (FactType::User, None, 90, 365),
        (FactType::Feedback, None, 90, 365),
        (FactType::Project, Some(Volatility::Stable), 90, 365),
        (FactType::Project, Some(Volatility::Volatile), 7, 30),
    ];
    for (fact_type, volatility, fresh_days, current_days) in cases {
        let fresh = Duration::days(fresh_days);
        let current = Duration::days(current_days);
        assert_eq!(
            freshness_for(
                &aged(fresh - Duration::nanoseconds(1), fact_type, volatility),
                now()
            ),
            Freshness::Fresh,
            "fresh window: {fact_type:?} {volatility:?}"
        );
        assert_eq!(
            freshness_for(&aged(fresh, fact_type, volatility), now()),
            Freshness::Fresh,
            "fresh boundary: {fact_type:?} {volatility:?}"
        );
        assert_eq!(
            freshness_for(
                &aged(fresh + Duration::nanoseconds(1), fact_type, volatility),
                now()
            ),
            Freshness::Current,
            "past fresh boundary: {fact_type:?} {volatility:?}"
        );
        assert_eq!(
            freshness_for(&aged(current, fact_type, volatility), now()),
            Freshness::Current,
            "current boundary: {fact_type:?} {volatility:?}"
        );
        assert_eq!(
            freshness_for(
                &aged(current + Duration::nanoseconds(1), fact_type, volatility),
                now()
            ),
            Freshness::Stale,
            "past current boundary: {fact_type:?} {volatility:?}"
        );
    }
}

#[test]
fn freshness_uses_created_then_latest_verification_anchor() {
    let mut memory = Memory {
        created_at: Some(now() - Duration::days(200)),
        ..Memory::default()
    };
    assert_eq!(freshness_for(&memory, now()), Freshness::Stale);
    memory.updated_at = Some(now() - Duration::days(100));
    assert_eq!(freshness_for(&memory, now()), Freshness::Current);
    memory.last_verified_at = Some(now() - Duration::days(1));
    assert_eq!(freshness_for(&memory, now()), Freshness::Fresh);
    memory.last_verified_at = Some(now() - Duration::days(300));
    assert_eq!(freshness_for(&memory, now()), Freshness::Current);
}

#[test]
fn freshness_handles_zero_future_and_evergreen_anchors() {
    let zero = Utc.timestamp_opt(-62_135_596_800, 0).unwrap();
    let mut memory = Memory {
        updated_at: Some(zero),
        volatility: Some(Volatility::Evergreen),
        ..Memory::default()
    };
    assert_eq!(freshness_for(&memory, now()), Freshness::Current);
    memory.updated_at = Some(now() + Duration::days(1));
    assert_eq!(freshness_for(&memory, now()), Freshness::Current);
    memory.updated_at = Some(now() - Duration::days(10_000));
    assert_eq!(freshness_for(&memory, now()), Freshness::Fresh);
}

#[test]
fn freshness_expiry_is_strict_and_precedes_aging() {
    let mut memory = aged(Duration::days(1_000), FactType::Project, None);
    memory.expires_at = Some(now());
    assert_eq!(freshness_for(&memory, now()), Freshness::Stale);
    memory.expires_at = Some(now() - Duration::nanoseconds(1));
    assert_eq!(freshness_for(&memory, now()), Freshness::Expired);
    memory.volatility = Some(Volatility::Evergreen);
    memory.updated_at = Some(now());
    assert_eq!(freshness_for(&memory, now()), Freshness::Expired);
    memory.expires_at = Some(zero_time());
    assert_eq!(freshness_for(&memory, now()), Freshness::Fresh);
}

fn zero_time() -> chrono::DateTime<Utc> {
    Utc.timestamp_opt(-62_135_596_800, 0).unwrap()
}

#[test]
fn freshness_names_are_stable_and_go_zero_is_not_present() {
    assert_eq!(Freshness::Fresh.as_str(), "fresh");
    assert_eq!(Freshness::Current.as_str(), "current");
    assert_eq!(Freshness::Stale.as_str(), "stale");
    assert_eq!(Freshness::Expired.as_str(), "expired");
    assert!(!present_memory_time(&zero_time()));
}
