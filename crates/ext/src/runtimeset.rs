//! Runtime set (contract §18.24's owner seam): the live resources bound to one
//! snapshot generation, kept apart from the immutable snapshot itself.

use crate::effectscope::{Closer, DisposeContext, DisposeError, Effect, EffectScope};

/// The resources activation handed out for one generation.
#[derive(Debug, Default)]
pub struct RuntimeSet {
    scope: EffectScope,
    next_closer: u64,
}

impl RuntimeSet {
    /// An empty set bound to one snapshot generation.
    pub fn new(generation: u64) -> Self {
        Self {
            scope: EffectScope::new(generation),
            next_closer: 0,
        }
    }

    /// The generation this set belongs to.
    pub fn generation(&self) -> u64 {
        self.scope.generation()
    }

    /// The scope resources are registered on.
    pub fn scope(&self) -> &EffectScope {
        &self.scope
    }

    /// Registers closers as reversible effects. One arriving after the set
    /// closed is closed at once, which is how a sidecar stops outliving its
    /// session when its owner went away mid-activation.
    pub fn add(&mut self, closers: impl IntoIterator<Item = Closer>) {
        for closer in closers {
            self.next_closer += 1;
            let id = format!("closer-{}", self.next_closer);
            let _ = self.scope.track_closer(&id, Some(closer));
        }
    }

    /// Registers one typed effect.
    pub fn track(&mut self, effect: Effect) -> Result<(), crate::effectscope::TrackError> {
        self.scope.track(effect)
    }

    /// How many registered effects have not been released yet.
    pub fn len(&self) -> usize {
        self.scope.live_effects()
    }

    /// Whether nothing is held.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Whether `close` has already run, mirroring the reference's `Closed()`.
    pub fn is_closed(&self) -> bool {
        self.scope.closed()
    }

    /// Releases every resource in reverse registration order. Idempotent: most
    /// closers are not safe to invoke twice. The set's own close carries no
    /// caller deadline (Go `Close` disposes with `context.Background()`); a
    /// draining generation passes its own context through the scope directly.
    pub fn close(&mut self) -> Result<(), DisposeError> {
        self.scope.dispose(&DisposeContext::background())
    }

    /// Closes only while `generation` is still the bound one, so stale cleanup
    /// cannot tear down a newer runtime's resources.
    pub fn close_if_generation(&mut self, generation: u64) -> bool {
        if generation != self.generation() {
            return false;
        }
        let _ = self.close();
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::effectscope::{DisposeContext, EffectClass};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn counted(counter: &Arc<AtomicUsize>) -> Closer {
        let cell = Arc::clone(counter);
        Box::new(move |_ctx| {
            cell.fetch_add(1, Ordering::SeqCst);
            Ok(())
        })
    }

    #[test]
    fn a_closer_added_after_close_is_closed_at_once() {
        let counter = Arc::new(AtomicUsize::new(0));
        let mut set = RuntimeSet::new(4);
        assert_eq!(set.generation(), 4);
        set.close().unwrap();
        set.add([counted(&counter)]);
        assert_eq!(
            counter.load(Ordering::SeqCst),
            1,
            "the resource never outlives its owner"
        );
    }

    #[test]
    fn close_is_idempotent_and_generation_guards_stale_cleanup() {
        let counter = Arc::new(AtomicUsize::new(0));
        let mut set = RuntimeSet::new(9);
        set.add([counted(&counter), counted(&counter)]);
        assert_eq!(set.len(), 2);
        assert!(!set.is_closed());
        assert!(
            !set.close_if_generation(8),
            "a stale build never closes this one"
        );
        assert_eq!(counter.load(Ordering::SeqCst), 0);
        assert!(set.close_if_generation(9));
        assert_eq!(counter.load(Ordering::SeqCst), 2);
        assert!(set.is_empty());
        assert!(set.is_closed());
        set.close().unwrap();
        assert_eq!(
            counter.load(Ordering::SeqCst),
            2,
            "the second close releases nothing again"
        );
    }

    #[test]
    fn close_runs_the_closers_in_reverse_registration_order_once() {
        let order = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let logged = |name: &str| {
            let order = std::sync::Arc::clone(&order);
            let name = name.to_owned();
            Box::new(move |_ctx: &DisposeContext| {
                order.lock().expect("order lock").push(name.clone());
                Ok(())
            }) as Closer
        };
        let mut set = RuntimeSet::new(6);
        set.add([logged("first"), logged("second")]);
        set.close().unwrap();
        assert_eq!(
            *order.lock().expect("order lock"),
            vec!["second".to_owned(), "first".to_owned()],
            "later resources release before earlier ones"
        );
        assert!(set.is_empty());
        set.close().unwrap();
        assert_eq!(
            *order.lock().expect("order lock"),
            vec!["second".to_owned(), "first".to_owned()],
            "the second close releases nothing again"
        );
    }

    #[test]
    fn one_failing_closer_does_not_skip_the_rest_and_names_the_failure() {
        let order = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let ok = {
            let order = std::sync::Arc::clone(&order);
            Box::new(move |_ctx: &DisposeContext| {
                order.lock().expect("order lock").push("ok".into());
                Ok(())
            }) as Closer
        };
        let bad = {
            let order = std::sync::Arc::clone(&order);
            Box::new(move |_ctx: &DisposeContext| {
                order.lock().expect("order lock").push("bad".into());
                Err("boom".to_owned())
            }) as Closer
        };
        let mut set = RuntimeSet::new(7);
        set.add([ok, bad]);
        let err = set.close().expect_err("the bad closer reports its failure");
        assert_eq!(
            *order.lock().expect("order lock"),
            vec!["bad".to_owned(), "ok".to_owned()],
            "both closers are attempted despite the failure"
        );
        assert!(err.to_string().contains("closer-2"));
        assert!(err.to_string().contains("boom"));
    }

    #[test]
    fn a_typed_effect_rides_the_same_scope() {
        let mut set = RuntimeSet::new(2);
        set.track(Effect::new("submit", EffectClass::Irreversible))
            .unwrap();
        assert_eq!(set.scope().receipts().len(), 1);
        set.close().unwrap();
        assert_eq!(
            set.scope().receipts()[0].compensation_status,
            "not_applicable"
        );
    }
}
