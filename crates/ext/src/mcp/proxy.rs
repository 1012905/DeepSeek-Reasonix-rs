//! Stable per-server proxies and the host that publishes them (MCP-035).
//!
//! Oracle: `internal/ext/plugin/proxy.go` (`serverProxy`, `ReplaceServerBackend`,
//! `CancelInFlightMCP`, `lookupClientLocked`, `closeServerProxies`). Contract
//! `docs/contracts/mcp.md` §29.
//!
//! A rolling backend must not move the names the model sees: tool prefixes and
//! schemas stay owned by the registry while only the connection underneath
//! changes. The proxy is that stable handle. Replacing it publishes the proxy
//! and the host's client slice under one lock, so a scope rollback cannot
//! remove the connection between the two writes and leave a proxy pointing at a
//! closed client.
//!
//! The host lock is a mutex here, not a `&mut self`: the refresh path of
//! MCP-028 re-reads the host from another thread and needs the same identity
//! check this lock provides.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Weak};

use super::catalog_gate::{CatalogChanged, ToolListGate, ToolListSubscription, ToolListWatch};
use super::composition::{
    CompositionError, CompositionGuardSet, CompositionRuling, CompositionToolGuard,
};
use super::registration_scope::{ClientRegistry, RegistrationScope};

/// One live MCP connection as a host holds it (Go `*Client`).
///
/// The proxy only needs what identity checks and teardown require; the session,
/// transport and catalog hang off the concrete type the host stores.
pub trait HostedClient: Send + Sync {
    /// The server name this connection publishes under.
    fn name(&self) -> &str;

    /// The connection's catalog freshness state, when it has one.
    fn tool_list_watch(&self) -> Option<Arc<ToolListWatch>> {
        None
    }

    /// Shuts the connection down. Idempotent: a replacement and a detach may
    /// both reach it.
    fn close(&self);
}

/// Why a proxy or a host replace was refused.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ProxyError {
    #[error("plugin: empty server name")]
    EmptyServerName,
    #[error("plugin: host closed")]
    HostClosed,
    #[error("plugin: server proxy {name:?} closed")]
    ProxyClosed { name: String },
    #[error("plugin: registration scope aborted")]
    RegistrationScopeAborted,
}

struct ProxyInner {
    active: Option<Arc<dyn HostedClient>>,
    generation: u64,
}

/// A stable handle for one MCP server name (Go `serverProxy`).
pub struct ServerProxy {
    name: String,
    inner: Mutex<ProxyInner>,
    closed: AtomicBool,
}

impl ServerProxy {
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            inner: Mutex::new(ProxyInner {
                active: None,
                generation: 0,
            }),
            closed: AtomicBool::new(false),
        }
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn is_closed(&self) -> bool {
        self.closed.load(Ordering::SeqCst)
    }

    /// The live backend, if any.
    pub fn client(&self) -> Option<Arc<dyn HostedClient>> {
        self.inner.lock().expect("proxy mutex").active.clone()
    }

    /// The runtime generation that published the live backend.
    pub fn generation(&self) -> u64 {
        self.inner.lock().expect("proxy mutex").generation
    }

    /// Installs `next` and returns what it displaced (Go `swap`).
    ///
    /// The closed check happens under the same lock that publishes, so a
    /// backend cannot land after `close` cleared the slot.
    pub fn swap(
        &self,
        next: Option<Arc<dyn HostedClient>>,
        generation: u64,
    ) -> Result<Option<Arc<dyn HostedClient>>, ProxyError> {
        let mut inner = self.inner.lock().expect("proxy mutex");
        if self.closed.load(Ordering::SeqCst) {
            return Err(ProxyError::ProxyClosed {
                name: self.name.clone(),
            });
        }
        let prev = inner.active.take();
        inner.active = next;
        inner.generation = generation;
        Ok(prev)
    }

    /// Swaps in `next` and tears down what no longer serves (Go `replace`).
    ///
    /// A refused swap closes `next`: the caller built a connection it can no
    /// longer publish, so leaving it open would leak a child.
    pub fn replace(
        &self,
        next: Option<Arc<dyn HostedClient>>,
        generation: u64,
    ) -> Result<(), ProxyError> {
        let prev = match self.swap(next.clone(), generation) {
            Ok(prev) => prev,
            Err(err) => {
                if let Some(next) = next {
                    next.close();
                }
                return Err(err);
            }
        };
        if let Some(prev) = prev
            && let Some(next) = &next
            && !Arc::ptr_eq(&prev, next)
        {
            prev.close();
        }
        Ok(())
    }

    /// Clears the active backend only when it is the exact instance being
    /// removed (Go `detachIf`). The caller closes it after releasing the host.
    pub fn detach_if(&self, client: &Arc<dyn HostedClient>) -> bool {
        let mut inner = self.inner.lock().expect("proxy mutex");
        match &inner.active {
            Some(active) if Arc::ptr_eq(active, client) => {
                inner.active = None;
                true
            }
            _ => false,
        }
    }

    /// Shuts the proxy and closes whatever still serves (Go `close`).
    pub fn close(&self) {
        if self.closed.swap(true, Ordering::SeqCst) {
            return;
        }
        let active = self.inner.lock().expect("proxy mutex").active.take();
        if let Some(active) = active {
            active.close();
        }
    }
}

struct HostInner {
    closed: bool,
    generation: u64,
    proxies: BTreeMap<String, Arc<ServerProxy>>,
    clients: Vec<Arc<dyn HostedClient>>,
}

/// The host's live connections and their stable proxies (Go `Host`, minus the
/// catalog and status surfaces other slices own).
pub struct ServerHost {
    inner: Mutex<HostInner>,
    registry: ClientRegistry,
    gate: Arc<ToolListGate>,
    composition: CompositionGuardSet,
}

impl ServerHost {
    pub fn new() -> Arc<Self> {
        Self::with_gate(ToolListGate::new())
    }

    /// Builds a host over an externally owned gate, so a subscriber registered
    /// before the first connection survives the host's own construction order.
    pub fn with_gate(gate: Arc<ToolListGate>) -> Arc<Self> {
        Arc::new(Self {
            inner: Mutex::new(HostInner {
                closed: false,
                generation: 0,
                proxies: BTreeMap::new(),
                clients: Vec::new(),
            }),
            registry: ClientRegistry::new(),
            gate,
            composition: CompositionGuardSet::new(),
        })
    }

    pub fn gate(&self) -> Arc<ToolListGate> {
        self.gate.clone()
    }

    pub fn is_closed(&self) -> bool {
        self.inner.lock().expect("host mutex").closed
    }

    pub fn generation(&self) -> u64 {
        self.inner.lock().expect("host mutex").generation
    }

    pub fn client_count(&self) -> usize {
        self.inner.lock().expect("host mutex").clients.len()
    }

    /// The connected servers' names, in connection order.
    pub fn server_names(&self) -> Vec<String> {
        self.inner
            .lock()
            .expect("host mutex")
            .clients
            .iter()
            .map(|client| client.name().to_string())
            .collect()
    }

    pub fn proxy(&self, name: &str) -> Option<Arc<ServerProxy>> {
        self.inner
            .lock()
            .expect("host mutex")
            .proxies
            .get(name)
            .cloned()
    }

    /// Reports a server's refreshed tool set after it sends
    /// `notifications/tools/list_changed` (Go `SubscribeToolListChanges`).
    ///
    /// Startup catalogs are not replayed: the caller registered those when it
    /// connected the server. A closed host registers nothing and returns `None`,
    /// the Go branch that hands back a no-op unsubscribe.
    pub fn subscribe_tool_list_changes(
        self: &Arc<Self>,
        callback: CatalogChanged,
    ) -> Option<ToolListSubscription> {
        if self.is_closed() {
            return None;
        }
        self.gate.subscribe(callback)
    }

    /// Swaps the live client for `name` behind a stable proxy
    /// (Go `ReplaceServerBackend`).
    ///
    /// `generation` is the runtime generation performing the replace. The
    /// proxy and the client slice move under one host lock; the tool-list
    /// binding and the previous client's teardown happen after it is released.
    pub fn replace_server_backend(
        self: &Arc<Self>,
        name: &str,
        next: Option<Arc<dyn HostedClient>>,
        generation: u64,
        scope: Option<&RegistrationScope>,
    ) -> Result<(), ProxyError> {
        let name = name.trim();
        if name.is_empty() {
            if let Some(next) = next {
                next.close();
            }
            return Err(ProxyError::EmptyServerName);
        }

        let mut inner = self.inner.lock().expect("host mutex");
        if inner.closed {
            drop(inner);
            if let Some(next) = next {
                next.close();
            }
            return Err(ProxyError::HostClosed);
        }
        let proxy = match inner.proxies.get(name) {
            Some(proxy) => proxy.clone(),
            None => {
                let proxy = Arc::new(ServerProxy::new(name));
                inner.proxies.insert(name.to_string(), proxy.clone());
                proxy
            }
        };

        let next = match next {
            Some(next) => next,
            // A hand-over to nothing: detach the exact instance and close it
            // after the host lock is released.
            None => {
                let prev = proxy.swap(None, generation);
                return match prev {
                    Ok(prev) => {
                        if let Some(prev) = prev {
                            inner.clients.retain(|client| !Arc::ptr_eq(client, &prev));
                            drop(inner);
                            prev.close();
                        }
                        Ok(())
                    }
                    Err(err) => Err(err),
                };
            }
        };

        if let Some(prev) = proxy.client()
            && Arc::ptr_eq(&prev, &next)
        {
            // The same instance: nothing to register, nothing to close.
            let swapped = proxy.swap(Some(next), generation);
            drop(inner);
            return swapped.map(|_| ());
        }

        // Record the connection before publishing it, so a scope that was
        // already rolled back refuses here and leaves no client behind.
        let registered = match scope {
            Some(scope) => self
                .registry
                .register_in_scope(name, scope)
                .map(|_| ())
                .map_err(|_| ProxyError::RegistrationScopeAborted),
            None => {
                self.registry.register(name);
                Ok(())
            }
        };
        if let Err(err) = registered {
            drop(inner);
            next.close();
            return Err(err);
        }
        inner.clients.push(next.clone());

        let replaced = match proxy.swap(Some(next.clone()), generation) {
            Ok(replaced) => replaced,
            Err(err) => {
                inner.clients.retain(|client| !Arc::ptr_eq(client, &next));
                drop(inner);
                next.close();
                return Err(err);
            }
        };
        let displaced = match replaced {
            Some(replaced) if !Arc::ptr_eq(&replaced, &next) => {
                inner
                    .clients
                    .retain(|client| !Arc::ptr_eq(client, &replaced));
                Some(replaced)
            }
            _ => None,
        };
        drop(inner);
        self.bind_tool_list_changes(&next);
        self.attach_composition_guard(&next);
        if let Some(displaced) = displaced {
            displaced.close();
        }
        Ok(())
    }

    /// Pins the first catalog a composition session saw
    /// (Go `Host.PinCompositionTools`).
    ///
    /// Reads the live catalog fingerprint off the connection's refresh state,
    /// stores the guard in the host map and binds it to that connection, so
    /// every later refresh on this client runs the contract check. Returns the
    /// pinned fingerprint hex. `expected` is the contract a session already
    /// recorded: a non-empty value that disagrees refuses before anything is
    /// stored.
    pub fn pin_composition_tools(
        &self,
        name: &str,
        expected: &str,
    ) -> Result<String, CompositionError> {
        let key = name.trim();
        let inner = self.inner.lock().expect("host mutex");
        if inner.closed {
            return Err(CompositionError::NotConnected(key.to_owned()));
        }
        let client = inner
            .proxies
            .get(key)
            .and_then(|proxy| proxy.client())
            .or_else(|| {
                inner
                    .clients
                    .iter()
                    .find(|client| client.name() == key)
                    .cloned()
            })
            .ok_or_else(|| CompositionError::NotConnected(key.to_owned()))?;
        let watch = client.tool_list_watch();
        let guard = self.composition.pin_live(client.name(), expected, || {
            watch.as_ref().and_then(|watch| watch.cell().fingerprint())
        })?;
        if let Some(watch) = &watch {
            watch.attach_composition_guard(guard.clone());
        }
        Ok(guard.fingerprint().to_owned())
    }

    /// Re-binds a stored guard on a connection the host just published
    /// (Go `attachCompositionGuard`), so drift is caught across reconnects,
    /// not only on the connection that bound the contract.
    fn attach_composition_guard(&self, client: &Arc<dyn HostedClient>) {
        let Some(watch) = client.tool_list_watch() else {
            return;
        };
        if let Some(guard) = self.composition.attach(client.name()) {
            watch.attach_composition_guard(guard);
        }
    }

    /// The guard bound to one server: the host map is authoritative, and a
    /// connection's bound guard is the same object.
    pub fn composition_guard(&self, name: &str) -> Option<Arc<CompositionToolGuard>> {
        let key = name.trim();
        if let Some(guard) = self.composition.attach(key) {
            return Some(guard);
        }
        self.lookup_client(key)
            .and_then(|client| client.tool_list_watch())
            .and_then(|watch| watch.composition_guard())
    }

    /// The last composition ruling one server reached.
    pub fn composition_ruling(&self, name: &str) -> Option<CompositionRuling> {
        self.composition_guard(name)
            .map(|guard| guard.last_ruling())
    }

    /// Host sweep: any invalid guard reports its server
    /// (Go `Host.CompositionContractError`).
    pub fn composition_contract_error(&self) -> Option<CompositionError> {
        self.composition.contract_error()
    }

    /// The execution-time composition block a tool call must meet before any
    /// provider or tool work starts (`compositionContractError` at the client
    /// boundary).
    ///
    /// An unpinned server passes: nothing was bound for it, so nothing
    /// constrains the call.
    pub fn check_tool_call(&self, name: &str) -> Result<(), CompositionError> {
        let key = name.trim();
        match self.composition_guard(key) {
            Some(guard) => guard.execute(key),
            None => Ok(()),
        }
    }

    /// Closes every proxied backend so a generation drain aborts mid-call
    /// work (Go `CancelInFlightMCP`).
    pub fn cancel_in_flight(&self) {
        let proxies: Vec<Arc<ServerProxy>> = {
            let inner = self.inner.lock().expect("host mutex");
            inner.proxies.values().cloned().collect()
        };
        for proxy in proxies {
            if let Some(client) = proxy.client() {
                client.close();
            }
        }
    }

    /// The active exact client for `name`, through its proxy first and the
    /// client slice second (Go `lookupClientLocked`).
    pub fn lookup_client(&self, name: &str) -> Option<Arc<dyn HostedClient>> {
        let inner = self.inner.lock().expect("host mutex");
        if inner.closed {
            return None;
        }
        if let Some(proxy) = inner.proxies.get(name)
            && let Some(client) = proxy.client()
        {
            return Some(client);
        }
        inner
            .clients
            .iter()
            .find(|client| client.name() == name)
            .cloned()
    }

    /// Starts watching one published connection's notices, filtered so only a
    /// connection this host still holds may publish (Go `bindToolListChanges`).
    pub fn bind_tool_list_changes(self: &Arc<Self>, client: &Arc<dyn HostedClient>) {
        let Some(watch) = client.tool_list_watch() else {
            return;
        };
        let host = Arc::downgrade(self);
        let publishing: Weak<dyn HostedClient> = Arc::downgrade(client);
        let gate = self.gate.clone();
        let name = client.name().to_string();
        watch.start(Arc::new(move |spec, tools| {
            let Some(host) = host.upgrade() else {
                return;
            };
            let Some(live) = host.lookup_client(&name) else {
                return;
            };
            let Some(publishing) = publishing.upgrade() else {
                return;
            };
            if !Arc::ptr_eq(&live, &publishing) {
                // A replaced connection must not re-register tools over the
                // one that succeeded it.
                return;
            }
            gate.publish(spec, tools);
        }));
    }

    /// Closes every connection and drops every subscriber. Idempotent.
    pub fn close(&self) {
        let (clients, proxies) = {
            let mut inner = self.inner.lock().expect("host mutex");
            if inner.closed {
                return;
            }
            inner.closed = true;
            inner.generation += 1;
            (
                std::mem::take(&mut inner.clients),
                std::mem::take(&mut inner.proxies),
            )
        };
        for client in &clients {
            client.close();
        }
        for proxy in proxies.values() {
            proxy.close();
        }
        self.composition.clear();
        self.gate.close();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    use super::super::catalog_gate::testing::{ManualClock, catalog_of, watch_over};
    use super::super::composition::CompositionHook;
    use super::super::lifecycle::Spec;
    use crate::mcp::catalog::{CatalogTool, ToolCatalog};

    struct FakeClient {
        name: String,
        closes: Arc<AtomicUsize>,
        closed: AtomicBool,
        watch: Option<Arc<ToolListWatch>>,
    }

    impl FakeClient {
        fn new(name: &str) -> (Arc<Self>, Arc<AtomicUsize>) {
            let closes = Arc::new(AtomicUsize::new(0));
            let client = Arc::new(Self {
                name: name.to_string(),
                closes: closes.clone(),
                closed: AtomicBool::new(false),
                watch: None,
            });
            (client, closes)
        }

        fn watched(name: &str, watch: Arc<ToolListWatch>) -> Arc<Self> {
            Arc::new(Self {
                name: name.to_string(),
                closes: Arc::new(AtomicUsize::new(0)),
                closed: AtomicBool::new(false),
                watch: Some(watch),
            })
        }
    }

    impl HostedClient for FakeClient {
        fn name(&self) -> &str {
            &self.name
        }

        fn tool_list_watch(&self) -> Option<Arc<ToolListWatch>> {
            self.watch.clone()
        }

        fn close(&self) {
            // The contract is idempotence: the host may reach a connection
            // through its proxy and through its client slice.
            if !self.closed.swap(true, Ordering::SeqCst) {
                self.closes.fetch_add(1, Ordering::SeqCst);
            }
        }
    }

    fn typed(client: &Arc<FakeClient>) -> Arc<dyn HostedClient> {
        client.clone()
    }

    /// A connection whose catalog is already installed, which is what the host
    /// sees at the moment a composition session pins its contract.
    fn watched_with(name: &str, clock: &ManualClock, catalog: ToolCatalog) -> Arc<FakeClient> {
        let watch = watch_over(name, clock.scheduler(), clock.wait(), vec![]);
        watch.cell().install(catalog);
        FakeClient::watched(name, watch)
    }

    #[test]
    fn a_proxy_swaps_and_closes_only_what_it_displaced() {
        let proxy = ServerProxy::new("demo");
        let (first, first_closes) = FakeClient::new("demo");
        let (second, second_closes) = FakeClient::new("demo");

        assert!(proxy.replace(Some(typed(&first)), 1).is_ok());
        assert!(proxy.client().is_some());
        assert_eq!(proxy.generation(), 1);
        assert_eq!(first_closes.load(Ordering::SeqCst), 0);

        assert!(proxy.replace(Some(typed(&second)), 2).is_ok());
        assert_eq!(proxy.generation(), 2);
        assert_eq!(
            first_closes.load(Ordering::SeqCst),
            1,
            "the displaced connection is closed"
        );
        assert_eq!(second_closes.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn swapping_the_same_instance_closes_nothing() {
        let proxy = ServerProxy::new("demo");
        let (client, closes) = FakeClient::new("demo");
        proxy.replace(Some(typed(&client)), 1).expect("first");
        proxy.replace(Some(typed(&client)), 1).expect("same");
        assert_eq!(closes.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn a_closed_proxy_refuses_and_closes_the_candidate() {
        let proxy = ServerProxy::new("demo");
        proxy.close();
        assert!(proxy.is_closed());
        let (client, closes) = FakeClient::new("demo");
        let err = proxy
            .replace(Some(typed(&client)), 3)
            .expect_err("closed proxy");
        assert_eq!(err.to_string(), "plugin: server proxy \"demo\" closed");
        assert_eq!(closes.load(Ordering::SeqCst), 1, "the orphan is closed");
        assert!(proxy.client().is_none());
    }

    #[test]
    fn a_proxy_closes_its_active_backend_once() {
        let proxy = ServerProxy::new("demo");
        let (client, closes) = FakeClient::new("demo");
        proxy.replace(Some(typed(&client)), 1).expect("publish");
        proxy.close();
        proxy.close();
        assert_eq!(closes.load(Ordering::SeqCst), 1);
        assert!(proxy.client().is_none());
    }

    #[test]
    fn detach_only_clears_the_exact_instance() {
        let proxy = ServerProxy::new("demo");
        let (current, _) = FakeClient::new("demo");
        let (stale, _) = FakeClient::new("demo");
        proxy.replace(Some(typed(&current)), 1).expect("publish");
        assert!(!proxy.detach_if(&typed(&stale)));
        assert!(proxy.client().is_some());
        assert!(proxy.detach_if(&typed(&current)));
        assert!(proxy.client().is_none());
    }

    #[test]
    fn a_replace_publishes_the_proxy_and_the_client_slice_together() {
        let host = ServerHost::new();
        let (first, first_closes) = FakeClient::new("demo");
        host.replace_server_backend("demo", Some(typed(&first)), 1, None)
            .expect("first publish");
        assert_eq!(host.client_count(), 1);
        assert_eq!(
            host.lookup_client("demo").map(|c| c.name().to_string()),
            Some("demo".into())
        );

        let (second, second_closes) = FakeClient::new("demo");
        host.replace_server_backend(" demo ", Some(typed(&second)), 2, None)
            .expect("second publish");
        assert_eq!(
            host.client_count(),
            1,
            "the displaced client leaves the slice in the same publish"
        );
        assert_eq!(first_closes.load(Ordering::SeqCst), 1);
        assert_eq!(second_closes.load(Ordering::SeqCst), 0);
        assert_eq!(
            host.proxy("demo").expect("proxy").generation(),
            2,
            "the generation moves with the backend"
        );
    }

    #[test]
    fn a_refused_publish_closes_the_candidate_and_leaves_the_old_one() {
        let host = ServerHost::new();
        let (first, _) = FakeClient::new("demo");
        host.replace_server_backend("demo", Some(typed(&first)), 1, None)
            .expect("first");

        host.close();
        let (late, late_closes) = FakeClient::new("demo");
        let err = host
            .replace_server_backend("demo", Some(typed(&late)), 2, None)
            .expect_err("a closed host refuses");
        assert_eq!(err.to_string(), "plugin: host closed");
        assert_eq!(late_closes.load(Ordering::SeqCst), 1);

        let empty = host
            .replace_server_backend("  ", None, 3, None)
            .expect_err("an empty name");
        assert_eq!(empty.to_string(), "plugin: empty server name");
    }

    #[test]
    fn a_scope_rolled_back_refuses_the_publish_and_leaves_nothing() {
        let host = ServerHost::new();
        let scope = RegistrationScope::new(1);
        scope.abort();
        let (client, closes) = FakeClient::new("demo");
        let err = host
            .replace_server_backend("demo", Some(typed(&client)), 1, Some(&scope))
            .expect_err("aborted scope");
        assert_eq!(err.to_string(), "plugin: registration scope aborted");
        assert_eq!(closes.load(Ordering::SeqCst), 1);
        assert_eq!(host.client_count(), 0);
        assert!(host.lookup_client("demo").is_none());
        let proxy = host
            .proxy("demo")
            .expect("the proxy is created before the gate");
        assert!(
            proxy.client().is_none(),
            "a refused publish leaves the proxy with no backend"
        );
    }

    #[test]
    fn detaching_the_live_backend_leaves_no_client_and_closes_it() {
        let host = ServerHost::new();
        let (client, closes) = FakeClient::new("demo");
        host.replace_server_backend("demo", Some(typed(&client)), 1, None)
            .expect("publish");
        host.replace_server_backend("demo", None, 2, None)
            .expect("detach");
        assert_eq!(host.client_count(), 0);
        assert!(host.lookup_client("demo").is_none());
        assert_eq!(closes.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn a_drain_closes_every_proxied_backend() {
        let host = ServerHost::new();
        let (a, a_closes) = FakeClient::new("a");
        let (b, b_closes) = FakeClient::new("b");
        host.replace_server_backend("a", Some(typed(&a)), 1, None)
            .expect("a");
        host.replace_server_backend("b", Some(typed(&b)), 1, None)
            .expect("b");

        host.cancel_in_flight();

        assert_eq!(a_closes.load(Ordering::SeqCst), 1);
        assert_eq!(b_closes.load(Ordering::SeqCst), 1);
        assert_eq!(
            host.client_count(),
            2,
            "a drain closes connections without unpublishing them"
        );
    }

    #[test]
    fn closing_the_host_closes_clients_proxies_and_subscribers() {
        let host = ServerHost::new();
        let (client, closes) = FakeClient::new("demo");
        host.replace_server_backend("demo", Some(typed(&client)), 1, None)
            .expect("publish");
        let subscription = host
            .subscribe_tool_list_changes(Arc::new(|_: &Spec, _: &[CatalogTool]| {}))
            .expect("subscribed");

        host.close();
        host.close();

        assert!(host.is_closed());
        assert_eq!(
            closes.load(Ordering::SeqCst),
            1,
            "closed once, not once per path"
        );
        assert_eq!(host.gate().subscriber_count(), 0);
        assert!(!subscription.is_active());
        assert!(
            host.subscribe_tool_list_changes(Arc::new(|_: &Spec, _: &[CatalogTool]| {}))
                .is_none()
        );
    }

    #[test]
    fn a_pin_returns_the_catalog_fingerprint_and_binds_the_connection() {
        let host = ServerHost::new();
        let clock = ManualClock::default();
        let catalog = catalog_of(&["echo"]);
        let client = watched_with("demo", &clock, catalog.clone());
        host.replace_server_backend("demo", Some(typed(&client)), 1, None)
            .expect("publish");

        let pinned = host
            .pin_composition_tools("demo", "")
            .expect("the live catalog is pinned");
        assert_eq!(pinned, catalog.fingerprint);
        let guard = host.composition_guard("demo").expect("stored");
        assert!(
            Arc::ptr_eq(
                &guard,
                &client
                    .tool_list_watch()
                    .expect("watch")
                    .composition_guard()
                    .expect("bound to the connection")
            ),
            "the refresh hook reads the guard the host map holds"
        );
        assert_eq!(
            host.composition_ruling("demo").expect("ruling").hook(),
            CompositionHook::Bind
        );
        host.check_tool_call("demo").expect("nothing drifted");
    }

    #[test]
    fn a_pin_with_a_differing_expectation_is_refused_and_binds_nothing() {
        let host = ServerHost::new();
        let clock = ManualClock::default();
        let client = watched_with("demo", &clock, catalog_of(&["echo"]));
        host.replace_server_backend("demo", Some(typed(&client)), 1, None)
            .expect("publish");

        let err = host
            .pin_composition_tools("demo", "different")
            .expect_err("expected drift");
        assert_eq!(
            err.to_string(),
            "MCP demo tool contract differs from the session binding"
        );
        assert!(host.composition_guard("demo").is_none());
        assert!(
            client
                .tool_list_watch()
                .expect("watch")
                .composition_guard()
                .is_none(),
            "a refused pin binds no guard"
        );
    }

    #[test]
    fn a_pin_of_a_server_with_no_connection_is_refused() {
        let host = ServerHost::new();
        assert_eq!(
            host.pin_composition_tools("demo", "")
                .expect_err("not connected"),
            CompositionError::NotConnected("demo".to_owned())
        );
        let clock = ManualClock::default();
        let client = FakeClient::watched(
            "demo",
            watch_over("demo", clock.scheduler(), clock.wait(), vec![]),
        );
        host.replace_server_backend("demo", Some(typed(&client)), 1, None)
            .expect("publish");
        assert_eq!(
            host.pin_composition_tools("demo", "")
                .expect_err("no catalog to pin yet"),
            CompositionError::NotConnected("demo".to_owned())
        );
    }

    #[test]
    fn a_reconnect_rebinds_the_stored_guard_on_the_new_connection() {
        let host = ServerHost::new();
        let clock = ManualClock::default();
        let catalog = catalog_of(&["echo"]);
        let first = watched_with("demo", &clock, catalog.clone());
        host.replace_server_backend("demo", Some(typed(&first)), 1, None)
            .expect("first");
        host.pin_composition_tools("demo", "").expect("pinned");
        let guard = host.composition_guard("demo").expect("stored");

        let second = watched_with("demo", &clock, catalog);
        host.replace_server_backend("demo", Some(typed(&second)), 2, None)
            .expect("second");
        assert!(
            Arc::ptr_eq(
                &guard,
                &second
                    .tool_list_watch()
                    .expect("watch")
                    .composition_guard()
                    .expect("re-bound")
            ),
            "the replacement carries the same guard, not a fresh one"
        );

        guard.check("demo", "moved").expect_err("drift");
        host.check_tool_call("demo")
            .expect_err("the replacement cannot outrun the binding");
        assert_eq!(
            host.composition_contract_error()
                .expect("sweep")
                .to_string(),
            "MCP demo tool contract changed"
        );
    }

    #[test]
    fn an_unpinned_server_is_not_refused_at_execution_time() {
        let host = ServerHost::new();
        let (client, _) = FakeClient::new("demo");
        host.replace_server_backend("demo", Some(typed(&client)), 1, None)
            .expect("publish");
        host.check_tool_call("demo")
            .expect("nothing was bound for this server");
    }

    #[test]
    fn closing_the_host_drops_every_pinned_contract() {
        let host = ServerHost::new();
        let clock = ManualClock::default();
        let client = watched_with("demo", &clock, catalog_of(&["echo"]));
        host.replace_server_backend("demo", Some(typed(&client)), 1, None)
            .expect("publish");
        host.pin_composition_tools("demo", "").expect("pinned");
        host.close();
        assert!(host.composition_guard("demo").is_none());
        assert!(host.composition_contract_error().is_none());
    }

    #[test]
    fn a_notice_from_a_replaced_connection_publishes_nothing() {
        let host = ServerHost::new();
        let registered = Arc::new(Mutex::new(Vec::new()));
        let seen = {
            let registered = registered.clone();
            Arc::new(move |_spec: &Spec, tools: &[CatalogTool]| {
                registered.lock().expect("seen mutex").push(tools.len());
            }) as CatalogChanged
        };
        let subscription = host.subscribe_tool_list_changes(seen).expect("subscribed");

        let clock = ManualClock::default();
        let first = FakeClient::watched(
            "demo",
            watch_over(
                "demo",
                clock.scheduler(),
                clock.wait(),
                vec![catalog_of(&["echo"])],
            ),
        );
        host.replace_server_backend("demo", Some(typed(&first)), 1, None)
            .expect("first");
        // The first connection's notice reaches the gate.
        first.tool_list_watch().expect("watch").request_refresh();
        clock.run();
        assert_eq!(registered.lock().expect("seen mutex").as_slice(), [1]);

        let second = FakeClient::watched(
            "demo",
            watch_over("demo", clock.scheduler(), clock.wait(), vec![]),
        );
        host.replace_server_backend("demo", Some(typed(&second)), 2, None)
            .expect("second");
        // A straggler notice on the replaced connection now publishes nothing.
        first.tool_list_watch().expect("watch").request_refresh();
        clock.run();
        assert_eq!(
            registered.lock().expect("seen mutex").as_slice(),
            [1],
            "only a connection the host still holds may publish"
        );
        subscription.unsubscribe();
    }
}
