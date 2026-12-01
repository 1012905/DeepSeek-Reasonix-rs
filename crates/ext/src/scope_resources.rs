//! Scope resources (contract §18.12): the fixed-effect-ID registrations every
//! live resource of a generation uses, so a dispose reverses them in the order
//! they arrived and leaves none behind.

use crate::effectscope::{Disposer, Effect, EffectClass, EffectScope};

/// Stops further work; the release waits for delivery to finish separately.
pub type Canceller = Box<dyn FnMut() + Send>;

/// Registers an MCP client or transport closer as a reversible effect. A scope
/// or a client that is not there yet tracks nothing: an absent resource has no
/// release to run.
pub fn track_mcp_client(
    scope: Option<&mut EffectScope>,
    server_name: &str,
    closer: Option<Disposer>,
) -> Result<(), crate::effectscope::TrackError> {
    let (Some(scope), Some(mut closer)) = (scope, closer) else {
        return Ok(());
    };
    scope.track(Effect {
        dispose: Some(Box::new(move |ctx| closer(ctx))),
        ..owned(
            format!("mcp-client:{server_name}"),
            "mcp",
            EffectClass::Reversible,
        )
    })
}

/// Adapts a plain teardown closure to a closer that cannot fail, for call sites
/// whose resource has no error to report.
pub fn func_closer(f: impl Fn() + Send + 'static) -> Disposer {
    Box::new(move |_ctx| {
        f();
        Ok(())
    })
}

/// Registers a UI hub binding. The hub itself may be reused across generations,
/// so releasing the binding never closes it.
pub fn track_ui_hub(
    scope: Option<&mut EffectScope>,
    generation: u64,
) -> Result<(), crate::effectscope::TrackError> {
    let Some(scope) = scope else {
        return Ok(());
    };
    scope.track(Effect {
        dispose: Some(Box::new(|_ctx| Ok(()))),
        component: "extension-ui".to_owned(),
        ..owned(
            format!("ui-hub-gen-{generation}"),
            "uihub",
            EffectClass::Reversible,
        )
    })
}

/// Registers a cancelable provider stream, so its release stops delivery and
/// then waits for the background work the caller supplies.
pub fn track_provider_stream(
    scope: Option<&mut EffectScope>,
    stream_id: &str,
    cancel: Option<Canceller>,
    wait: Option<Disposer>,
) -> Result<(), crate::effectscope::TrackError> {
    track_cancelable(
        scope,
        format!("provider-stream:{stream_id}"),
        "providerext",
        cancel,
        wait,
    )
}

/// Registers a filesystem or config watcher.
pub fn track_watcher(
    scope: Option<&mut EffectScope>,
    id: &str,
    stop: Option<Disposer>,
) -> Result<(), crate::effectscope::TrackError> {
    let (Some(scope), Some(mut stop)) = (scope, stop) else {
        return Ok(());
    };
    scope.track(Effect {
        dispose: Some(Box::new(move |ctx| stop(ctx))),
        ..owned(format!("watcher:{id}"), "watcher", EffectClass::Reversible)
    })
}

/// Registers an event subscription teardown.
pub fn track_event_subscription(
    scope: Option<&mut EffectScope>,
    id: &str,
    unsubscribe: Option<Disposer>,
) -> Result<(), crate::effectscope::TrackError> {
    let (Some(scope), Some(mut unsubscribe)) = (scope, unsubscribe) else {
        return Ok(());
    };
    scope.track(Effect {
        dispose: Some(Box::new(move |ctx| unsubscribe(ctx))),
        ..owned(format!("event-sub:{id}"), "events", EffectClass::Reversible)
    })
}

/// Registers cancelable background work.
pub fn track_background_job(
    scope: Option<&mut EffectScope>,
    id: &str,
    cancel: Option<Canceller>,
    wait: Option<Disposer>,
) -> Result<(), crate::effectscope::TrackError> {
    track_cancelable(scope, format!("bg:{id}"), "background", cancel, wait)
}

/// Registers a controller cleanup callback.
pub fn track_controller_cleanup(
    scope: Option<&mut EffectScope>,
    id: &str,
    cleanup: Option<Disposer>,
) -> Result<(), crate::effectscope::TrackError> {
    let (Some(scope), Some(mut cleanup)) = (scope, cleanup) else {
        return Ok(());
    };
    scope.track(Effect {
        dispose: Some(Box::new(move |ctx| cleanup(ctx))),
        ..owned(
            format!("controller-cleanup:{id}"),
            "control",
            EffectClass::Reversible,
        )
    })
}

/// Records an irreversible external action for recovery assessment. Its release
/// never claims the action was undone, and the receipt belongs to the
/// compatibility lineage the caller did not name.
pub fn track_irreversible(
    scope: Option<&mut EffectScope>,
    id: &str,
    owner: &str,
) -> Result<(), crate::effectscope::TrackError> {
    let Some(scope) = scope else {
        return Ok(());
    };
    let generation = scope.generation();
    scope.track(Effect {
        dispose: Some(Box::new(|_ctx| Ok(()))),
        ..owned(id.to_owned(), owner, EffectClass::Irreversible)
    })?;
    crate::runtime_owner::runtime_owner_or_default(None).record(
        crate::effectscope::EffectReceipt {
            id: id.to_owned(),
            owner: owner.to_owned(),
            generation,
            component: String::new(),
            class: EffectClass::Irreversible,
            started_at: String::new(),
            completed_at: String::new(),
            compensation_status: "not_applicable".to_owned(),
            error: String::new(),
        },
    );
    Ok(())
}

fn owned(id: String, owner: &str, class: EffectClass) -> Effect {
    Effect {
        id,
        owner: owner.to_owned(),
        component: String::new(),
        class,
        dispose: None,
        compensate: None,
    }
}

/// A cancelable release: stop the work, then wait for what is already running.
fn track_cancelable(
    scope: Option<&mut EffectScope>,
    id: String,
    owner: &str,
    cancel: Option<Canceller>,
    wait: Option<Disposer>,
) -> Result<(), crate::effectscope::TrackError> {
    let Some(scope) = scope else {
        return Ok(());
    };
    let mut cancel = cancel;
    let mut wait = wait;
    let dispose: Disposer = Box::new(move |ctx| {
        if let Some(cancel) = cancel.as_mut() {
            cancel();
        }
        match wait.as_mut() {
            Some(wait) => wait(ctx),
            None => Ok(()),
        }
    });
    scope.track(Effect {
        dispose: Some(dispose),
        ..owned(id, owner, EffectClass::Cancelable)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::effectscope::{DisposeContext, TrackError};
    use crate::runtime_owner::{default_runtime_owner, runtime_owner_fallback_count};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// Whether one helper already holds this effect ID: a second registration
    /// under the same ID is refused, so the refusal names the ID the helper
    /// built rather than one the test guessed.
    fn claimed(scope: &mut EffectScope, id: &str) -> bool {
        matches!(
            scope.track(Effect::new(id, EffectClass::Irreversible)),
            Err(TrackError::DuplicateId(_))
        )
    }

    fn closer(hits: &Arc<AtomicUsize>) -> Disposer {
        let seen = Arc::clone(hits);
        Box::new(move |_ctx| {
            seen.fetch_add(1, Ordering::Relaxed);
            Ok(())
        })
    }

    #[test]
    fn every_helper_holds_its_own_fixed_effect_id() {
        let hits = Arc::new(AtomicUsize::new(0));
        let mut scope = EffectScope::new(3);
        track_mcp_client(Some(&mut scope), "demo", Some(closer(&hits))).expect("mcp client tracks");
        track_ui_hub(Some(&mut scope), 3).expect("hub tracks");
        track_provider_stream(Some(&mut scope), "s1", None, None).expect("stream tracks");
        track_watcher(Some(&mut scope), "w1", Some(closer(&hits))).expect("watcher tracks");
        track_event_subscription(Some(&mut scope), "e1", Some(closer(&hits)))
            .expect("subscription tracks");
        track_background_job(Some(&mut scope), "j1", None, None).expect("job tracks");
        track_controller_cleanup(Some(&mut scope), "c1", Some(closer(&hits)))
            .expect("cleanup tracks");
        track_irreversible(Some(&mut scope), "wave67-fixed-id", "test")
            .expect("irreversible tracks");

        for id in [
            "mcp-client:demo",
            "ui-hub-gen-3",
            "provider-stream:s1",
            "watcher:w1",
            "event-sub:e1",
            "bg:j1",
            "controller-cleanup:c1",
            "wave67-fixed-id",
        ] {
            assert!(claimed(&mut scope, id), "{id} is not the helper's id");
        }
        assert_eq!(scope.live_effects(), 8);
        let hub = scope.receipts();
        assert!(
            hub.iter()
                .any(|receipt| receipt.id == "wave67-fixed-id" && receipt.generation == 3),
            "only the irreversible effect records at track time: {hub:?}"
        );

        scope
            .dispose(&DisposeContext::background())
            .expect("every release runs");
        assert_eq!(hits.load(Ordering::Relaxed), 4);
    }

    #[test]
    fn a_resource_that_is_not_there_yet_tracks_nothing() {
        let mut scope = EffectScope::new(1);
        assert!(track_mcp_client(None, "x", Some(Box::new(|_ctx| Ok(())))).is_ok());
        assert!(track_ui_hub(None, 1).is_ok());
        assert!(track_provider_stream(None, "x", None, None).is_ok());
        assert!(track_watcher(None, "x", Some(Box::new(|_ctx| Ok(())))).is_ok());
        assert!(track_event_subscription(None, "x", Some(Box::new(|_ctx| Ok(())))).is_ok());
        assert!(track_background_job(None, "x", None, None).is_ok());
        assert!(track_controller_cleanup(None, "x", Some(Box::new(|_ctx| Ok(())))).is_ok());
        assert!(track_irreversible(None, "x", "test").is_ok());

        assert!(
            track_mcp_client(Some(&mut scope), "gone", None).is_ok(),
            "a client that was never opened has no release"
        );
        assert!(track_watcher(Some(&mut scope), "gone", None).is_ok());
        assert!(track_event_subscription(Some(&mut scope), "gone", None).is_ok());
        assert!(track_controller_cleanup(Some(&mut scope), "gone", None).is_ok());
        assert_eq!(scope.live_effects(), 0, "nothing was registered");
        assert!(scope.receipts().is_empty());
    }

    #[test]
    fn a_failing_release_is_named_by_the_effect_the_helper_built() {
        let mut scope = EffectScope::new(2);
        track_mcp_client(
            Some(&mut scope),
            "bad",
            Some(Box::new(|_ctx| Err("close failed".to_owned()))),
        )
        .expect("tracked");
        let err = scope
            .dispose(&DisposeContext::background())
            .expect_err("the closer fails");
        assert_eq!(err.to_string(), "dispose mcp-client:bad: close failed");
    }

    #[test]
    fn a_cancelable_release_stops_the_work_and_then_waits_for_it() {
        let order = Arc::new(std::sync::Mutex::new(Vec::new()));
        let mut scope = EffectScope::new(6);

        let cancel_log = Arc::clone(&order);
        let wait_log = Arc::clone(&order);
        track_provider_stream(
            Some(&mut scope),
            "s9",
            Some(Box::new(move || cancel_log.lock().unwrap().push("cancel"))),
            Some(Box::new(move |_ctx| {
                wait_log.lock().unwrap().push("wait");
                Err("delivery hung".to_owned())
            })),
        )
        .expect("stream tracked");

        let job_log = Arc::clone(&order);
        track_background_job(
            Some(&mut scope),
            "j9",
            Some(Box::new(move || job_log.lock().unwrap().push("job-cancel"))),
            None,
        )
        .expect("job tracked");

        let err = scope
            .dispose(&DisposeContext::background())
            .expect_err("the wait failed");
        assert_eq!(
            *order.lock().expect("order log"),
            vec!["job-cancel", "cancel", "wait"],
            "the last resource registered releases first"
        );
        assert_eq!(
            err.to_string(),
            "dispose provider-stream:s9: delivery hung",
            "the effect is named, not just the failure"
        );
    }

    #[test]
    fn a_func_closer_reports_no_failure_for_a_resource_that_cannot_fail() {
        let hits = Arc::new(AtomicUsize::new(0));
        let seen = Arc::clone(&hits);
        let mut scope = EffectScope::new(7);
        track_mcp_client(
            Some(&mut scope),
            "adapted",
            Some(func_closer(move || {
                seen.fetch_add(1, Ordering::Relaxed);
            })),
        )
        .expect("adapted closer tracks");
        scope
            .dispose(&DisposeContext::background())
            .expect("no failure to report");
        assert_eq!(hits.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn an_irreversible_resource_lands_in_the_compat_lineage_ledger() {
        let mut scope = EffectScope::new(9);
        let before = runtime_owner_fallback_count();
        track_irreversible(Some(&mut scope), "wave67-send", "control").expect("tracked");
        assert!(
            runtime_owner_fallback_count() > before,
            "writing where no caller bound an owner is a counted fallback"
        );
        let recorded = default_runtime_owner()
            .receipt("wave67-send")
            .expect("the receipt crossed into the ledger the caller did not name");
        assert_eq!(recorded.generation, 9);
        assert_eq!(recorded.owner, "control");
        assert_eq!(recorded.class, EffectClass::Irreversible);
        assert_eq!(recorded.compensation_status, "not_applicable");

        scope
            .dispose(&DisposeContext::background())
            .expect("releasing the handle runs");
        assert_eq!(
            scope.receipts()[0].compensation_status,
            "not_applicable",
            "the scope never claims the send was undone"
        );
    }

    #[test]
    fn a_resource_arriving_after_the_scope_closed_is_released_at_once() {
        let hits = Arc::new(AtomicUsize::new(0));
        let mut scope = EffectScope::new(4);
        scope
            .dispose(&DisposeContext::background())
            .expect("closed");
        track_watcher(Some(&mut scope), "late", Some(closer(&hits))).expect("accepted");
        assert_eq!(hits.load(Ordering::Relaxed), 1);
        assert_eq!(scope.live_effects(), 0, "nothing leaks past the close");
    }
}
