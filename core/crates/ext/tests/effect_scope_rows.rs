//! EXT-027 caller context half: the release context the Go kernel threads
//! through every `Dispose`/`Compensate` closure and the scope's dispose entry
//! point (contract §18.10). A waiting release consults the context, so an
//! expired deadline turns the wait into a named failure instead of hanging;
//! one effect's failure never skips the rest.

use reasonix_ext::effectscope::{DisposeContext, Effect, EffectClass, EffectScope};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

/// A release that records it ran, then reports the context's stop reason if it
/// has stopped. The observation is what the assertion rides on: the closure the
/// test built reports its own view of the context, not a global the test
/// guessed at.
fn observing_disposer(
    hits: &Arc<AtomicUsize>,
    observed_stopped: &Arc<std::sync::Mutex<Vec<bool>>>,
) -> reasonix_ext::effectscope::Disposer {
    let hits = Arc::clone(hits);
    let observed_stopped = Arc::clone(observed_stopped);
    Box::new(move |ctx: &DisposeContext| {
        hits.fetch_add(1, Ordering::Relaxed);
        observed_stopped
            .lock()
            .expect("observation lock")
            .push(ctx.stopped());
        match ctx.stop_reason() {
            Some(reason) => Err(reason.to_owned()),
            None => Ok(()),
        }
    })
}

#[test]
fn an_expired_deadline_names_the_effect_in_the_joined_error() {
    let hits = Arc::new(AtomicUsize::new(0));
    let observed = Arc::new(std::sync::Mutex::new(Vec::new()));
    let mut scope = EffectScope::new(1);
    scope
        .track(Effect {
            dispose: Some(observing_disposer(&hits, &observed)),
            ..Effect::new("provider-stream:dead", EffectClass::Cancelable)
        })
        .expect("effect tracked");

    let expired = DisposeContext::with_deadline(Instant::now() - Duration::from_millis(1));
    let err = scope
        .dispose(&expired)
        .expect_err("the expired deadline fails the wait");

    assert_eq!(
        hits.load(Ordering::Relaxed),
        1,
        "the release ran before it failed"
    );
    assert_eq!(
        *observed.lock().expect("observation lock"),
        vec![true],
        "the closure consulted the expired context"
    );
    let message = err.to_string();
    assert!(
        message.contains("dispose provider-stream:dead:"),
        "the joined error names the effect: {message}"
    );
    assert!(
        message.contains("extension: release deadline expired"),
        "the joined error names the deadline reason: {message}"
    );
}

#[test]
fn a_live_deadline_lets_the_release_finish_normally() {
    let hits = Arc::new(AtomicUsize::new(0));
    let observed = Arc::new(std::sync::Mutex::new(Vec::new()));
    let mut scope = EffectScope::new(2);
    scope
        .track(Effect {
            dispose: Some(observing_disposer(&hits, &observed)),
            ..Effect::new("bg:warm", EffectClass::Cancelable)
        })
        .expect("effect tracked");

    let live = DisposeContext::with_deadline(Instant::now() + Duration::from_secs(3_600));
    scope
        .dispose(&live)
        .expect("a live deadline lets the release finish");

    assert_eq!(hits.load(Ordering::Relaxed), 1);
    assert_eq!(
        *observed.lock().expect("observation lock"),
        vec![false],
        "the closure saw an unstopped context"
    );
}

#[test]
fn the_remaining_effects_still_release_after_an_interrupted_release() {
    let order = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let head_observed = Arc::new(AtomicUsize::new(0));
    let head_seen = Arc::clone(&head_observed);
    let tail_seen = {
        let order = Arc::clone(&order);
        move |_ctx: &DisposeContext| {
            order.lock().expect("order lock").push("tail".to_owned());
            Ok(())
        }
    };
    let head_dispose = {
        let order = Arc::clone(&order);
        move |ctx: &DisposeContext| {
            head_seen.fetch_add(1, Ordering::Relaxed);
            order.lock().expect("order lock").push("head".to_owned());
            match ctx.stop_reason() {
                Some(reason) => Err(reason.to_owned()),
                None => Ok(()),
            }
        }
    };

    let mut scope = EffectScope::new(3);
    scope
        .track(Effect {
            dispose: Some(Box::new(tail_seen)),
            ..Effect::new("event-sub:tail", EffectClass::Reversible)
        })
        .expect("tail tracked");
    scope
        .track(Effect {
            dispose: Some(Box::new(head_dispose)),
            ..Effect::new("bg:head", EffectClass::Cancelable)
        })
        .expect("head tracked");

    let cancelled = DisposeContext::cancelled();
    let err = scope
        .dispose(&cancelled)
        .expect_err("the interrupted release reports its failure");

    assert_eq!(head_observed.load(Ordering::Relaxed), 1);
    assert_eq!(
        *order.lock().expect("order lock"),
        vec!["head", "tail"],
        "the later-registered head releases first, and the tail still releases"
    );
    let message = err.to_string();
    assert!(
        message.contains("dispose bg:head:"),
        "the joined error names the interrupted effect: {message}"
    );
    assert!(
        !message.contains("event-sub:tail"),
        "the tail released cleanly and must not appear in the error: {message}"
    );
}
