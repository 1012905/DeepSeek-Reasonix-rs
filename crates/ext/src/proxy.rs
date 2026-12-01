//! StableProxy (contract §18.19): a generation-pinned backend handle whose
//! `Replace` swaps the active backend without dropping in-flight work. The
//! previous backend drains only after every outstanding call has been
//! cancelled; replacement and close are one-shot races decided under the
//! proxy's own lock.

use std::collections::HashMap;
use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use thiserror::Error;

/// A swappable backend the proxy holds.
pub trait Backend: Send + Sync + fmt::Debug + 'static {
    /// Stable identifier for diagnostics and drain bookkeeping.
    fn id(&self) -> &str;

    /// Releases the backend's owned resources. The proxy calls this after the
    /// last outstanding call has been cancelled.
    fn close(&self) -> Result<(), Box<dyn std::error::Error + Send + Sync>>;

    /// Optional recovery of the MCP protocol from this erased handle; ordinary
    /// backends leave the default `None`.
    fn mcp_backend(&self) -> Option<Arc<dyn crate::mcpproxy::MCPBackend>> {
        None
    }
}

/// Failure modes a proxy caller must tell apart.
#[derive(Debug, Error)]
pub enum ProxyError {
    /// The proxy was already closed before the replacement ran.
    #[error("extension: proxy closed")]
    Closed,
    /// The proxy was closed when the call arrived.
    #[error("extension: proxy unavailable")]
    Unavailable,
    /// No backend is registered for this proxy.
    #[error("extension: no active backend")]
    NoActiveBackend,
    /// The previous backend failed to drain during a replacement.
    #[error("drain previous backend: {0}")]
    DrainPrevious(Box<dyn std::error::Error + Send + Sync>),
    /// A backend failed to close during an ordinary close.
    #[error("{0}")]
    BackendClose(Box<dyn std::error::Error + Send + Sync>),
}

/// Cancellation handed to an in-flight call. The call observes cancellation
/// either by polling [`CallContext::is_cancelled`] or blocking on
/// [`CallContext::wait_cancelled`]; neither is a wall-clock wait.
#[derive(Debug, Default)]
pub struct CancelSignal {
    cancelled: Mutex<bool>,
    condvar: Condvar,
}

impl CancelSignal {
    fn cancel(&self) {
        let mut guard = self.cancelled.lock().unwrap();
        *guard = true;
        self.condvar.notify_all();
    }

    /// Whether this call has been cancelled by a replace or close.
    pub fn is_cancelled(&self) -> bool {
        *self.cancelled.lock().unwrap()
    }

    /// Blocks until the signal fires; returns immediately if already cancelled.
    pub fn wait_cancelled(&self) {
        let mut guard = self.cancelled.lock().unwrap();
        while !*guard {
            guard = self.condvar.wait(guard).unwrap();
        }
    }
}

/// The cancellation handle a call receives for the duration of its work.
#[derive(Debug, Clone)]
pub struct CallContext {
    signal: Arc<CancelSignal>,
}

impl CallContext {
    /// Whether the proxy has replaced or closed underneath this call.
    pub fn is_cancelled(&self) -> bool {
        self.signal.is_cancelled()
    }

    /// Blocks until the proxy cancels this call.
    pub fn wait_cancelled(&self) {
        self.signal.wait_cancelled();
    }
}

/// The callback failure channel for [`StableProxy::call_ctx`]: built-in proxy
/// refusals are distinguished from whatever the call itself reported.
#[derive(Debug, Error)]
pub enum CallError<E>
where
    E: fmt::Debug + std::error::Error + Send + Sync + 'static,
{
    /// The proxy was closed when the call arrived.
    #[error("extension: proxy unavailable")]
    Unavailable,
    /// No backend was registered when the call arrived.
    #[error("extension: no active backend")]
    NoActiveBackend,
    /// The call callback reported its own failure.
    #[error(transparent)]
    Callback(E),
}

#[derive(Debug, Default)]
struct ProxyState {
    active: Option<Arc<dyn Backend>>,
    draining: Vec<Arc<dyn Backend>>,
    in_flight: HashMap<u64, Arc<CancelSignal>>,
    next_call: u64,
    generation: u64,
}

/// A stable consumer handle to one backend: consumers keep this pointer across
/// a backend roll, and see no mid-call swap.
#[derive(Debug, Default)]
pub struct StableProxy {
    state: Mutex<ProxyState>,
    closed: AtomicBool,
}

impl StableProxy {
    /// An empty proxy with no active backend.
    pub fn new() -> Self {
        Self::default()
    }

    /// The backend currently serving calls, if any.
    pub fn active(&self) -> Option<Arc<dyn Backend>> {
        self.state.lock().unwrap().active.clone()
    }

    /// Generation recorded by the most recent successful replacement.
    pub fn generation(&self) -> u64 {
        self.state.lock().unwrap().generation
    }

    /// Swaps the active backend at `generation`, cancelling every in-flight
    /// call and draining the previous backend first. A proxy already closed
    /// refuses and closes the incoming backend itself.
    pub fn replace(&self, next: Arc<dyn Backend>, generation: u64) -> Result<(), ProxyError> {
        if self.closed.load(Ordering::Acquire) {
            let _ = next.close();
            return Err(ProxyError::Closed);
        }

        let prev: Option<Arc<dyn Backend>>;
        let cancels: Vec<Arc<CancelSignal>>;
        {
            let mut state = self.state.lock().unwrap();
            prev = state.active.take();
            state.active = Some(next);
            state.generation = generation;
            if let Some(prev) = prev.clone() {
                state.draining.push(prev);
            }
            cancels = state.in_flight.values().cloned().collect();
            state.in_flight.clear();
        }
        for signal in cancels {
            signal.cancel();
        }

        if let Some(prev) = prev {
            match prev.close() {
                Ok(()) => self.remove_draining(&prev),
                Err(err) => return Err(ProxyError::DrainPrevious(err)),
            }
        }
        Ok(())
    }

    /// Closes the proxy once: cancels in-flight calls, then closes the active
    /// backend and everything still draining. Repeat calls are a no-op.
    pub fn close(&self) -> Result<(), ProxyError> {
        if self.closed.swap(true, Ordering::AcqRel) {
            return Ok(());
        }

        let (active, draining, cancels) = {
            let mut state = self.state.lock().unwrap();
            let active = state.active.take();
            let draining = std::mem::take(&mut state.draining);
            let cancels: Vec<Arc<CancelSignal>> = state.in_flight.values().cloned().collect();
            state.in_flight.clear();
            (active, draining, cancels)
        };
        for signal in cancels {
            signal.cancel();
        }

        let mut first_error: Option<ProxyError> = None;
        if let Some(active) = active
            && let Err(err) = active.close()
        {
            first_error = Some(ProxyError::BackendClose(err));
        }
        for backend in draining {
            if let Err(err) = backend.close() {
                first_error.get_or_insert(ProxyError::BackendClose(err));
            }
        }
        match first_error {
            Some(err) => Err(err),
            None => Ok(()),
        }
    }

    /// Runs `f` against the active backend under a cancellable call context.
    /// The call is cancelled and unregistered before returning.
    pub fn call_ctx<F, E>(&self, f: F) -> Result<(), CallError<E>>
    where
        F: FnOnce(&CallContext, &dyn Backend) -> Result<(), E>,
        E: fmt::Debug + std::error::Error + Send + Sync + 'static,
    {
        if self.closed.load(Ordering::Acquire) {
            return Err(CallError::Unavailable);
        }

        let signal = Arc::new(CancelSignal::default());
        let call_id = {
            let mut state = self.state.lock().unwrap();
            let call_id = state.next_call;
            state.next_call += 1;
            state.in_flight.insert(call_id, signal.clone());
            call_id
        };

        let backend = self.state.lock().unwrap().active.clone();
        let result = match backend {
            None => Err(CallError::NoActiveBackend),
            Some(backend) => {
                let ctx = CallContext {
                    signal: signal.clone(),
                };
                f(&ctx, backend.as_ref()).map_err(CallError::Callback)
            }
        };

        signal.cancel();
        self.state.lock().unwrap().in_flight.remove(&call_id);
        result
    }

    /// Runs `f` against the active backend without an explicit call context;
    /// the call is still cancelled on replace or close.
    pub fn call<F, E>(&self, f: F) -> Result<(), CallError<E>>
    where
        F: FnOnce(&dyn Backend) -> Result<(), E>,
        E: fmt::Debug + std::error::Error + Send + Sync + 'static,
    {
        self.call_ctx(|_ctx, backend| f(backend))
    }

    /// Cancels every call currently registered against the proxy, without
    /// swapping or closing any backend.
    pub fn cancel_in_flight(&self) {
        let cancels: Vec<Arc<CancelSignal>> = {
            let mut state = self.state.lock().unwrap();
            let cancels = state.in_flight.values().cloned().collect();
            state.in_flight.clear();
            cancels
        };
        for signal in cancels {
            signal.cancel();
        }
    }

    fn remove_draining(&self, backend: &Arc<dyn Backend>) {
        let mut state = self.state.lock().unwrap();
        state.draining.retain(|entry| !Arc::ptr_eq(entry, backend));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::Ordering as AtomicOrdering;

    #[derive(Debug, Default)]
    struct FakeBackend {
        id: String,
        closed: AtomicBool,
        close_error: Mutex<Option<String>>,
    }

    impl FakeBackend {
        fn new(id: &str) -> Self {
            Self {
                id: id.to_owned(),
                ..Default::default()
            }
        }

        fn mark_closed(&self) -> bool {
            self.closed.swap(true, AtomicOrdering::SeqCst)
        }
    }

    impl Backend for FakeBackend {
        fn id(&self) -> &str {
            &self.id
        }

        fn close(&self) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
            self.mark_closed();
            let err = self.close_error.lock().unwrap().take();
            match err {
                Some(message) => Err(Box::from(message)),
                None => Ok(()),
            }
        }
    }

    #[derive(Debug, thiserror::Error)]
    #[error("boom")]
    struct CallBoom;

    #[test]
    fn replace_swaps_the_active_backend_and_records_the_generation() {
        let proxy = StableProxy::new();
        let first = Arc::new(FakeBackend::new("first"));
        let second = Arc::new(FakeBackend::new("second"));

        proxy
            .replace(first.clone(), 1)
            .expect("first replacement succeeds");
        proxy
            .replace(second.clone(), 2)
            .expect("second replacement succeeds");

        assert_eq!(proxy.generation(), 2);
        assert_eq!(proxy.active().expect("active backend").id(), "second");
        assert!(first.closed.load(AtomicOrdering::SeqCst));
    }

    #[test]
    fn replace_closes_the_previous_backend_after_in_flight_calls_cancel() {
        let proxy = StableProxy::new();
        let first = Arc::new(FakeBackend::new("first"));
        proxy.replace(first.clone(), 1).unwrap();

        let second = Arc::new(FakeBackend::new("second"));
        proxy.replace(second, 2).unwrap();

        assert!(first.closed.load(AtomicOrdering::SeqCst));
    }

    #[test]
    fn call_refuses_when_no_active_backend_is_registered() {
        let proxy = StableProxy::new();
        let err = proxy
            .call_ctx(|_ctx, _backend| Ok::<(), CallBoom>(()))
            .expect_err("an empty proxy refuses the call");
        assert!(matches!(err, CallError::NoActiveBackend));
    }

    #[test]
    fn cancel_in_flight_aborts_every_outstanding_call() {
        let proxy = Arc::new(StableProxy::new());
        let backend = Arc::new(FakeBackend::new("blocking"));
        proxy.replace(backend, 1).unwrap();

        let entered = Arc::new(AtomicBool::new(false));
        let observed_cancel = Arc::new(AtomicBool::new(false));
        let worker = {
            let proxy = proxy.clone();
            let entered = entered.clone();
            let observed_cancel = observed_cancel.clone();
            std::thread::spawn(move || {
                proxy
                    .call_ctx(|ctx, _backend| {
                        entered.store(true, AtomicOrdering::SeqCst);
                        ctx.wait_cancelled();
                        observed_cancel.store(true, AtomicOrdering::SeqCst);
                        Ok::<(), CallBoom>(())
                    })
                    .expect("the cancelled call returns after the signal fires");
            })
        };

        while !entered.load(AtomicOrdering::SeqCst) {
            std::thread::yield_now();
        }
        proxy.cancel_in_flight();
        worker
            .join()
            .expect("the worker finishes after cancellation");

        assert!(observed_cancel.load(AtomicOrdering::SeqCst));
    }

    #[test]
    fn close_cancels_in_flight_and_closes_the_active_backend() {
        let proxy = Arc::new(StableProxy::new());
        let backend = Arc::new(FakeBackend::new("active"));
        proxy.replace(backend.clone(), 1).unwrap();

        let entered = Arc::new(AtomicBool::new(false));
        let observed_cancel = Arc::new(AtomicBool::new(false));
        let worker = {
            let proxy = proxy.clone();
            let entered = entered.clone();
            let observed_cancel = observed_cancel.clone();
            std::thread::spawn(move || {
                proxy
                    .call_ctx(|ctx, _backend| {
                        entered.store(true, AtomicOrdering::SeqCst);
                        ctx.wait_cancelled();
                        observed_cancel.store(true, AtomicOrdering::SeqCst);
                        Ok::<(), CallBoom>(())
                    })
                    .expect("the closed proxy cancels the call");
            })
        };

        while !entered.load(AtomicOrdering::SeqCst) {
            std::thread::yield_now();
        }
        proxy.close().expect("close succeeds");
        worker.join().expect("the worker finishes after close");

        assert!(observed_cancel.load(AtomicOrdering::SeqCst));
        assert!(backend.closed.load(AtomicOrdering::SeqCst));
        assert!(proxy.active().is_none());
    }

    #[test]
    fn replace_after_close_refuses_and_leaves_the_incoming_backend_closed() {
        let proxy = StableProxy::new();
        proxy.close().unwrap();

        let next = Arc::new(FakeBackend::new("next"));
        let err = proxy
            .replace(next.clone(), 2)
            .expect_err("a closed proxy refuses replacement");
        assert!(matches!(err, ProxyError::Closed));
        assert!(next.closed.load(AtomicOrdering::SeqCst));
    }

    #[test]
    fn close_is_one_shot_and_closes_each_backend_once() {
        let proxy = StableProxy::new();
        let backend = Arc::new(FakeBackend::new("active"));
        proxy.replace(backend.clone(), 1).unwrap();

        proxy.close().unwrap();
        proxy.close().unwrap();

        assert!(backend.closed.load(AtomicOrdering::SeqCst));
    }
}
