//! MCP proxy (contract §18.15): the stable consumer handle for one MCP server
//! name, wrapping a [`StableProxy`]. Tool schemas and the provider-visible
//! prefix stay owned by the runtime snapshot; this layer only swaps the live
//! process behind the handle and cancels in-flight calls on replace or close.

use crate::proxy::{Backend, CallContext, CallError, ProxyError, StableProxy};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use thiserror::Error;

/// A backend that speaks the MCP tool-call protocol over the proxy.
pub trait MCPBackend: Backend {
    /// Calls one tool on the live process, returning the raw tool result bytes.
    fn call(&self, ctx: &CallContext, tool: &str, args: &[u8]) -> Result<Vec<u8>, McpProxyError>;
}

/// Failure modes an MCP proxy caller must tell apart.
#[derive(Debug, Error)]
pub enum McpProxyError {
    /// No backend is registered, or the proxy was closed when the call arrived.
    #[error("extension: MCP proxy unavailable")]
    Unavailable,
    /// The registered backend does not speak the MCP call protocol.
    #[error("extension: MCP backend type mismatch")]
    TypeMismatch,
    /// The stable proxy itself refused or failed to drain a backend.
    #[error(transparent)]
    Inner(#[from] ProxyError),
}

/// Erases the MCP protocol from the stable backend handle while exposing the
/// typed backend through the backend downcast hook.
#[derive(Debug)]
struct BackendAdapter {
    inner: Arc<dyn MCPBackend>,
}

impl Backend for BackendAdapter {
    fn id(&self) -> &str {
        self.inner.id()
    }

    fn close(&self) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        self.inner.close()
    }

    fn mcp_backend(&self) -> Option<Arc<dyn MCPBackend>> {
        Some(self.inner.clone())
    }
}

/// The stable handle consumers keep for one MCP server name.
#[derive(Debug)]
pub struct MCPProxy {
    name: String,
    inner: StableProxy,
}

impl MCPProxy {
    /// An empty proxy for `name`; the first replacement registers a backend.
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            inner: StableProxy::new(),
        }
    }

    /// The server name this proxy serves.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Swaps the live backend at `generation`, cancelling in-flight calls and
    /// draining the previous one.
    pub fn replace(&self, next: Arc<dyn MCPBackend>, generation: u64) -> Result<(), McpProxyError> {
        let adapter = Arc::new(BackendAdapter { inner: next });
        self.inner.replace(adapter, generation)?;
        Ok(())
    }

    /// Generation recorded by the most recent successful replacement.
    pub fn generation(&self) -> u64 {
        self.inner.generation()
    }

    /// Cancels every outstanding call without swapping the backend.
    pub fn cancel_in_flight(&self) {
        self.inner.cancel_in_flight();
    }

    /// Closes the proxy: cancels in-flight calls and closes the backend.
    pub fn close(&self) -> Result<(), McpProxyError> {
        self.inner.close()?;
        Ok(())
    }

    /// Calls `tool` on the active backend. Fails fast when no backend is
    /// registered; in-flight calls are cancelled on replace or close.
    pub fn call(&self, tool: &str, args: &[u8]) -> Result<Vec<u8>, McpProxyError> {
        let mut outcome: Result<Vec<u8>, McpProxyError> = Err(McpProxyError::TypeMismatch);
        self.inner
            .call_ctx(|ctx, backend| {
                let Some(mcp) = backend.mcp_backend() else {
                    outcome = Err(McpProxyError::TypeMismatch);
                    return Ok::<(), McpProxyError>(());
                };
                outcome = mcp.call(ctx, tool, args);
                Ok::<(), McpProxyError>(())
            })
            .map_err(|err| match err {
                CallError::Unavailable => McpProxyError::Inner(ProxyError::Unavailable),
                CallError::NoActiveBackend => McpProxyError::Inner(ProxyError::NoActiveBackend),
                CallError::Callback(err) => err,
            })?;
        outcome
    }
}

/// One proxy per server name, created on demand; `close` drains every proxy.
#[derive(Debug, Default)]
pub struct MCPProxySet {
    proxies: Mutex<HashMap<String, Arc<MCPProxy>>>,
}

impl MCPProxySet {
    /// An empty set.
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns the proxy for `name`, creating it on first access.
    pub fn get(&self, name: &str) -> Arc<MCPProxy> {
        let mut proxies = self.proxies.lock().unwrap();
        proxies
            .entry(name.to_owned())
            .or_insert_with(|| Arc::new(MCPProxy::new(name)))
            .clone()
    }

    /// Cancels every in-flight call across every proxy without closing the
    /// proxies (Go `CancelInFlightMCP`): pending backends abort their reads;
    /// replacement and close still own the full drain afterwards.
    pub fn cancel_in_flight(&self) {
        let proxies: Vec<Arc<MCPProxy>> = {
            let proxies = self.proxies.lock().unwrap();
            proxies.values().cloned().collect()
        };
        for proxy in proxies {
            proxy.cancel_in_flight();
        }
    }

    /// Closes and drains every proxy in the set; the first close failure wins.
    pub fn close(&self) -> Result<(), McpProxyError> {
        let proxies: Vec<Arc<MCPProxy>> = {
            let mut proxies = self.proxies.lock().unwrap();
            proxies.drain().map(|(_, proxy)| proxy).collect()
        };
        let mut first_error: Option<McpProxyError> = None;
        for proxy in proxies {
            if let Err(err) = proxy.close() {
                first_error.get_or_insert(err);
            }
        }
        match first_error {
            Some(err) => Err(err),
            None => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering as AtomicOrdering};

    #[derive(Debug, Default)]
    struct FakeMCP {
        server: String,
        closed: AtomicBool,
        calls: Mutex<Vec<(String, Vec<u8>)>>,
        reply: Vec<u8>,
        blocks: bool,
        entered: Arc<AtomicBool>,
        observed_cancel: Arc<AtomicBool>,
    }

    impl FakeMCP {
        fn new(server: &str, reply: &[u8]) -> Self {
            Self {
                server: server.to_owned(),
                reply: reply.to_owned(),
                ..Default::default()
            }
        }
    }

    impl Backend for FakeMCP {
        fn id(&self) -> &str {
            &self.server
        }

        fn close(&self) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
            self.closed.store(true, AtomicOrdering::SeqCst);
            Ok(())
        }
    }

    impl MCPBackend for FakeMCP {
        fn call(
            &self,
            ctx: &CallContext,
            tool: &str,
            args: &[u8],
        ) -> Result<Vec<u8>, McpProxyError> {
            self.calls
                .lock()
                .unwrap()
                .push((tool.to_owned(), args.to_vec()));
            if self.blocks {
                self.entered.store(true, AtomicOrdering::SeqCst);
                ctx.wait_cancelled();
                self.observed_cancel.store(true, AtomicOrdering::SeqCst);
            }
            Ok(self.reply.clone())
        }
    }

    #[test]
    fn call_fails_fast_without_a_registered_backend() {
        let proxy = MCPProxy::new("filesystem");
        let err = proxy
            .call("read", b"{}")
            .expect_err("an empty proxy refuses the call");
        assert!(matches!(
            err,
            McpProxyError::Inner(ProxyError::NoActiveBackend)
        ));
    }

    #[test]
    fn replace_then_call_routes_to_the_active_backend() {
        let proxy = MCPProxy::new("filesystem");
        let first = Arc::new(FakeMCP::new("filesystem", b"first"));
        let second = Arc::new(FakeMCP::new("filesystem", b"second"));

        proxy.replace(first.clone(), 1).unwrap();
        proxy.replace(second.clone(), 2).unwrap();

        let reply = proxy.call("read", b"{\"path\":\"/tmp\"}").unwrap();
        assert_eq!(reply, b"second");
        assert!(first.closed.load(AtomicOrdering::SeqCst));
        assert_eq!(second.calls.lock().unwrap().len(), 1);
        assert_eq!(proxy.generation(), 2);
    }

    #[test]
    fn in_flight_calls_are_cancelled_on_replace() {
        let proxy = Arc::new(MCPProxy::new("filesystem"));
        let first = Arc::new(FakeMCP {
            blocks: true,
            entered: Arc::new(AtomicBool::new(false)),
            observed_cancel: Arc::new(AtomicBool::new(false)),
            ..FakeMCP::new("filesystem", b"first")
        });
        let second = Arc::new(FakeMCP::new("filesystem", b"second"));
        proxy.replace(first.clone(), 1).unwrap();

        let entered = first.entered.clone();
        let observed = first.observed_cancel.clone();
        let worker = {
            let proxy = proxy.clone();
            std::thread::spawn(move || {
                let _ = proxy.call("read", b"{}");
            })
        };

        while !entered.load(AtomicOrdering::SeqCst) {
            std::thread::yield_now();
        }
        proxy.replace(second, 2).unwrap();
        worker
            .join()
            .expect("the cancelled call returns after replacement");

        assert!(observed.load(AtomicOrdering::SeqCst));
    }

    #[test]
    fn the_set_creates_proxies_on_demand_and_close_drains_every_proxy() {
        let set = MCPProxySet::new();
        let first = set.get("filesystem");
        let again = set.get("filesystem");
        let second = set.get("memory");

        assert!(Arc::ptr_eq(&first, &again));
        assert_ne!(first.name(), second.name());

        let backend_a = Arc::new(FakeMCP::new("filesystem", b"a"));
        let backend_b = Arc::new(FakeMCP::new("memory", b"b"));
        first.replace(backend_a.clone(), 1).unwrap();
        second.replace(backend_b.clone(), 1).unwrap();

        set.close().expect("draining the set succeeds");
        assert!(backend_a.closed.load(AtomicOrdering::SeqCst));
        assert!(backend_b.closed.load(AtomicOrdering::SeqCst));
    }

    #[test]
    fn the_sweep_cancels_in_flight_calls_on_every_proxy() {
        let set = MCPProxySet::new();
        let blocking = |server: &str| {
            Arc::new(FakeMCP {
                blocks: true,
                entered: Arc::new(AtomicBool::new(false)),
                observed_cancel: Arc::new(AtomicBool::new(false)),
                ..FakeMCP::new(server, b"blocked")
            })
        };
        let backend_a = blocking("filesystem");
        let backend_b = blocking("memory");
        let proxy_a = set.get("filesystem");
        let proxy_b = set.get("memory");
        proxy_a.replace(backend_a.clone(), 1).unwrap();
        proxy_b.replace(backend_b.clone(), 1).unwrap();

        let entered_a = backend_a.entered.clone();
        let entered_b = backend_b.entered.clone();
        let observed_a = backend_a.observed_cancel.clone();
        let observed_b = backend_b.observed_cancel.clone();
        let worker_a = {
            let proxy = proxy_a.clone();
            std::thread::spawn(move || {
                let _ = proxy.call("read", b"{}");
            })
        };
        let worker_b = {
            let proxy = proxy_b.clone();
            std::thread::spawn(move || {
                let _ = proxy.call("read", b"{}");
            })
        };

        while !entered_a.load(AtomicOrdering::SeqCst) || !entered_b.load(AtomicOrdering::SeqCst) {
            std::thread::yield_now();
        }
        set.cancel_in_flight();
        worker_a.join().expect("cancelled call returns");
        worker_b.join().expect("cancelled call returns");

        assert!(observed_a.load(AtomicOrdering::SeqCst));
        assert!(observed_b.load(AtomicOrdering::SeqCst));
    }
}
