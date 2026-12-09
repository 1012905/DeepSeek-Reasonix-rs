//! Host stream registry (contract §18.16): the host-side provider streams of
//! one runtime owner, so a generation drain can cancel in-flight HTTP reads
//! without waiting on a controller cancel for a still-published generation.

use crate::runtime::{DrainGuard, PublishGate};
use std::collections::{BTreeSet, HashMap};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

/// Stops one in-flight host read.
pub type StreamCancel = Box<dyn Fn() + Send + Sync>;

#[derive(Default)]
struct Streams {
    by_generation: HashMap<u64, HashMap<u64, StreamCancel>>,
    /// Generations that already own a drain hook, so a second stream on the
    /// same generation cannot stack a second fan-in.
    hooked: BTreeSet<u64>,
    /// The hook itself, kept alive for as long as the generation is hooked.
    guards: HashMap<u64, DrainGuard>,
}

/// The registry of one runtime owner, bound to that owner's publish gate.
pub struct HostStreamRegistry {
    streams: Arc<Mutex<Streams>>,
    next_id: AtomicU64,
    gate: Arc<PublishGate>,
}

impl HostStreamRegistry {
    /// An empty registry whose drains cancel through `gate`.
    pub fn new(gate: Arc<PublishGate>) -> Self {
        Self {
            streams: Arc::new(Mutex::new(Streams::default())),
            next_id: AtomicU64::new(0),
            gate,
        }
    }

    /// Tracks `cancel` for `generation` and returns the handle that stops
    /// tracking it. A generation with no published gate (0) tracks nothing,
    /// because there is no drain that could reach it.
    pub fn track(&self, generation: u64, cancel: StreamCancel) -> HostStream {
        if generation == 0 {
            return HostStream::inert();
        }
        let id = self.next_id.fetch_add(1, Ordering::Relaxed) + 1;
        let needs_hook = {
            let mut streams = self.streams.lock().expect("host stream mutex");
            streams
                .by_generation
                .entry(generation)
                .or_default()
                .insert(id, cancel);
            streams.hooked.insert(generation)
        };
        if needs_hook {
            // Registered outside the registry lock: a generation the gate
            // already expired fires this callback synchronously, and it takes
            // the same lock `track` is holding.
            let streams = Arc::clone(&self.streams);
            let guard = self.gate.register_drain_cancel(generation, move || {
                cancel_streams(&streams, generation);
            });
            let mut streams = self.streams.lock().expect("host stream mutex");
            if streams.hooked.contains(&generation)
                && let Some(guard) = guard
            {
                streams.guards.insert(generation, guard);
            }
        }
        HostStream {
            streams: Some(Arc::clone(&self.streams)),
            generation,
            id,
        }
    }

    /// Cancels every stream still tracked for `generation`.
    pub fn cancel_generation(&self, generation: u64) {
        if generation == 0 {
            return;
        }
        cancel_streams(&self.streams, generation);
    }

    /// How many streams are live for `generation`.
    pub fn count(&self, generation: u64) -> usize {
        let streams = self.streams.lock().expect("host stream mutex");
        streams
            .by_generation
            .get(&generation)
            .map(|live| live.len())
            .unwrap_or(0)
    }

    /// Whether a generation's streams are still bound to a drain hook.
    pub fn is_hooked(&self, generation: u64) -> bool {
        self.streams
            .lock()
            .expect("host stream mutex")
            .hooked
            .contains(&generation)
    }
}

/// Takes every stream of one generation out of the registry, releases its drain
/// hook, and then runs the cancels with no lock held: a cancel may itself reach
/// for the gate.
fn cancel_streams(streams: &Arc<Mutex<Streams>>, generation: u64) {
    let (cancels, guard) = {
        let mut streams = streams.lock().expect("host stream mutex");
        streams.hooked.remove(&generation);
        let guard = streams.guards.remove(&generation);
        let cancels = streams
            .by_generation
            .remove(&generation)
            .map(|live| live.into_values().collect::<Vec<_>>())
            .unwrap_or_default();
        (cancels, guard)
    };
    drop(guard);
    for cancel in cancels {
        cancel();
    }
}

/// One tracked host stream; dropping it stops tracking, once and idempotently.
pub struct HostStream {
    streams: Option<Arc<Mutex<Streams>>>,
    generation: u64,
    id: u64,
}

impl HostStream {
    fn inert() -> Self {
        Self {
            streams: None,
            generation: 0,
            id: 0,
        }
    }

    /// Stops tracking now rather than at the end of the scope.
    pub fn untrack(mut self) {
        self.release();
    }

    /// The generation this stream belongs to; 0 when nothing is tracked.
    pub fn generation(&self) -> u64 {
        self.generation
    }

    fn release(&mut self) {
        let (Some(streams), id) = (self.streams.take(), self.id) else {
            return;
        };
        let mut streams = streams.lock().expect("host stream mutex");
        if let Some(live) = streams.by_generation.get_mut(&self.generation) {
            live.remove(&id);
            if live.is_empty() {
                streams.by_generation.remove(&self.generation);
            }
        }
    }
}

impl Drop for HostStream {
    fn drop(&mut self) {
        self.release();
    }
}

impl std::fmt::Debug for HostStreamRegistry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let streams = self.streams.lock().expect("host stream mutex");
        f.debug_struct("HostStreamRegistry")
            .field(
                "tracked",
                &streams
                    .by_generation
                    .values()
                    .map(|live| live.len())
                    .sum::<usize>(),
            )
            .field("hooked", &streams.hooked.len())
            .finish_non_exhaustive()
    }
}

impl std::fmt::Debug for HostStream {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HostStream")
            .field("generation", &self.generation)
            .field("tracked", &self.streams.is_some())
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn counter() -> (Arc<AtomicU64>, StreamCancel) {
        let hits = Arc::new(AtomicU64::new(0));
        let seen = Arc::clone(&hits);
        (
            hits,
            Box::new(move || {
                seen.fetch_add(1, Ordering::Relaxed);
            }),
        )
    }

    #[test]
    fn a_generation_without_a_gate_tracks_nothing() {
        let registry = HostStreamRegistry::new(Arc::new(PublishGate::new()));
        let (_, cancel) = counter();
        let handle = registry.track(0, cancel);
        assert_eq!(handle.generation(), 0);
        assert_eq!(registry.count(0), 0);
    }

    #[test]
    fn one_hook_per_generation_cancels_every_stream_it_holds() {
        let gate = Arc::new(PublishGate::new());
        gate.publish(4);
        gate.begin_drain(3);
        let registry = HostStreamRegistry::new(Arc::clone(&gate));
        let (first, first_cancel) = counter();
        let (second, second_cancel) = counter();
        let _kept = registry.track(3, first_cancel);
        let _dropped = {
            let handle = registry.track(3, second_cancel);
            assert!(registry.is_hooked(3));
            handle
        };
        assert_eq!(registry.count(3), 2);
        assert_eq!(first.load(Ordering::Relaxed), 0);

        gate.fire_drain_cancels(3);
        assert_eq!(
            (
                first.load(Ordering::Relaxed),
                second.load(Ordering::Relaxed)
            ),
            (1, 1),
            "the single drain hook fans into both cancels"
        );
        assert_eq!(registry.count(3), 0);
        assert!(!registry.is_hooked(3), "a fired hook is not retained");
    }

    #[test]
    fn cancelling_one_generation_runs_the_single_cancel_once_and_clears_it() {
        let gate = Arc::new(PublishGate::new());
        gate.publish(1);
        let registry = HostStreamRegistry::new(Arc::clone(&gate));
        let (hits, cancel) = counter();
        let handle = registry.track(1, cancel);
        assert_eq!(registry.count(1), 1);

        registry.cancel_generation(1);
        assert_eq!(hits.load(Ordering::Relaxed), 1);
        assert_eq!(registry.count(1), 0);
        assert!(!registry.is_hooked(1));
        // Releasing an already-cancelled stream is a second no-op.
        handle.untrack();
        assert_eq!(hits.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn tracking_an_already_expired_generation_fires_the_cancel_synchronously() {
        let gate = Arc::new(PublishGate::new());
        gate.publish(41);
        gate.publish(42);
        gate.force_expire_drain(41);
        let registry = HostStreamRegistry::new(Arc::clone(&gate));
        let (hits, cancel) = counter();

        let handle = registry.track(41, cancel);
        assert_eq!(
            hits.load(Ordering::Relaxed),
            1,
            "the expired generation's callback fires inside Track"
        );
        assert_eq!(registry.count(41), 0);
        assert!(!registry.is_hooked(41));
        assert_eq!(
            handle.generation(),
            41,
            "the handle keeps its generation label"
        );
    }

    #[test]
    fn withdrawing_a_stream_leaves_the_generation_hook_and_the_other_streams() {
        let gate = Arc::new(PublishGate::new());
        gate.publish(2);
        let registry = HostStreamRegistry::new(Arc::clone(&gate));
        gate.begin_drain(1);
        let (gone, gone_cancel) = counter();
        let (live, live_cancel) = counter();
        let handle = registry.track(1, gone_cancel);
        let _other = registry.track(1, live_cancel);
        assert_eq!(handle.generation(), 1);
        handle.untrack();
        assert_eq!(registry.count(1), 1);
        registry.cancel_generation(1);
        assert_eq!(
            gone.load(Ordering::Relaxed),
            0,
            "a withdrawn stream is gone"
        );
        assert_eq!(live.load(Ordering::Relaxed), 1);
        assert!(!registry.is_hooked(1));
    }
}
