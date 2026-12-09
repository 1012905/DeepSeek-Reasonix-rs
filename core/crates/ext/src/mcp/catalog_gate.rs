//! The host-level tool-list subscription gate (MCP-028).
//!
//! Oracle: `internal/ext/plugin/tool_list_changed.go` (`toolListWatchers`,
//! `SubscribeToolListChanges`, `bindToolListChanges`, `publishToolListChange`,
//! `watchToolListChanges`, `requestToolsRefresh`, `runToolRefreshes`) and
//! `tool_list_ttl.go`. Contract `docs/contracts/mcp.md` §23 and §30.
//!
//! Two halves meet here. The pure half —the bounded cycle, the debounce
//! backoff, the `ttlMs` clamp and the fingerprint —already lives in
//! [`super::catalog`]. This slice owns the other half: who is subscribed at the
//! host, which connection may still publish, and the clock the cycle waits on.
//!
//! The clock is a seam, not a thread: [`super::proxy::ServerHost`] gets a
//! scheduler and a wait from its assembly, so a test drives the whole state
//! machine without sleeping and the assembly binds the wall clock once.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Weak};

use serde_json::Value;

use super::catalog::{
    CatalogFailure, CatalogTool, CycleDecision, RefreshCycle, TOOL_LIST_CHANGED_METHOD,
    ToolCatalog, TtlRefresh,
};
use super::composition::CompositionToolGuard;
use super::lifecycle::Spec;
use super::notifications::{
    NotificationHandler, SharedRouter, Subscription, watches_tool_list_changes,
};

/// One subscriber's view of a refreshed catalog: the spec of the server that
/// moved and the tools it now offers.
pub type CatalogChanged = Arc<dyn Fn(&Spec, &[CatalogTool]) + Send + Sync>;

/// The connection's installed catalog. One swap in, one snapshot out: a reader
/// sees either the whole old catalog or the whole new one.
#[derive(Default)]
pub struct CatalogCell {
    installed: Mutex<Option<ToolCatalog>>,
}

impl CatalogCell {
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    /// Installs a catalog and reports whether the published surface moved.
    /// The first install always counts as a change (`!toolsListed` in Go).
    pub fn install(&self, catalog: ToolCatalog) -> bool {
        let mut installed = self.installed.lock().expect("catalog cell mutex");
        let changed = match installed.as_ref() {
            Some(current) => current.fingerprint != catalog.fingerprint,
            None => true,
        };
        *installed = Some(catalog);
        changed
    }

    pub fn fingerprint(&self) -> Option<String> {
        self.installed
            .lock()
            .expect("catalog cell mutex")
            .as_ref()
            .map(|catalog| catalog.fingerprint.clone())
    }

    pub fn tools(&self) -> Vec<CatalogTool> {
        self.installed
            .lock()
            .expect("catalog cell mutex")
            .as_ref()
            .map(|catalog| catalog.tools.clone())
            .unwrap_or_default()
    }

    pub fn catalog(&self) -> Option<ToolCatalog> {
        self.installed.lock().expect("catalog cell mutex").clone()
    }

    pub fn is_listed(&self) -> bool {
        self.installed.lock().expect("catalog cell mutex").is_some()
    }
}

/// What one re-read produced: the catalog and the `ttlMs` hint it carried.
pub struct CatalogRead {
    pub catalog: ToolCatalog,
    pub ttl_ms: Option<i64>,
}

impl CatalogRead {
    pub fn new(catalog: ToolCatalog, ttl_ms: Option<i64>) -> Self {
        Self { catalog, ttl_ms }
    }
}

/// Re-reads the server's catalog through the same list-judge-build path a first
/// listing takes (Go `readToolCatalog`).
pub trait CatalogReader: Send + Sync {
    fn read(&self) -> Result<CatalogRead, CatalogFailure>;
}

impl<F> CatalogReader for F
where
    F: Fn() -> Result<CatalogRead, CatalogFailure> + Send + Sync,
{
    fn read(&self) -> Result<CatalogRead, CatalogFailure> {
        self()
    }
}

/// Cancels one armed timer (Go's `func()` returned by `time.AfterFunc`).
pub struct TimerStop(Box<dyn FnOnce() + Send + Sync>);

impl TimerStop {
    pub fn new(stop: impl FnOnce() + Send + Sync + 'static) -> Self {
        Self(Box::new(stop))
    }

    /// Cancels the timer. Cancelling twice is impossible: the handle is consumed.
    pub fn cancel(self) {
        (self.0)();
    }
}

/// Runs work off the caller's thread and arms the `ttlMs` timer.
///
/// A scheduler must not run the closure on the thread that handed it over:
/// both call sites are inside a lock or on the transport's read goroutine, and
/// Go's counterparts are `go` statements and `time.AfterFunc`.
pub trait RefreshScheduler: Send + Sync {
    fn spawn(&self, run: Box<dyn FnOnce() + Send + Sync>);
    fn after(&self, delay_ms: u64, run: Box<dyn FnOnce() + Send + Sync>) -> TimerStop;
}

/// The debounce wait (Go `toolRefreshWait`, a `wait(ctx, d)` the tests replace
/// to keep them off the clock).
pub trait RefreshWait: Send + Sync {
    /// Waits up to `delay_ms`; returns false when `cancelled` was raised, the
    /// Go error path out of a wait.
    fn wait(&self, delay_ms: u64, cancelled: &AtomicBool) -> bool;
}

/// The wall-clock scheduler an assembly binds: one thread per cycle, one per
/// armed timer.
pub struct ThreadScheduler;

impl RefreshScheduler for ThreadScheduler {
    fn spawn(&self, run: Box<dyn FnOnce() + Send + Sync>) {
        let _ = std::thread::Builder::new()
            .name("mcp-tool-refresh".into())
            .spawn(run);
    }

    fn after(&self, delay_ms: u64, run: Box<dyn FnOnce() + Send + Sync>) -> TimerStop {
        let cancelled = Arc::new(AtomicBool::new(false));
        let flag = cancelled.clone();
        let _ = std::thread::Builder::new()
            .name("mcp-tool-ttl".into())
            .spawn(move || {
                let deadline =
                    std::time::Instant::now() + std::time::Duration::from_millis(delay_ms);
                while std::time::Instant::now() < deadline {
                    if flag.load(Ordering::SeqCst) {
                        return;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }
                if !flag.load(Ordering::SeqCst) {
                    run();
                }
            });
        TimerStop::new(move || cancelled.store(true, Ordering::SeqCst))
    }
}

/// The wall-clock debounce wait: sleeps, but notices a stop within 5 ms.
pub struct ThreadWait;

impl RefreshWait for ThreadWait {
    fn wait(&self, delay_ms: u64, cancelled: &AtomicBool) -> bool {
        let deadline = std::time::Instant::now() + std::time::Duration::from_millis(delay_ms);
        while std::time::Instant::now() < deadline {
            if cancelled.load(Ordering::SeqCst) {
                return false;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        !cancelled.load(Ordering::SeqCst)
    }
}

struct WatchInner {
    declared: bool,
    running: bool,
    closed: bool,
    revision: u64,
    changed: Option<CatalogChanged>,
    stop: Option<Subscription>,
    ttl: TtlRefresh,
    timer: Option<TimerStop>,
    guard: Option<Arc<CompositionToolGuard>>,
}

/// One connection's catalog freshness state (Go `toolRefresh`, including the
/// composition guard a composition session binds to it).
///
/// The notice handler only bumps a revision; the listing runs on a scheduler
/// thread, because a handler that waits on I/O wedges the connection.
pub struct ToolListWatch {
    spec: Spec,
    router: Option<Arc<SharedRouter>>,
    reader: Arc<dyn CatalogReader>,
    cell: Arc<CatalogCell>,
    scheduler: Arc<dyn RefreshScheduler>,
    wait: Arc<dyn RefreshWait>,
    cancelled: AtomicBool,
    inner: Mutex<WatchInner>,
}

impl ToolListWatch {
    pub fn new(
        spec: Spec,
        router: Option<Arc<SharedRouter>>,
        declared: bool,
        reader: Arc<dyn CatalogReader>,
        cell: Arc<CatalogCell>,
        scheduler: Arc<dyn RefreshScheduler>,
        wait: Arc<dyn RefreshWait>,
    ) -> Arc<Self> {
        Arc::new(Self {
            spec,
            router,
            reader,
            cell,
            scheduler,
            wait,
            cancelled: AtomicBool::new(false),
            inner: Mutex::new(WatchInner {
                declared,
                running: false,
                closed: false,
                revision: 0,
                changed: None,
                stop: None,
                ttl: TtlRefresh::default(),
                timer: None,
                guard: None,
            }),
        })
    }

    pub fn spec(&self) -> &Spec {
        &self.spec
    }

    /// Re-binds a composition guard on this connection
    /// (`attachCompositionGuard`).
    ///
    /// The guard is the same object the host map holds, so a reconnect
    /// re-attaches what the session already bound; drift is then caught on the
    /// next refresh and refused on the next call, not only on the first
    /// connection.
    pub fn attach_composition_guard(&self, guard: Arc<CompositionToolGuard>) {
        self.inner.lock().expect("watch mutex").guard = Some(guard);
    }

    /// The composition guard bound to this connection, if any.
    pub fn composition_guard(&self) -> Option<Arc<CompositionToolGuard>> {
        self.inner.lock().expect("watch mutex").guard.clone()
    }

    pub fn cell(&self) -> &Arc<CatalogCell> {
        &self.cell
    }

    pub fn declared(&self) -> bool {
        self.inner.lock().expect("watch mutex").declared
    }

    pub fn is_closed(&self) -> bool {
        self.inner.lock().expect("watch mutex").closed
    }

    pub fn revision(&self) -> u64 {
        self.inner.lock().expect("watch mutex").revision
    }

    pub fn is_running(&self) -> bool {
        self.inner.lock().expect("watch mutex").running
    }

    pub fn armed_ttl_ms(&self) -> u64 {
        self.inner.lock().expect("watch mutex").ttl.armed_ms()
    }

    /// Registers the notice and installs the publish callback (Go
    /// `watchToolListChanges`).
    ///
    /// Nothing is watched without a declaration: the spec lets a server change
    /// its tools only after declaring it will say so, and a transport that
    /// reads no server-initiated messages has nothing to hand over.
    pub fn start(self: &Arc<Self>, on_changed: CatalogChanged) {
        let mut inner = self.inner.lock().expect("watch mutex");
        if inner.closed {
            return;
        }
        inner.changed = Some(on_changed);
        if !watches_tool_list_changes(inner.declared, self.router.is_some()) || inner.stop.is_some()
        {
            return;
        }
        let Some(router) = &self.router else {
            return;
        };
        let weak = Arc::downgrade(self);
        let handler: NotificationHandler = Arc::new(move |_params: &Value| {
            if let Some(watch) = Weak::upgrade(&weak) {
                watch.request_refresh();
            }
        });
        inner.stop = Some(router.register(TOOL_LIST_CHANGED_METHOD, Some(handler)));
    }

    /// Records one notice (Go `requestToolsRefresh`): the revision moves even
    /// when a cycle is already running, so that cycle lists once more instead
    /// of settling on the older catalog.
    pub fn request_refresh(self: &Arc<Self>) {
        let mut inner = self.inner.lock().expect("watch mutex");
        if inner.closed {
            return;
        }
        inner.revision += 1;
        if inner.running {
            return;
        }
        inner.running = true;
        drop(inner);
        let weak = Arc::downgrade(self);
        self.scheduler.spawn(Box::new(move || {
            if let Some(watch) = Weak::upgrade(&weak) {
                watch.run_cycle();
            }
        }));
    }

    /// Ends the subscription and stops any timer (Go `stopToolListWatch`).
    pub fn stop(&self) {
        let (stop, timer) = {
            let mut inner = self.inner.lock().expect("watch mutex");
            inner.closed = true;
            inner.ttl.stop();
            (inner.stop.take(), inner.timer.take())
        };
        self.cancelled.store(true, Ordering::SeqCst);
        if let Some(stop) = stop {
            stop.unsubscribe();
        }
        if let Some(timer) = timer {
            timer.cancel();
        }
    }

    /// Records a successful listing's `ttlMs` hint and arms the re-read.
    pub fn note_ttl(self: &Arc<Self>, hint_ms: Option<i64>) {
        let delay = {
            let mut inner = self.inner.lock().expect("watch mutex");
            let closed = inner.closed;
            inner.ttl.note(hint_ms, closed)
        };
        self.arm(delay);
    }

    /// Re-arms the re-read after a failed one (Go `retryToolListTTL`).
    pub fn retry_ttl(self: &Arc<Self>) {
        let delay = {
            let mut inner = self.inner.lock().expect("watch mutex");
            let closed = inner.closed;
            inner.ttl.retry(closed)
        };
        self.arm(delay);
    }

    fn arm(self: &Arc<Self>, delay: Option<u64>) {
        // No decision means nothing to re-arm: a listing that carried no hint
        // leaves the timer it was armed with standing.
        let Some(delay_ms) = delay else {
            return;
        };
        if let Some(previous) = self.inner.lock().expect("watch mutex").timer.take() {
            previous.cancel();
        }
        if self.is_closed() {
            return;
        }
        let weak = Arc::downgrade(self);
        let timer = self.scheduler.after(
            delay_ms,
            Box::new(move || {
                if let Some(watch) = Weak::upgrade(&weak) {
                    watch.request_refresh();
                }
            }),
        );
        let mut inner = self.inner.lock().expect("watch mutex");
        if inner.closed {
            drop(inner);
            timer.cancel();
            return;
        }
        inner.timer = Some(timer);
    }

    fn changed(&self) -> Option<CatalogChanged> {
        self.inner
            .lock()
            .expect("watch mutex")
            .changed
            .as_ref()
            .cloned()
    }

    /// Drives one bounded catch-up cycle to convergence (Go
    /// `runToolRefreshes`).
    ///
    /// Every exit clears `running`; the settled exit does it under the lock
    /// that just compared the revision, so a notice arriving now either lands
    /// inside this cycle or starts the next one.
    pub fn run_cycle(self: &Arc<Self>) {
        let mut cycle = RefreshCycle::start(self.revision());
        loop {
            if !self.wait.wait(cycle.delay_ms(), &self.cancelled) {
                self.clear_running();
                return;
            }
            let closed = self.is_closed();
            if closed {
                self.clear_running();
                return;
            }

            let read = self.reader.read();
            let mut refused = false;
            match &read {
                Ok(read) => {
                    // The composition guard runs before the catalog is installed
                    // or published: a catalog that moved away from the session
                    // binding must never reach the model's tool surface.
                    let blocked = self.composition_guard().is_some_and(|guard| {
                        guard
                            .check(&self.spec.name, &read.catalog.fingerprint)
                            .is_err()
                    });
                    if blocked {
                        // A refused refresh is a failed one: the pinned catalog
                        // stands and the hint it was armed with re-arms.
                        refused = true;
                        self.retry_ttl();
                    } else {
                        let changed = self.cell.install(read.catalog.clone());
                        self.note_ttl(read.ttl_ms);
                        if changed {
                            let tools = self.cell.tools();
                            if let Some(callback) = self.changed() {
                                callback(&self.spec, &tools);
                            }
                        }
                    }
                }
                Err(_) => {
                    // An abandoned read leaves the catalog stale on purpose: the
                    // hint re-arms so a later notice can still find it.
                    self.retry_ttl();
                }
            }

            let closed = self.is_closed();
            let target = self.revision();
            let decision = cycle.finish(target, closed, read.is_err() || refused);
            match decision {
                CycleDecision::List { .. } => continue,
                // Every exit clears `running`, so a notice that raced the
                // settle (it saw a running cycle and returned) is left to the
                // next timer, the same window the Go deferred clear leaves.
                CycleDecision::Settled
                | CycleDecision::Stopped
                | CycleDecision::Rearm
                | CycleDecision::Abandoned
                | CycleDecision::Published => {
                    self.clear_running();
                    return;
                }
            }
        }
    }

    fn clear_running(&self) {
        self.inner.lock().expect("watch mutex").running = false;
    }
}

struct GateInner {
    next_id: u64,
    by_id: std::collections::BTreeMap<u64, CatalogChanged>,
    closed: bool,
}

/// The host's subscribers to catalog changes (Go `toolListWatchers`).
///
/// Subscribers outlive connections: one subscription hears from every server
/// the host still holds, in the order notices arrive.
pub struct ToolListGate {
    inner: Arc<Mutex<GateInner>>,
}

impl ToolListGate {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            inner: Arc::new(Mutex::new(GateInner {
                next_id: 0,
                by_id: std::collections::BTreeMap::new(),
                closed: false,
            })),
        })
    }

    /// Registers a subscriber. A closed gate registers nothing and returns
    /// `None`, the Go branch that hands back a no-op unsubscribe.
    pub fn subscribe(self: &Arc<Self>, callback: CatalogChanged) -> Option<ToolListSubscription> {
        let mut inner = self.inner.lock().expect("gate mutex");
        if inner.closed {
            return None;
        }
        inner.next_id += 1;
        let id = inner.next_id;
        inner.by_id.insert(id, callback);
        Some(ToolListSubscription {
            id,
            gate: self.inner.clone(),
            active: AtomicBool::new(true),
        })
    }

    pub fn subscriber_count(&self) -> usize {
        self.inner.lock().expect("gate mutex").by_id.len()
    }

    pub fn is_closed(&self) -> bool {
        self.inner.lock().expect("gate mutex").closed
    }

    /// Runs every subscriber over a refreshed catalog, off the lock so a
    /// callback may subscribe or unsubscribe another. Returns how many ran.
    pub fn publish(&self, spec: &Spec, tools: &[CatalogTool]) -> usize {
        let callbacks: Vec<CatalogChanged> = {
            let inner = self.inner.lock().expect("gate mutex");
            inner.by_id.values().cloned().collect()
        };
        for callback in &callbacks {
            callback(spec, tools);
        }
        callbacks.len()
    }

    /// Drops every subscriber; later notices publish to nobody.
    pub fn close(&self) -> usize {
        let mut inner = self.inner.lock().expect("gate mutex");
        inner.closed = true;
        let dropped = inner.by_id.len();
        inner.by_id.clear();
        dropped
    }
}

/// One subscription's handle. Dropping it unsubscribes, which is how a host
/// build that owns a subscription by lifetime ends it.
pub struct ToolListSubscription {
    id: u64,
    gate: Arc<Mutex<GateInner>>,
    active: AtomicBool,
}

impl ToolListSubscription {
    /// Removes this subscriber and no other. Idempotent.
    pub fn unsubscribe(&self) {
        if !self.active.swap(false, Ordering::SeqCst) {
            return;
        }
        let mut gate = self.gate.lock().expect("gate mutex");
        gate.by_id.remove(&self.id);
    }

    pub fn is_active(&self) -> bool {
        if !self.active.load(Ordering::SeqCst) {
            return false;
        }
        // A gate that closed took every subscriber with it, so a handle is
        // live only while the gate still holds it.
        self.gate
            .lock()
            .expect("gate mutex")
            .by_id
            .contains_key(&self.id)
    }
}

impl Drop for ToolListSubscription {
    fn drop(&mut self) {
        self.unsubscribe();
    }
}

/// Test seams shared with the proxy slice: a scheduler the test drives, a wait
/// that never sleeps, and a catalog builder.
#[cfg(test)]
pub(crate) mod testing {
    use std::collections::VecDeque;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};

    use serde_json::json;

    use super::super::catalog::{CatalogFailure, ToolCatalog, build_tool_catalog};
    use super::super::lifecycle::Spec;
    use super::super::types::McpTool;
    use super::{
        CatalogCell, CatalogRead, CatalogReader, RefreshScheduler, RefreshWait, TimerStop,
        ToolListWatch,
    };

    type QueuedTimer = (u64, Box<dyn FnOnce() + Send + Sync>, Arc<AtomicBool>);

    /// A scheduler the test drives: spawned runs and armed timers queue up
    /// instead of racing the assertions.
    #[derive(Default)]
    pub(crate) struct ManualScheduler {
        spawned: Mutex<Vec<Box<dyn FnOnce() + Send + Sync>>>,
        timers: Mutex<Vec<QueuedTimer>>,
    }

    impl ManualScheduler {
        pub(crate) fn run_spawned(&self) {
            loop {
                let run = self.spawned.lock().expect("scheduler mutex").pop();
                let Some(run) = run else { return };
                run();
            }
        }

        pub(crate) fn armed_ms(&self) -> Vec<u64> {
            self.timers
                .lock()
                .expect("scheduler mutex")
                .iter()
                .map(|(ms, _, _)| *ms)
                .collect()
        }

        pub(crate) fn fire_last(&self) {
            let timer = self.timers.lock().expect("scheduler mutex").pop();
            if let Some((_, run, _)) = timer {
                run();
            }
        }

        pub(crate) fn pending(&self) -> usize {
            self.timers.lock().expect("scheduler mutex").len()
        }

        /// Timers still armed: a cancelled handle stays in the queue, so the
        /// count alone cannot tell one from a live timer.
        pub(crate) fn live_pending(&self) -> usize {
            self.timers
                .lock()
                .expect("scheduler mutex")
                .iter()
                .filter(|(_, _, cancelled)| !cancelled.load(Ordering::SeqCst))
                .count()
        }

        pub(crate) fn spawned_len(&self) -> usize {
            self.spawned.lock().expect("scheduler mutex").len()
        }
    }

    impl RefreshScheduler for ManualScheduler {
        fn spawn(&self, run: Box<dyn FnOnce() + Send + Sync>) {
            self.spawned.lock().expect("scheduler mutex").push(run);
        }

        fn after(&self, delay_ms: u64, run: Box<dyn FnOnce() + Send + Sync>) -> TimerStop {
            let cancelled = Arc::new(AtomicBool::new(false));
            self.timers
                .lock()
                .expect("scheduler mutex")
                .push((delay_ms, run, cancelled.clone()));
            TimerStop::new(move || cancelled.store(true, Ordering::SeqCst))
        }
    }

    pub(crate) struct ImmediateWait;

    impl RefreshWait for ImmediateWait {
        fn wait(&self, _delay_ms: u64, cancelled: &AtomicBool) -> bool {
            !cancelled.load(Ordering::SeqCst)
        }
    }

    pub(crate) struct NeverWait;

    impl RefreshWait for NeverWait {
        fn wait(&self, _delay_ms: u64, _cancelled: &AtomicBool) -> bool {
            false
        }
    }

    pub(crate) fn spec() -> Spec {
        let mut spec = Spec::new("demo");
        spec.workspace_root = "/home/reasonix/project".to_string();
        spec
    }

    /// A catalog of the named tools, ready to install.
    pub(crate) fn catalog_of(names: &[&str]) -> ToolCatalog {
        let listed: Vec<McpTool> = names
            .iter()
            .map(|name| McpTool {
                name: (*name).to_string(),
                input_schema: Some(json!({"type": "object"})),
                ..Default::default()
            })
            .collect();
        let listed_refs: Vec<&McpTool> = listed.iter().collect();
        let (infos, tools) =
            build_tool_catalog(&spec(), &listed_refs, &|schema| Ok(schema.clone()));
        let fingerprint = tools
            .iter()
            .map(|tool| format!("{}:{}", tool.name, tool.schema))
            .collect::<Vec<_>>()
            .join("|");
        ToolCatalog {
            infos,
            tools,
            held: Vec::new(),
            followed: Vec::new(),
            fingerprint,
        }
    }

    fn reader_of(catalogs: Vec<ToolCatalog>) -> Arc<dyn CatalogReader> {
        let queue = Arc::new(Mutex::new(VecDeque::from(catalogs)));
        Arc::new(move || {
            let mut queue = queue.lock().expect("reader queue");
            match queue.pop_front() {
                Some(catalog) => Ok(CatalogRead::new(catalog, None)),
                None => Err(CatalogFailure::Names("no catalog scripted".into())),
            }
        })
    }

    /// A declared watch over a scripted reader, on the supplied clock.
    pub(crate) fn watch_over(
        name: &str,
        scheduler: Arc<dyn RefreshScheduler>,
        wait: Arc<dyn RefreshWait>,
        catalogs: Vec<ToolCatalog>,
    ) -> Arc<ToolListWatch> {
        let mut spec = spec();
        spec.name = name.to_string();
        ToolListWatch::new(
            spec,
            Some(Arc::new(super::super::notifications::SharedRouter::new())),
            true,
            reader_of(catalogs),
            CatalogCell::new(),
            scheduler,
            wait,
        )
    }

    /// The scheduler and wait an assembly binds, plus the driver that turns
    /// both off the clock.
    #[derive(Default)]
    pub(crate) struct ManualClock {
        scheduler: Arc<ManualScheduler>,
    }

    impl ManualClock {
        pub(crate) fn scheduler(&self) -> Arc<dyn RefreshScheduler> {
            self.scheduler.clone()
        }

        pub(crate) fn wait(&self) -> Arc<dyn RefreshWait> {
            Arc::new(ImmediateWait)
        }

        pub(crate) fn run(&self) {
            self.scheduler.run_spawned();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::testing::*;
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    use serde_json::json;

    use super::super::catalog::{CatalogFailure, CatalogTool};
    use super::super::composition::CompositionHook;

    fn watch(
        scheduler: Arc<ManualScheduler>,
        wait: Arc<dyn RefreshWait>,
        declared: bool,
        router: Option<Arc<SharedRouter>>,
        reader: Arc<dyn CatalogReader>,
    ) -> Arc<ToolListWatch> {
        ToolListWatch::new(
            spec(),
            router,
            declared,
            reader,
            CatalogCell::new(),
            scheduler,
            wait,
        )
    }

    fn scripted(reads: Vec<Result<CatalogRead, CatalogFailure>>) -> Arc<dyn CatalogReader> {
        let queue = Arc::new(Mutex::new(std::collections::VecDeque::from(reads)));
        Arc::new(move || {
            let mut queue = queue.lock().expect("reader queue");
            queue
                .pop_front()
                .unwrap_or_else(|| Err(CatalogFailure::Names("queue empty".into())))
        })
    }

    /// A watch over a caller-owned cell with the composition guard already
    /// bound, which is what a pinned client looks like.
    fn guarded_watch(
        name: &str,
        scheduler: Arc<ManualScheduler>,
        cell: Arc<CatalogCell>,
        reads: Vec<Result<CatalogRead, CatalogFailure>>,
        guard: Arc<super::super::composition::CompositionToolGuard>,
    ) -> Arc<ToolListWatch> {
        let mut spec = spec();
        spec.name = name.to_string();
        let watch = ToolListWatch::new(
            spec,
            Some(Arc::new(SharedRouter::new())),
            false,
            scripted(reads),
            cell,
            scheduler,
            Arc::new(ImmediateWait),
        );
        watch.attach_composition_guard(guard);
        watch
    }

    #[test]
    fn a_publish_reaches_every_subscriber_off_the_lock() {
        let gate = ToolListGate::new();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let first = {
            let seen = seen.clone();
            Arc::new(move |_spec: &Spec, tools: &[CatalogTool]| {
                seen.lock().expect("seen mutex").push(tools.len());
            }) as CatalogChanged
        };
        let second = {
            let seen = seen.clone();
            Arc::new(move |_spec: &Spec, tools: &[CatalogTool]| {
                seen.lock().expect("seen mutex").push(tools.len() * 10);
            }) as CatalogChanged
        };
        let first = gate.subscribe(first).expect("subscribed");
        let second = gate.subscribe(second).expect("subscribed");
        let tools = catalog_of(&["echo"]).tools;
        assert_eq!(gate.publish(&spec(), &tools), 2);
        assert_eq!(seen.lock().expect("seen mutex").as_slice(), [1, 10]);

        second.unsubscribe();
        assert_eq!(gate.subscriber_count(), 1);
        assert!(!second.is_active());
        assert_eq!(gate.publish(&spec(), &tools), 1);
        second.unsubscribe();
        assert_eq!(gate.subscriber_count(), 1);
        drop(first);
        assert_eq!(
            gate.subscriber_count(),
            0,
            "a dropped handle is the Rust lifetime that ends the Go context"
        );
    }

    #[test]
    fn a_dropped_handle_unsubscribes_and_a_closed_gate_takes_none() {
        let gate = ToolListGate::new();
        let hits = Arc::new(AtomicUsize::new(0));
        let callback = {
            let hits = hits.clone();
            Arc::new(move |_spec: &Spec, _tools: &[CatalogTool]| {
                hits.fetch_add(1, Ordering::SeqCst);
            }) as CatalogChanged
        };
        {
            let _held = gate.subscribe(callback).expect("subscribed");
            assert_eq!(gate.subscriber_count(), 1);
        }
        assert_eq!(gate.subscriber_count(), 0);

        assert_eq!(gate.close(), 0);
        assert!(gate.is_closed());
        assert!(
            gate.subscribe(Arc::new(|_: &Spec, _: &[CatalogTool]| {}))
                .is_none()
        );
        assert_eq!(gate.subscriber_count(), 0);
    }

    #[test]
    fn a_declared_connection_watches_and_an_undeclared_one_does_not() {
        let scheduler = Arc::new(ManualScheduler::default());
        let router = Arc::new(SharedRouter::new());
        let declared = watch(
            scheduler.clone(),
            Arc::new(ImmediateWait),
            true,
            Some(router.clone()),
            scripted(vec![]),
        );
        let hits = Arc::new(AtomicUsize::new(0));
        let callback = {
            let hits = hits.clone();
            Arc::new(move |_spec: &Spec, _tools: &[CatalogTool]| {
                hits.fetch_add(1, Ordering::SeqCst);
            }) as CatalogChanged
        };
        declared.start(callback.clone());

        router.dispatch(TOOL_LIST_CHANGED_METHOD, &json!({}));
        assert_eq!(declared.revision(), 1);
        assert!(declared.is_running());
        assert_eq!(scheduler.spawned_len(), 1);

        let silent = watch(
            scheduler.clone(),
            Arc::new(ImmediateWait),
            false,
            Some(router.clone()),
            scripted(vec![]),
        );
        silent.start(callback.clone());
        router.dispatch(TOOL_LIST_CHANGED_METHOD, &json!({}));
        assert_eq!(
            silent.revision(),
            0,
            "nothing is watched without a declaration"
        );
        assert_eq!(hits.load(Ordering::SeqCst), 0);

        let blind = watch(
            scheduler.clone(),
            Arc::new(ImmediateWait),
            true,
            None,
            scripted(vec![]),
        );
        blind.start(Arc::new(|_: &Spec, _: &[CatalogTool]| {}));
        assert_eq!(
            blind.revision(),
            0,
            "a transport that reads nothing watches nothing"
        );
    }

    #[test]
    fn notices_that_coalesce_before_a_cycle_list_once() {
        let scheduler = Arc::new(ManualScheduler::default());
        let watch = watch(
            scheduler.clone(),
            Arc::new(ImmediateWait),
            true,
            Some(Arc::new(SharedRouter::new())),
            scripted(vec![
                Ok(CatalogRead::new(catalog_of(&["echo"]), None)),
                Ok(CatalogRead::new(catalog_of(&["echo", "extra"]), None)),
            ]),
        );
        let seen = Arc::new(Mutex::new(Vec::new()));
        let callback = {
            let seen = seen.clone();
            Arc::new(move |_spec: &Spec, tools: &[CatalogTool]| {
                seen.lock().expect("seen mutex").push(tools.len());
            }) as CatalogChanged
        };
        watch.start(callback);

        watch.request_refresh();
        watch.request_refresh();
        scheduler.run_spawned();

        assert!(!watch.is_running(), "the cycle settled");
        assert_eq!(watch.revision(), 2);
        assert_eq!(
            seen.lock().expect("seen mutex").as_slice(),
            [1],
            "a notice that arrived before the cycle started is the cycle's target"
        );
        assert!(watch.cell().fingerprint().is_some());
    }

    #[test]
    fn a_notice_mid_read_lists_once_more_and_then_settles() {
        let scheduler = Arc::new(ManualScheduler::default());
        let reads = Arc::new(AtomicUsize::new(0));
        let slot: Arc<Mutex<Option<Arc<ToolListWatch>>>> = Arc::new(Mutex::new(None));
        let reader: Arc<dyn CatalogReader> = {
            let reads = reads.clone();
            let slot = slot.clone();
            Arc::new(move || {
                let first = reads.fetch_add(1, Ordering::SeqCst) == 0;
                if first && let Some(watched) = slot.lock().expect("slot mutex").as_ref() {
                    // A notice lands while this cycle is listing.
                    watched.request_refresh();
                }
                Ok(CatalogRead::new(
                    if first {
                        catalog_of(&["echo"])
                    } else {
                        catalog_of(&["echo", "extra"])
                    },
                    None,
                ))
            })
        };
        let watched = ToolListWatch::new(
            spec(),
            Some(Arc::new(SharedRouter::new())),
            false,
            reader,
            CatalogCell::new(),
            scheduler.clone(),
            Arc::new(ImmediateWait),
        );
        *slot.lock().expect("slot mutex") = Some(watched.clone());
        let seen = Arc::new(Mutex::new(Vec::new()));
        let callback = {
            let seen = seen.clone();
            Arc::new(move |_spec: &Spec, tools: &[CatalogTool]| {
                seen.lock().expect("seen mutex").push(tools.len());
            }) as CatalogChanged
        };
        watched.start(callback);

        watched.request_refresh();
        scheduler.run_spawned();

        assert!(!watched.is_running(), "the cycle settled after catching up");
        assert_eq!(watched.revision(), 2);
        assert_eq!(
            seen.lock().expect("seen mutex").as_slice(),
            [1, 2],
            "a notice mid-read earns one more list before the cycle settles"
        );
    }

    #[test]
    fn an_unchanged_catalog_publishes_nothing() {
        let scheduler = Arc::new(ManualScheduler::default());
        let watch = watch(
            scheduler.clone(),
            Arc::new(ImmediateWait),
            true,
            Some(Arc::new(SharedRouter::new())),
            scripted(vec![
                Ok(CatalogRead::new(catalog_of(&["echo"]), None)),
                Ok(CatalogRead::new(catalog_of(&["echo"]), None)),
            ]),
        );
        let hits = Arc::new(AtomicUsize::new(0));
        let callback = {
            let hits = hits.clone();
            Arc::new(move |_spec: &Spec, _tools: &[CatalogTool]| {
                hits.fetch_add(1, Ordering::SeqCst);
            }) as CatalogChanged
        };
        watch.start(callback);

        watch.request_refresh();
        scheduler.run_spawned();
        assert_eq!(hits.load(Ordering::SeqCst), 1);

        watch.request_refresh();
        scheduler.run_spawned();
        assert_eq!(
            hits.load(Ordering::SeqCst),
            1,
            "the same list arriving again is not a change"
        );
    }

    #[test]
    fn a_failed_read_rearms_the_ttl_hint_and_leaves_the_catalog() {
        let scheduler = Arc::new(ManualScheduler::default());
        let watch = watch(
            scheduler.clone(),
            Arc::new(ImmediateWait),
            true,
            Some(Arc::new(SharedRouter::new())),
            scripted(vec![
                Ok(CatalogRead::new(catalog_of(&["echo"]), Some(45_000))),
                Err(CatalogFailure::Names("boom".into())),
            ]),
        );
        watch.start(Arc::new(|_: &Spec, _: &[CatalogTool]| {}));

        watch.note_ttl(Some(45_000));
        assert_eq!(watch.armed_ttl_ms(), 45_000);
        assert_eq!(scheduler.armed_ms(), vec![45_000]);

        // The first cycle lists, then the next read fails: the listing must
        // stand and the hint must re-arm.
        watch.request_refresh();
        scheduler.run_spawned();
        assert!(!watch.is_running());
        assert_eq!(watch.cell().tools().len(), 1);

        watch.request_refresh();
        scheduler.run_spawned();
        assert!(!watch.is_running());
        assert_eq!(
            watch.armed_ttl_ms(),
            45_000,
            "one failed read re-arms the hint it was armed with"
        );
        assert_eq!(scheduler.live_pending(), 1);
        assert_eq!(
            watch.cell().tools().len(),
            1,
            "the failed read leaves the installed catalog standing"
        );
    }

    #[test]
    fn a_missing_hint_leaves_the_armed_timer_alone() {
        let scheduler = Arc::new(ManualScheduler::default());
        let watch = watch(
            scheduler.clone(),
            Arc::new(ImmediateWait),
            true,
            None,
            scripted(vec![]),
        );
        watch.start(Arc::new(|_: &Spec, _: &[CatalogTool]| {}));
        watch.note_ttl(Some(45_000));
        assert_eq!(scheduler.pending(), 1);
        watch.note_ttl(None);
        assert_eq!(
            scheduler.pending(),
            1,
            "a server that said nothing this time did not ask for no caching"
        );
        assert_eq!(watch.armed_ttl_ms(), 45_000);
    }

    #[test]
    fn a_timer_fire_records_a_notice_and_starts_a_cycle() {
        let scheduler = Arc::new(ManualScheduler::default());
        let watch = watch(
            scheduler.clone(),
            Arc::new(ImmediateWait),
            false,
            None,
            scripted(vec![Ok(CatalogRead::new(catalog_of(&["echo"]), None))]),
        );
        watch.start(Arc::new(|_: &Spec, _: &[CatalogTool]| {}));

        watch.note_ttl(Some(60_000));
        assert_eq!(scheduler.armed_ms(), vec![60_000]);
        scheduler.fire_last();

        assert_eq!(watch.revision(), 1);
        assert!(watch.is_running());
        scheduler.run_spawned();
        assert!(!watch.is_running());
        assert!(watch.cell().is_listed());
        assert_eq!(
            watch.armed_ttl_ms(),
            60_000,
            "the hint stands while a read that carried none leaves it alone"
        );
        assert_eq!(
            scheduler.live_pending(),
            0,
            "the read armed no second timer, and the fired one is spent"
        );
    }

    #[test]
    fn a_stopped_watch_ignores_notices_and_arms_nothing() {
        let scheduler = Arc::new(ManualScheduler::default());
        let router = Arc::new(SharedRouter::new());
        let watch = watch(
            scheduler.clone(),
            Arc::new(ImmediateWait),
            true,
            Some(router.clone()),
            scripted(vec![]),
        );
        watch.start(Arc::new(|_: &Spec, _: &[CatalogTool]| {}));
        watch.note_ttl(Some(60_000));
        assert_eq!(scheduler.pending(), 1);

        watch.stop();
        assert!(watch.is_closed());
        assert!(
            !router.dispatch(TOOL_LIST_CHANGED_METHOD, &json!({})),
            "a stopped watch unsubscribes its notice handler"
        );
        assert_eq!(watch.revision(), 0, "a stopped watch starts no cycle");
        assert_eq!(watch.armed_ttl_ms(), 0);
        assert_eq!(scheduler.pending(), 1, "the timer was cancelled, not fired");
        assert_eq!(scheduler.live_pending(), 0);
        watch.note_ttl(Some(60_000));
        assert_eq!(scheduler.pending(), 1, "a closed watch arms nothing");
    }

    #[test]
    fn a_wait_that_never_returns_starts_no_listing() {
        let scheduler = Arc::new(ManualScheduler::default());
        let watch = watch(
            scheduler.clone(),
            Arc::new(NeverWait),
            false,
            None,
            scripted(vec![Ok(CatalogRead::new(catalog_of(&["echo"]), None))]),
        );
        watch.start(Arc::new(|_: &Spec, _: &[CatalogTool]| {}));
        watch.request_refresh();
        scheduler.run_spawned();
        assert!(!watch.is_running());
        assert!(!watch.cell().is_listed());
    }

    #[test]
    fn a_pinned_guard_checks_the_fresh_read_before_the_catalog_is_installed() {
        let scheduler = Arc::new(ManualScheduler::default());
        let cell = CatalogCell::new();
        let stale = catalog_of(&["echo"]);
        let fresh = catalog_of(&["echo", "extra"]);
        cell.install(stale.clone());
        // The guard is pinned to the catalog the read will return. A guard that
        // compared against the cell it is installing into would refuse here,
        // because the cell still holds the older catalog.
        let guard = Arc::new(CompositionToolGuard::new(fresh.fingerprint.clone()));
        let watch = guarded_watch(
            "demo",
            scheduler.clone(),
            cell.clone(),
            vec![Ok(CatalogRead::new(fresh.clone(), Some(45_000)))],
            guard.clone(),
        );
        let hits = Arc::new(AtomicUsize::new(0));
        let callback = {
            let hits = hits.clone();
            Arc::new(move |_: &Spec, _: &[CatalogTool]| {
                hits.fetch_add(1, Ordering::SeqCst);
            }) as CatalogChanged
        };
        watch.start(callback);

        watch.request_refresh();
        scheduler.run_spawned();

        assert_eq!(
            cell.fingerprint(),
            Some(fresh.fingerprint.clone()),
            "the fresh read is what the guard judged and what was installed"
        );
        assert_eq!(hits.load(Ordering::SeqCst), 1);
        assert_eq!(watch.armed_ttl_ms(), 45_000);
        assert_eq!(guard.last_ruling().hook(), CompositionHook::Refresh);
        assert_eq!(guard.last_ruling().reason_code(), "matches_binding");
        assert_eq!(guard.checks(), 1);
    }

    #[test]
    fn a_drifted_refresh_publishes_nothing_and_keeps_the_pinned_catalog() {
        let scheduler = Arc::new(ManualScheduler::default());
        let cell = CatalogCell::new();
        let pinned = catalog_of(&["echo"]);
        let drifted = catalog_of(&["echo", "extra"]);
        cell.install(pinned.clone());
        let guard = Arc::new(CompositionToolGuard::new(pinned.fingerprint.clone()));
        let watch = guarded_watch(
            "demo",
            scheduler.clone(),
            cell.clone(),
            vec![Ok(CatalogRead::new(drifted, None))],
            guard.clone(),
        );
        let hits = Arc::new(AtomicUsize::new(0));
        let callback = {
            let hits = hits.clone();
            Arc::new(move |_: &Spec, _: &[CatalogTool]| {
                hits.fetch_add(1, Ordering::SeqCst);
            }) as CatalogChanged
        };
        watch.start(callback);
        watch.note_ttl(Some(45_000));

        watch.request_refresh();
        scheduler.run_spawned();

        assert_eq!(
            cell.fingerprint(),
            Some(pinned.fingerprint.clone()),
            "the drifted catalog is neither installed nor published"
        );
        assert_eq!(hits.load(Ordering::SeqCst), 0);
        assert!(guard.is_invalid());
        assert_eq!(guard.last_ruling().reason_code(), "differs_from_binding");
        assert_eq!(
            guard.last_ruling().error().map(ToString::to_string),
            Some("MCP demo tool contract differs from the session binding".to_owned())
        );
        assert_eq!(
            watch.armed_ttl_ms(),
            45_000,
            "a refused refresh re-arms the hint it was armed with"
        );
        assert!(!watch.is_running());
    }

    #[test]
    fn a_guard_that_went_invalid_is_not_repaired_by_a_later_matching_refresh() {
        let scheduler = Arc::new(ManualScheduler::default());
        let cell = CatalogCell::new();
        let pinned = catalog_of(&["echo"]);
        let drifted = catalog_of(&["echo", "extra"]);
        let guard = Arc::new(CompositionToolGuard::new(pinned.fingerprint.clone()));
        let watch = guarded_watch(
            "demo",
            scheduler.clone(),
            cell.clone(),
            vec![
                Ok(CatalogRead::new(drifted, None)),
                Ok(CatalogRead::new(pinned.clone(), None)),
            ],
            guard.clone(),
        );
        watch.start(Arc::new(|_: &Spec, _: &[CatalogTool]| {}));

        watch.request_refresh();
        scheduler.run_spawned();
        assert!(guard.is_invalid());

        watch.request_refresh();
        scheduler.run_spawned();
        assert_eq!(cell.fingerprint(), Some(pinned.fingerprint.clone()));
        assert!(
            guard.is_invalid(),
            "the session saw its contract move; the state outlives the refresh"
        );
        assert_eq!(
            guard
                .execute("demo")
                .expect_err("still refused")
                .to_string(),
            "MCP demo tool contract changed; this session cannot continue"
        );
    }

    #[test]
    fn the_wall_clock_timer_does_not_fire_early() {
        let watch = ToolListWatch::new(
            spec(),
            Some(Arc::new(SharedRouter::new())),
            false,
            scripted(vec![Ok(CatalogRead::new(catalog_of(&["echo"]), None))]),
            CatalogCell::new(),
            Arc::new(ThreadScheduler),
            Arc::new(ThreadWait),
        );
        watch.start(Arc::new(|_: &Spec, _: &[CatalogTool]| {}));
        watch.note_ttl(Some(30_000));
        assert_eq!(watch.armed_ttl_ms(), 30_000);
        // The clamped floor is 30s: nothing fires in a test-sized window, which
        // is what keeps a session off a poll.
        std::thread::sleep(Duration::from_millis(20));
        assert_eq!(watch.revision(), 0);
        watch.stop();
    }
}
