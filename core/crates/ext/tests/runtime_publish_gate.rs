//! The publish gate's drain discipline (contract §18.2): one published
//! generation, bounded drains, and the receipts a timed-out drain leaves.

use reasonix_ext::runtime::{
    DEFAULT_EXPIRED_GENERATION_LIMIT, DrainTimeoutError, ManualClock, PublishGate, await_ready,
    default_publish_gate, fire_drain_cancels, register_drain_cancel,
};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

/// A generation no other case of this file touches, so the shared compatibility
/// gate can be exercised without another test's markers moving under it.
fn compat_generation() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(700_000);
    NEXT.fetch_add(1, Ordering::SeqCst) + 1
}

fn gated(ttl_ms: i64) -> (PublishGate, Arc<ManualClock>) {
    let clock = Arc::new(ManualClock::new(1_000));
    let gate = PublishGate::new()
        .with_drain_ttl(ttl_ms)
        .with_clock(Arc::clone(&clock) as Arc<dyn reasonix_ext::runtime::Clock>);
    (gate, clock)
}

#[test]
fn publishing_moves_the_older_generation_into_drain_and_refuses_its_new_work() {
    let (gate, clock) = gated(30_000);
    assert_eq!(gate.published(), 0);
    assert!(
        gate.admit_new_work(1),
        "before the first publish nothing refuses"
    );
    gate.publish(2);
    gate.publish(3);
    assert_eq!(gate.published(), 3);
    assert_eq!(gate.draining_generations(), vec![2]);
    assert!(
        !gate.admit_new_work(2),
        "a draining generation takes no new turn"
    );
    assert!(gate.admit_new_work(3));
    clock.advance(1);
    gate.publish(3);
    assert_eq!(
        gate.draining_generations(),
        vec![2],
        "the same publish is a no-op"
    );
    assert_eq!(gate.metrics().publishes(), 2);
}

#[test]
fn an_unpublished_activation_that_failed_drains_without_moving_the_pointer() {
    let (gate, _) = gated(30_000);
    gate.publish(5);
    gate.begin_drain(6);
    assert_eq!(gate.published(), 5);
    assert!(gate.is_draining(6));
    assert!(!gate.admit_new_work(6));
    assert_eq!(gate.metrics().drains(), 1);
}

#[test]
fn a_republished_generation_clears_its_expired_marker_and_is_stale_only_below() {
    let (gate, _) = gated(10);
    gate.publish(4);
    gate.force_expire_drain(3);
    assert!(!gate.is_stale(4));
    assert!(gate.is_stale(3));
    assert!(!gate.is_stale(5), "a newer generation is not stale");
    assert!(!gate.is_stale(0), "zero means unknown, never stale");
    gate.publish(3);
    assert_eq!(gate.published(), 3);
    assert!(!gate.is_stale(3));
    assert!(!gate.is_draining(3));
}

#[test]
fn a_drain_past_its_ttl_is_swept_and_recorded_as_irreversible() {
    let (gate, clock) = gated(500);
    gate.publish(2);
    gate.publish(3);
    assert!(
        gate.sweep_expired_drains().is_empty(),
        "the drain is still young"
    );
    clock.advance(500);
    let expired = gate.sweep_and_force_expire();
    assert_eq!(expired, vec![2]);
    assert!(gate.draining_generations().is_empty());
    let ledger = gate.receipts();
    let recorded = ledger.lock().expect("ledger lock");
    let receipt = recorded
        .get("drain-timeout-2")
        .expect("the timeout left evidence");
    assert_eq!(receipt.generation, 2);
    assert_eq!(receipt.compensation_status, "not_applicable");
    assert_eq!(
        receipt.error,
        DrainTimeoutError { generation: 2 }.to_string()
    );
    assert_eq!(
        receipt.error, "extension: generation 2 drain timed out",
        "the model reads the generation it must cite"
    );
    assert_eq!(
        recorded.assess_recoverability(2).blocking,
        Vec::<String>::new()
    );
    assert!(recorded.assess_recoverability(2).has_irreversible);
    assert_eq!(gate.metrics().drains(), 1);
}

#[test]
fn a_cancel_registered_for_an_expired_generation_fires_at_once() {
    let (gate, _) = gated(100);
    gate.publish(2);
    gate.publish(9);
    gate.force_expire_drain(2);
    let fired = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&fired);
    let guard = gate.register_drain_cancel(2, move || {
        counter.fetch_add(1, Ordering::SeqCst);
    });
    assert!(guard.is_none(), "there is nothing left to cancel for it");
    assert_eq!(fired.load(Ordering::SeqCst), 1);
}

#[test]
fn a_cancel_below_the_published_generation_with_no_marker_left_is_already_stale() {
    let (gate, _) = gated(1);
    // Force-expiring past bounded retention drops the oldest markers, so
    // generation 2 is left with neither a drain nor an expiry entry.
    for generation in 2..=(DEFAULT_EXPIRED_GENERATION_LIMIT as u64 + 10) {
        gate.begin_drain(generation);
        gate.force_expire_drain(generation);
    }
    gate.publish(400);
    let fired = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&fired);
    let guard = gate.register_drain_cancel(2, move || {
        counter.fetch_add(1, Ordering::SeqCst);
    });
    assert!(guard.is_none());
    assert_eq!(
        fired.load(Ordering::SeqCst),
        1,
        "monotonic generation IDs make a late lower registration provably stale"
    );
}

#[test]
fn a_cancel_fires_once_on_force_expire_and_withdrawing_it_earlier_silences_it() {
    let (gate, _) = gated(30_000);
    let fired = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&fired);
    let kept = gate
        .register_drain_cancel(4, move || {
            counter.fetch_add(1, Ordering::SeqCst);
        })
        .expect("generation 4 is draining");
    let withdrawn = Arc::new(AtomicUsize::new(0));
    let dropped = Arc::clone(&withdrawn);
    let guard = gate
        .register_drain_cancel(4, move || {
            dropped.fetch_add(1, Ordering::SeqCst);
        })
        .expect("generation 4 is draining");
    guard.unregister();
    gate.begin_drain(4);
    gate.fire_drain_cancels(4);
    assert_eq!(fired.load(Ordering::SeqCst), 1);
    assert_eq!(withdrawn.load(Ordering::SeqCst), 0);
    gate.fire_drain_cancels(4);
    assert_eq!(
        fired.load(Ordering::SeqCst),
        1,
        "a callback runs once, not once per sweep"
    );
    drop(kept);
    gate.fire_drain_cancels(4);
    assert_eq!(
        fired.load(Ordering::SeqCst),
        1,
        "dropping withdrew the survivor"
    );
}

#[test]
fn stale_traffic_is_dropped_counted_and_reported_with_its_surface() {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&seen);
    let (gate, _) = gated(30_000);
    let gate = gate.on_stale(move |generation, kind| {
        sink.lock()
            .expect("sink lock")
            .push((generation, kind.to_owned()));
    });
    gate.publish(5);
    assert!(!gate.drop_stale(5, "ui"));
    assert!(gate.drop_stale(4, "stream"));
    assert!(gate.drop_stale(3, "tool_call"));
    assert_eq!(
        *seen.lock().expect("sink lock"),
        vec![(4u64, "stream".to_owned()), (3u64, "tool_call".to_owned())]
    );
    assert_eq!(gate.metrics().stale_drops(), 2);
}

#[test]
fn one_coalesced_watcher_expires_a_drain_without_an_explicit_sweep() {
    let gate = PublishGate::new().with_drain_ttl(20);
    gate.publish(1);
    gate.publish(2);
    let fired = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&fired);
    let _kept = gate
        .register_drain_cancel(1, move || {
            counter.fetch_add(1, Ordering::SeqCst);
        })
        .expect("generation 1 is draining");
    gate.schedule_drain_watch();
    gate.schedule_drain_watch();
    for _ in 0..200 {
        if fired.load(Ordering::SeqCst) == 1 {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert_eq!(
        fired.load(Ordering::SeqCst),
        1,
        "the watcher force-expired it"
    );
    assert!(gate.draining_generations().is_empty());
    assert_eq!(
        gate.receipts()
            .lock()
            .expect("ledger lock")
            .get("drain-timeout-1")
            .map(|r| r.generation),
        Some(1)
    );
}

#[test]
fn publish_gates_on_component_readiness() {
    let (sender, receiver) = std::sync::mpsc::channel();
    assert!(
        await_ready(None, None).is_ok(),
        "no seam means nothing to wait for"
    );
    assert!(await_ready(Some(receiver), Some(std::time::Duration::from_millis(10))).is_err());
    let (second, listener) = std::sync::mpsc::channel();
    let waiter = std::thread::spawn(move || await_ready(Some(listener), None));
    drop(second);
    assert!(waiter.join().expect("waiter ran").is_ok());
    drop(sender);
}

#[test]
fn the_compat_gate_is_the_default_owner_gate() {
    assert!(
        Arc::ptr_eq(
            &default_publish_gate(),
            reasonix_ext::runtime_owner::default_runtime_owner().gate()
        ),
        "a caller that never bound an owner shares exactly one gate"
    );
    let published = default_publish_gate().published();
    assert!(
        reasonix_ext::runtime_owner::select_runtime_owner(None).fell_back,
        "the compat path is observable as a fallback"
    );
    assert!(
        !reasonix_ext::runtime_owner::select_runtime_owner(Some(
            reasonix_ext::runtime_owner::default_runtime_owner()
        ))
        .fell_back
    );
    assert_eq!(default_publish_gate().published(), published);
}

#[test]
fn a_package_level_cancel_fires_once_on_the_compat_gate() {
    let generation = compat_generation();
    let fired = Arc::new(AtomicUsize::new(0));
    let seen = Arc::clone(&fired);
    let guard = register_drain_cancel(generation, move || {
        seen.fetch_add(1, Ordering::SeqCst);
    });
    assert!(
        guard.is_some(),
        "a generation with no marker left keeps its callback"
    );
    fire_drain_cancels(generation);
    assert_eq!(fired.load(Ordering::SeqCst), 1);
    fire_drain_cancels(generation);
    assert_eq!(
        fired.load(Ordering::SeqCst),
        1,
        "firing clears the callbacks"
    );
}

#[test]
fn a_compat_cancel_for_an_expired_generation_fires_at_once() {
    let generation = compat_generation();
    fire_drain_cancels(generation);
    let fired = Arc::new(AtomicUsize::new(0));
    let seen = Arc::clone(&fired);
    let guard = register_drain_cancel(generation, move || {
        seen.fetch_add(1, Ordering::SeqCst);
    });
    assert!(
        guard.is_none(),
        "nothing is retained for a stale generation"
    );
    assert_eq!(fired.load(Ordering::SeqCst), 1);
}

#[test]
fn withdrawing_a_compat_cancel_silences_it() {
    let generation = compat_generation();
    let fired = Arc::new(AtomicUsize::new(0));
    let seen = Arc::clone(&fired);
    let guard = register_drain_cancel(generation, move || {
        seen.fetch_add(1, Ordering::SeqCst);
    });
    drop(guard.expect("registered"));
    fire_drain_cancels(generation);
    assert_eq!(fired.load(Ordering::SeqCst), 0);
}
