//! Runtime v2 model vocabulary (contract §11): component states, the published
//! generation gate, and the plan's subgraph classification.
//!
//! These are the words every later runtime type uses; the builder, publish
//! pipeline, and receipts build on them.

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::atomic::{AtomicI64, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

/// The fixed component lifecycle state machine.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub enum ComponentState {
    Inactive,
    Preparing,
    Active,
    Draining,
    Failed,
}

impl ComponentState {
    /// Every state, in lifecycle order.
    pub const ALL: &'static [Self] = &[
        Self::Inactive,
        Self::Preparing,
        Self::Active,
        Self::Draining,
        Self::Failed,
    ];

    /// The wire spelling used in status documents.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Inactive => "Inactive",
            Self::Preparing => "Preparing",
            Self::Active => "Active",
            Self::Draining => "Draining",
            Self::Failed => "Failed",
        }
    }

    /// Whether the machine may move from this state to `next`.
    ///
    /// The graph is Inactive → Preparing → Active → Draining → Inactive, with
    /// Failed reachable from any working state and only Inactive on the way
    /// back out; a failed component is replaced, never resumed.
    pub fn can_transition_to(self, next: Self) -> bool {
        matches!(
            (self, next),
            (Self::Inactive, Self::Preparing)
                | (Self::Preparing, Self::Active)
                | (Self::Preparing, Self::Failed)
                | (Self::Preparing, Self::Inactive)
                | (Self::Active, Self::Draining)
                | (Self::Active, Self::Failed)
                | (Self::Draining, Self::Inactive)
                | (Self::Draining, Self::Failed)
                | (Self::Failed, Self::Inactive)
        )
    }

    /// Whether the component currently serves traffic.
    pub fn is_live(self) -> bool {
        matches!(self, Self::Active)
    }
}

/// Why a component refused a lifecycle transition.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("component cannot move from {from:?} to {to:?}")]
pub struct TransitionError {
    pub from: ComponentState,
    pub to: ComponentState,
}

/// One component's live lifecycle position.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Component {
    id: String,
    state: ComponentState,
    generation: u64,
}

impl Component {
    /// A component that has not started.
    pub fn new(id: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            state: ComponentState::Inactive,
            generation: 0,
        }
    }

    /// The component's identity.
    pub fn id(&self) -> &str {
        &self.id
    }

    /// The current state.
    pub fn state(&self) -> ComponentState {
        self.state
    }

    /// The generation the current state belongs to.
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// Moves the machine one legal step, stamping the generation.
    pub fn transition(
        &mut self,
        next: ComponentState,
        generation: u64,
    ) -> Result<(), TransitionError> {
        if !self.state.can_transition_to(next) {
            return Err(TransitionError {
                from: self.state,
                to: next,
            });
        }
        self.state = next;
        self.generation = generation;
        Ok(())
    }
}

/// Whether a message from `message_gen` must be dropped because a newer
/// generation is published. Zero on either side means "unknown", never stale.
pub fn stale_generation(message_gen: u64, published_gen: u64) -> bool {
    message_gen != 0 && published_gen != 0 && message_gen < published_gen
}

/// How long a draining generation is tracked before it is force-expired.
pub const DEFAULT_DRAIN_TTL_MS: i64 = 30_000;
/// How many expired generation markers are retained before the oldest goes.
pub const DEFAULT_EXPIRED_GENERATION_LIMIT: usize = 256;

/// Where a gate reads the current time from.
pub trait Clock: Send + Sync {
    /// Milliseconds since the Unix epoch.
    fn now_ms(&self) -> i64;
}

/// The wall clock.
#[derive(Debug, Clone, Copy)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now_ms(&self) -> i64 {
        chrono::Utc::now().timestamp_millis()
    }
}

/// A clock its owner advances by hand, so a drain deadline is tested rather
/// than waited out.
#[derive(Debug, Default)]
pub struct ManualClock(AtomicI64);

impl ManualClock {
    /// A clock reading `now_ms`.
    pub fn new(now_ms: i64) -> Self {
        Self(AtomicI64::new(now_ms))
    }

    /// Moves the reading forward.
    pub fn advance(&self, delta_ms: i64) {
        self.0.fetch_add(delta_ms, Ordering::SeqCst);
    }
}

impl Clock for ManualClock {
    fn now_ms(&self) -> i64 {
        self.0.load(Ordering::SeqCst)
    }
}

/// The anonymous tallies a generation transition leaves behind. No content is
/// recorded: a count says how often a path ran, never what passed through it.
#[derive(Debug, Default)]
pub struct LifecycleMetrics {
    publishes: AtomicU64,
    drains: AtomicU64,
    stale_drops: AtomicU64,
}

impl LifecycleMetrics {
    /// How many generations were published.
    pub fn publishes(&self) -> u64 {
        self.publishes.load(Ordering::Relaxed)
    }

    /// How many generations entered draining.
    pub fn drains(&self) -> u64 {
        self.drains.load(Ordering::Relaxed)
    }

    /// How many messages were dropped as stale.
    pub fn stale_drops(&self) -> u64 {
        self.stale_drops.load(Ordering::Relaxed)
    }
}

/// The remaining in-flight work of a draining generation.
type DrainCancel = Box<dyn Fn() + Send + Sync>;
/// What the gate reports when it drops a stale message.
type StaleHook = Box<dyn Fn(u64, &str) + Send + Sync>;

#[derive(Default)]
struct GateState {
    published: u64,
    /// gen → the clock reading when it started draining.
    draining: BTreeMap<u64, i64>,
    drain_ttl_ms: i64,
    expired: BTreeSet<u64>,
    expired_order: VecDeque<u64>,
    expired_limit: usize,
    cancels: BTreeMap<u64, BTreeMap<u64, DrainCancel>>,
    cancel_seq: u64,
    watching: bool,
}

impl GateState {
    fn mark_expired(&mut self, generation: u64) {
        if generation == 0 || self.expired.contains(&generation) {
            return;
        }
        self.expired.insert(generation);
        self.expired_order.push_back(generation);
        let limit = self.expired_limit.max(1);
        while self.expired_order.len() > limit {
            if let Some(old) = self.expired_order.pop_front() {
                self.expired.remove(&old);
            }
        }
    }

    fn clear_expired(&mut self, generation: u64) {
        if self.expired.remove(&generation)
            && let Some(at) = self
                .expired_order
                .iter()
                .position(|item| *item == generation)
        {
            self.expired_order.remove(at);
        }
    }
}

/// Enforces the activate → publish → drain order across generations.
///
/// Only one generation is published at a time; older generations are draining,
/// their late traffic is dropped, and they refuse new work. A gate with no
/// published generation admits everything, which is the pre-boot case. A drain
/// that outlives its TTL is force-expired: its remaining work is cancelled, the
/// timeout is recorded as an irreversible receipt, and the generation stays
/// marked expired so a later registration cannot be retained forever.
#[derive(Clone)]
pub struct PublishGate {
    state: Arc<Mutex<GateState>>,
    receipts: Arc<Mutex<crate::receipt_store::ReceiptStore>>,
    clock: Arc<dyn Clock>,
    metrics: Arc<LifecycleMetrics>,
    on_stale: Arc<Mutex<Option<StaleHook>>>,
}

impl Default for PublishGate {
    fn default() -> Self {
        Self::new()
    }
}

impl std::fmt::Debug for PublishGate {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let state = self.state.lock().expect("publish gate mutex");
        f.debug_struct("PublishGate")
            .field("published", &state.published)
            .field("draining", &state.draining.keys().collect::<Vec<_>>())
            .field("expired", &state.expired.len())
            .finish_non_exhaustive()
    }
}

/// The gate refused to wait any longer for a draining generation.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("extension: generation {generation} drain timed out")]
pub struct DrainTimeoutError {
    pub generation: u64,
}

/// A generation was not ready before its deadline.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("extension: readiness wait timed out")]
pub struct NotReady;

/// Releases a generation's cancel callback when it goes out of scope.
pub struct DrainGuard {
    state: Arc<Mutex<GateState>>,
    generation: u64,
    id: u64,
}

impl std::fmt::Debug for DrainGuard {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DrainGuard")
            .field("generation", &self.generation)
            .field("withdrawn", &(self.id == 0))
            .finish()
    }
}

impl DrainGuard {
    /// Withdraws the callback early. Consuming the guard is the whole API: a
    /// second withdrawal cannot be expressed, so it cannot double-remove.
    pub fn unregister(self) {
        drop(self);
    }
}

impl Drop for DrainGuard {
    fn drop(&mut self) {
        if self.id == 0 {
            return;
        }
        let mut state = self.state.lock().expect("publish gate mutex");
        if let Some(callbacks) = state.cancels.get_mut(&self.generation) {
            callbacks.remove(&self.id);
            if callbacks.is_empty() {
                state.cancels.remove(&self.generation);
            }
        }
    }
}

impl PublishGate {
    /// A gate with the default drain timeout and its own receipt ledger.
    pub fn new() -> Self {
        Self::with_receipts(Arc::new(Mutex::new(
            crate::receipt_store::ReceiptStore::new(),
        )))
    }

    /// A gate recording its drain timeouts into `receipts`, which is how a
    /// runtime owner keeps recovery evidence in one ledger.
    pub fn with_receipts(receipts: Arc<Mutex<crate::receipt_store::ReceiptStore>>) -> Self {
        Self {
            state: Arc::new(Mutex::new(GateState {
                drain_ttl_ms: DEFAULT_DRAIN_TTL_MS,
                expired_limit: DEFAULT_EXPIRED_GENERATION_LIMIT,
                ..Default::default()
            })),
            receipts,
            clock: Arc::new(SystemClock),
            metrics: Arc::new(LifecycleMetrics::default()),
            on_stale: Arc::new(Mutex::new(None)),
        }
    }

    /// Sets how long a draining generation is tracked before force-forget.
    pub fn with_drain_ttl(self, ttl_ms: i64) -> Self {
        if ttl_ms > 0 {
            self.state.lock().expect("publish gate mutex").drain_ttl_ms = ttl_ms;
        }
        self
    }

    /// Reads time from `clock`.
    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self
    }

    /// Reports every dropped stale message to `hook`.
    pub fn on_stale(self, hook: impl Fn(u64, &str) + Send + Sync + 'static) -> Self {
        *self.on_stale.lock().expect("stale hook mutex") = Some(Box::new(hook));
        self
    }

    /// The tallies this gate updates.
    pub fn metrics(&self) -> Arc<LifecycleMetrics> {
        Arc::clone(&self.metrics)
    }

    /// The ledger drain timeouts are recorded into.
    pub fn receipts(&self) -> Arc<Mutex<crate::receipt_store::ReceiptStore>> {
        Arc::clone(&self.receipts)
    }

    /// The currently published generation; 0 means none.
    pub fn published(&self) -> u64 {
        self.state.lock().expect("publish gate mutex").published
    }

    /// Publishes `generation`, moving the previous one into draining. The same
    /// generation twice is a no-op, and publishing clears its expired marker.
    pub fn publish(&self, generation: u64) {
        if generation == 0 {
            return;
        }
        let now = self.clock.now_ms();
        let mut state = self.state.lock().expect("publish gate mutex");
        if state.published == generation {
            return;
        }
        let previous = state.published;
        if previous != 0 {
            state.draining.insert(previous, now);
        }
        state.draining.remove(&generation);
        state.clear_expired(generation);
        state.published = generation;
        self.metrics.publishes.fetch_add(1, Ordering::Relaxed);
    }

    /// Marks a generation draining without moving the published pointer, for an
    /// activation that failed before it was ever published.
    pub fn begin_drain(&self, generation: u64) {
        if generation == 0 {
            return;
        }
        let now = self.clock.now_ms();
        let mut state = self.state.lock().expect("publish gate mutex");
        state.clear_expired(generation);
        state.draining.insert(generation, now);
        self.metrics.drains.fetch_add(1, Ordering::Relaxed);
    }

    /// Whether a message from `generation` belongs to a superseded generation.
    pub fn is_stale(&self, generation: u64) -> bool {
        stale_generation(generation, self.published())
    }

    /// Whether `generation` is recorded as draining.
    pub fn is_draining(&self, generation: u64) -> bool {
        self.state
            .lock()
            .expect("publish gate mutex")
            .draining
            .contains_key(&generation)
    }

    /// Whether new work may be admitted for `generation`. Only the published
    /// generation admits; a draining generation refuses new turns.
    pub fn admit_new_work(&self, generation: u64) -> bool {
        let state = self.state.lock().expect("publish gate mutex");
        state.published == 0 || generation == state.published
    }

    /// Drops `generation`'s late message, naming the surface it arrived on.
    pub fn drop_stale(&self, generation: u64, kind: &str) -> bool {
        if !self.is_stale(generation) {
            return false;
        }
        self.metrics.stale_drops.fetch_add(1, Ordering::Relaxed);
        if let Some(hook) = self.on_stale.lock().expect("stale hook mutex").as_ref() {
            hook(generation, kind);
        }
        true
    }

    /// The generations currently in drain.
    pub fn draining_generations(&self) -> Vec<u64> {
        self.state
            .lock()
            .expect("publish gate mutex")
            .draining
            .keys()
            .copied()
            .collect()
    }

    /// Removes drain entries older than the TTL and marks them expired.
    pub fn sweep_expired_drains(&self) -> Vec<u64> {
        let now = self.clock.now_ms();
        let mut state = self.state.lock().expect("publish gate mutex");
        let ttl = state.drain_ttl_ms;
        let expired: Vec<u64> = state
            .draining
            .iter()
            .filter(|(_, started)| now - **started >= ttl)
            .map(|(generation, _)| *generation)
            .collect();
        for generation in &expired {
            state.draining.remove(generation);
            state.mark_expired(*generation);
        }
        expired
    }

    /// Registers a cancel callback for a draining generation and returns the
    /// guard that withdraws it. The remaining callbacks fire once when the
    /// generation is force-expired.
    pub fn register_drain_cancel(
        &self,
        generation: u64,
        cancel: impl Fn() + Send + Sync + 'static,
    ) -> Option<DrainGuard> {
        if generation == 0 {
            return None;
        }
        let mut state = self.state.lock().expect("publish gate mutex");
        let expired = state.expired.contains(&generation);
        let draining = state.draining.contains_key(&generation);
        // Generation IDs increase monotonically, so a registration for a lower
        // generation with neither marker left is provably stale: its bounded
        // retention already evicted the expiry.
        let forgotten =
            !expired && !draining && state.published != 0 && generation < state.published;
        if expired || forgotten {
            drop(state);
            cancel();
            return None;
        }
        state.cancel_seq += 1;
        let id = state.cancel_seq;
        state
            .cancels
            .entry(generation)
            .or_default()
            .insert(id, Box::new(cancel));
        Some(DrainGuard {
            state: Arc::clone(&self.state),
            generation,
            id,
        })
    }

    /// Runs and clears every cancel callback of `generation`.
    pub fn fire_drain_cancels(&self, generation: u64) {
        if generation == 0 {
            return;
        }
        let callbacks = self.take_cancels(generation);
        for callback in callbacks {
            callback();
        }
    }

    fn take_cancels(&self, generation: u64) -> Vec<DrainCancel> {
        let mut state = self.state.lock().expect("publish gate mutex");
        state.mark_expired(generation);
        state
            .cancels
            .remove(&generation)
            .map(|map| map.into_values().collect())
            .unwrap_or_default()
    }

    /// Cancels a generation's remaining in-flight work, forgets its drain, and
    /// records the timeout as an irreversible receipt.
    pub fn force_expire_drain(&self, generation: u64) {
        if generation == 0 {
            return;
        }
        {
            let mut state = self.state.lock().expect("publish gate mutex");
            state.draining.remove(&generation);
        }
        self.fire_drain_cancels(generation);
        self.record_timeout(generation);
        self.metrics.drains.fetch_add(1, Ordering::Relaxed);
    }

    /// Force-expires every drain that outlived the TTL.
    pub fn sweep_and_force_expire(&self) -> Vec<u64> {
        let expired = self.sweep_expired_drains();
        for generation in &expired {
            self.fire_drain_cancels(*generation);
            self.record_timeout(*generation);
            self.metrics.drains.fetch_add(1, Ordering::Relaxed);
        }
        expired
    }

    fn record_timeout(&self, generation: u64) {
        let receipt = crate::effectscope::EffectReceipt {
            id: format!("drain-timeout-{generation}"),
            owner: String::new(),
            generation,
            component: String::new(),
            class: crate::effectscope::EffectClass::Irreversible,
            started_at: String::new(),
            completed_at: String::new(),
            compensation_status: "not_applicable".into(),
            error: DrainTimeoutError { generation }.to_string(),
        };
        self.receipts
            .lock()
            .expect("receipt ledger")
            .record(receipt);
    }

    /// Starts one watcher while any generation drains. Calls coalesce, so a
    /// cold publish allocates nothing and rapid publishes share one watcher.
    pub fn schedule_drain_watch(&self) {
        let Some(wake_after) = self.claim_drain_watch() else {
            return;
        };
        let mut gate = self.clone();
        std::thread::spawn(move || {
            if wake_after > 0 {
                std::thread::sleep(std::time::Duration::from_millis(wake_after as u64));
            }
            gate.sweep_and_force_expire();
            gate.release_drain_watch();
            if !gate.draining_generations().is_empty() {
                gate.schedule_drain_watch();
            }
        });
    }

    /// Takes the single watcher slot, answering how long until the oldest drain
    /// is due. A watcher already running claims nothing again.
    fn claim_drain_watch(&self) -> Option<i64> {
        let mut state = self.state.lock().expect("publish gate mutex");
        if state.draining.is_empty() || state.watching {
            return None;
        }
        state.watching = true;
        let ttl = if state.drain_ttl_ms <= 0 {
            DEFAULT_DRAIN_TTL_MS
        } else {
            state.drain_ttl_ms
        };
        let now = self.clock.now_ms();
        Some(
            state
                .draining
                .values()
                .map(|started| ttl - (now - *started))
                .min()
                .unwrap_or(ttl)
                .max(0),
        )
    }

    fn release_drain_watch(&mut self) {
        self.state.lock().expect("publish gate mutex").watching = false;
    }
}

/// Waits for a component to signal readiness, or reports that the wait was cut
/// short. A channel with no sender left is ready: the signal already happened.
pub fn await_ready(
    ready: Option<std::sync::mpsc::Receiver<()>>,
    timeout: Option<std::time::Duration>,
) -> Result<(), NotReady> {
    let Some(ready) = ready else {
        return Ok(());
    };
    match timeout {
        None => {
            let _ = ready.recv();
            Ok(())
        }
        Some(after) => match ready.recv_timeout(after) {
            Ok(()) | Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => Ok(()),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => Err(NotReady),
        },
    }
}

/// The compatibility owner's gate, reached through the owner so a caller that
/// never bound one is counted rather than silently sharing state. Product boot
/// paths bind an isolated `RuntimeOwner` instead.
pub fn default_publish_gate() -> Arc<PublishGate> {
    Arc::clone(crate::runtime_owner::runtime_owner_or_default(None).gate())
}

/// Registers a cancel callback on the compatibility gate. The guard withdraws
/// it; a generation the gate already expired fires the callback at once.
pub fn register_drain_cancel(
    generation: u64,
    cancel: impl Fn() + Send + Sync + 'static,
) -> Option<DrainGuard> {
    default_publish_gate().register_drain_cancel(generation, cancel)
}

/// Runs and clears the compatibility gate's cancel callbacks for `generation`.
pub fn fire_drain_cancels(generation: u64) {
    default_publish_gate().fire_drain_cancels(generation);
}

/// Which assembly subgraph a plan touches.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SubgraphKind {
    /// No component identity changed.
    None,
    /// Only interceptor contributions moved.
    InterceptorOnly,
    /// Only provider capabilities moved.
    ProviderOnly,
    /// Only UI capabilities moved.
    UiOnly,
    /// Only MCP-related components moved.
    McpOnly,
    /// Native runtime packages changed without a single kind.
    Sidecar,
    /// Mixed or host-wide changes; a full rebuild is required.
    Full,
}

#[allow(clippy::derivable_impls)]
impl Default for SubgraphKind {
    fn default() -> Self {
        Self::None
    }
}

/// One old → new generation transition as a set of component changes.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RuntimePlan {
    pub from_generation: u64,
    pub to_generation: u64,
    pub added: Vec<String>,
    pub removed: Vec<String>,
    pub reloaded: Vec<String>,
    pub unchanged: Vec<String>,
    /// Set after a build compares the two frozen prefixes' cache hashes.
    pub prefix_changed: bool,
    /// Whether any changed component provided a provider capability.
    pub provider_changed: bool,
    pub kind: SubgraphKind,
}

impl RuntimePlan {
    /// Whether the plan changes no component at all.
    pub fn is_no_op(&self) -> bool {
        self.added.is_empty() && self.removed.is_empty() && self.reloaded.is_empty()
    }

    /// The conservative pre-build signal for prefix work; interceptor-only and
    /// UI-only plans do not change the cache hash by contract.
    pub fn may_change_prefix(&self) -> bool {
        if self.is_no_op() {
            return false;
        }
        !matches!(
            self.kind,
            SubgraphKind::InterceptorOnly | SubgraphKind::UiOnly
        )
    }

    /// Whether a native runtime package must start or drain.
    pub fn affects_sidecars(&self) -> bool {
        !self.is_no_op()
    }

    /// Whether the interceptor chain must be rebuilt.
    pub fn affects_interceptors(&self) -> bool {
        !self.is_no_op()
            && matches!(
                self.kind,
                SubgraphKind::InterceptorOnly | SubgraphKind::Full | SubgraphKind::Sidecar
            )
    }

    /// Whether the extension UI hub must rebind.
    pub fn affects_ui(&self) -> bool {
        !self.is_no_op()
            && matches!(
                self.kind,
                SubgraphKind::UiOnly | SubgraphKind::Full | SubgraphKind::Sidecar
            )
    }

    /// Whether extension-hosted providers must be re-merged.
    pub fn affects_providers(&self) -> bool {
        !self.is_no_op()
            && (self.provider_changed
                || matches!(
                    self.kind,
                    SubgraphKind::ProviderOnly | SubgraphKind::Full | SubgraphKind::Sidecar
                ))
    }

    /// Whether the transition is a true subgraph patch — no `BuildRuntime`, and
    /// the old controller pointer is reused rather than closed.
    pub fn patches_in_place(&self) -> bool {
        matches!(
            self.kind,
            SubgraphKind::None
                | SubgraphKind::InterceptorOnly
                | SubgraphKind::UiOnly
                | SubgraphKind::ProviderOnly
                | SubgraphKind::McpOnly
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn component_states_follow_the_frozen_machine() {
        assert_eq!(ComponentState::ALL.len(), 5);
        for state in ComponentState::ALL {
            let wire = serde_json::to_string(state).unwrap();
            assert_eq!(wire, format!("\"{}\"", state.as_str()));
            assert_eq!(
                serde_json::from_str::<ComponentState>(&wire).unwrap(),
                *state
            );
        }
        assert!(ComponentState::Inactive.can_transition_to(ComponentState::Preparing));
        assert!(ComponentState::Preparing.can_transition_to(ComponentState::Active));
        assert!(ComponentState::Active.can_transition_to(ComponentState::Draining));
        assert!(ComponentState::Draining.can_transition_to(ComponentState::Inactive));
        assert!(ComponentState::Active.can_transition_to(ComponentState::Failed));
        assert!(ComponentState::Failed.can_transition_to(ComponentState::Inactive));
        assert!(!ComponentState::Failed.can_transition_to(ComponentState::Active));
        assert!(!ComponentState::Inactive.can_transition_to(ComponentState::Draining));
        assert!(!ComponentState::Active.can_transition_to(ComponentState::Preparing));
    }

    #[test]
    fn component_transitions_stamp_the_generation() {
        let mut component = Component::new("plugin/acme");
        assert_eq!(component.state(), ComponentState::Inactive);
        component.transition(ComponentState::Preparing, 4).unwrap();
        component.transition(ComponentState::Active, 4).unwrap();
        assert!(component.state().is_live());
        assert_eq!(component.generation(), 4);
        let err = component
            .transition(ComponentState::Preparing, 5)
            .unwrap_err();
        assert_eq!(err.from, ComponentState::Active);
        assert_eq!(component.state(), ComponentState::Active);
    }

    #[test]
    fn publish_gate_tracks_draining_generations() {
        let gate = PublishGate::new();
        assert_eq!(gate.published(), 0);
        assert!(gate.admit_new_work(7));
        gate.publish(2);
        assert_eq!(gate.published(), 2);
        gate.publish(3);
        assert!(gate.is_draining(2));
        assert!(!gate.is_draining(3));
        assert!(!gate.admit_new_work(2));
        assert!(gate.admit_new_work(3));
        gate.publish(3);
        assert_eq!(gate.published(), 3);
        gate.begin_drain(4);
        assert!(gate.is_draining(4));
        assert_eq!(gate.published(), 3);
    }

    #[test]
    fn stale_messages_are_only_older_generations() {
        assert!(stale_generation(2, 3));
        assert!(!stale_generation(3, 3));
        assert!(!stale_generation(4, 3));
        assert!(!stale_generation(0, 3));
        assert!(!stale_generation(3, 0));
        let gate = PublishGate::new();
        gate.publish(5);
        assert!(gate.is_stale(4));
        assert!(!gate.is_stale(5));
        assert!(!gate.is_stale(6));
    }

    fn plan(kind: SubgraphKind) -> RuntimePlan {
        RuntimePlan {
            from_generation: 1,
            to_generation: 2,
            added: vec!["plugin/acme".into()],
            kind,
            ..Default::default()
        }
    }

    #[test]
    fn plan_predicates_classify_each_subgraph() {
        let no_op = RuntimePlan {
            from_generation: 1,
            to_generation: 1,
            kind: SubgraphKind::None,
            ..Default::default()
        };
        assert!(no_op.is_no_op());
        assert!(no_op.patches_in_place());
        assert!(!no_op.may_change_prefix());
        assert!(!no_op.affects_sidecars());

        let interceptor = plan(SubgraphKind::InterceptorOnly);
        assert!(interceptor.patches_in_place());
        assert!(!interceptor.may_change_prefix());
        assert!(interceptor.affects_interceptors());
        assert!(!interceptor.affects_ui());

        let ui = plan(SubgraphKind::UiOnly);
        assert!(ui.patches_in_place());
        assert!(!ui.may_change_prefix());
        assert!(ui.affects_ui());
        assert!(!ui.affects_interceptors());

        for kind in [
            SubgraphKind::ProviderOnly,
            SubgraphKind::McpOnly,
            SubgraphKind::Sidecar,
            SubgraphKind::Full,
        ] {
            assert!(plan(kind).may_change_prefix(), "{kind:?}");
        }
        assert!(!plan(SubgraphKind::Sidecar).patches_in_place());
        assert!(!plan(SubgraphKind::Full).patches_in_place());
    }

    #[test]
    fn provider_backend_roll_keeps_the_prefix_byte_stable() {
        let roll = RuntimePlan {
            provider_changed: true,
            kind: SubgraphKind::ProviderOnly,
            ..plan(SubgraphKind::ProviderOnly)
        };
        assert!(!roll.prefix_changed);
        assert!(roll.provider_changed);
        assert!(roll.affects_providers());
        assert!(roll.patches_in_place());
    }
}
