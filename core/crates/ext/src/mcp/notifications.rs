//! Routing the notifications a server sends on its own (§23; Go
//! `notification_router.go`).
//!
//! Handlers run on the transport's read goroutine, so a handler that blocks on
//! I/O wedges the connection: the router's contract is to hand the params over
//! and return, never to await a result.
//!
//! Progress has its own router because it is addressed to one call; everything
//! here is addressed to the connection and delivered by method.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use serde_json::Value;

/// Receives one notification's params on the transport's read goroutine.
pub type NotificationHandler = Arc<dyn Fn(&Value) + Send + Sync>;

/// Drops one registration. Dropping twice, or after the router was cleared, is
/// a no-op: a transport closing its connection and a caller unsubscribing race
/// by design.
pub struct Subscription {
    method: String,
    id: u64,
    router: Arc<Mutex<RouterState>>,
}

#[derive(Default)]
struct RouterState {
    next_id: u64,
    handlers: HashMap<String, HashMap<u64, NotificationHandler>>,
}

/// The router, behind the lock its handlers must never take.
#[derive(Default)]
pub struct SharedRouter {
    state: Arc<Mutex<RouterState>>,
}

impl Subscription {
    /// Removes this handler and no other.
    pub fn unsubscribe(&self) {
        let mut state = self.router.lock().expect("router mutex");
        if let Some(method) = state.handlers.get_mut(&self.method) {
            method.remove(&self.id);
        }
    }
}

impl SharedRouter {
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers `handler` for `method`. An empty method or an absent handler
    /// registers nothing and still returns a working subscription, so a caller
    /// that paired one with a transport never leaks a slot it cannot close.
    pub fn register(&self, method: &str, handler: Option<NotificationHandler>) -> Subscription {
        let Some(handler) = handler.filter(|_| !method.is_empty()) else {
            return Subscription {
                method: method.to_string(),
                id: 0,
                router: self.state.clone(),
            };
        };
        let mut state = self.state.lock().expect("router mutex");
        state.next_id += 1;
        let id = state.next_id;
        state
            .handlers
            .entry(method.to_string())
            .or_default()
            .insert(id, handler);
        Subscription {
            method: method.to_string(),
            id,
            router: self.state.clone(),
        }
    }

    /// Runs every handler registered for `method`, off the lock, so a handler
    /// may register or drop another. Reports whether any handler ran.
    pub fn dispatch(&self, method: &str, params: &Value) -> bool {
        let handlers: Vec<NotificationHandler> = {
            let state = self.state.lock().expect("router mutex");
            state
                .handlers
                .get(method)
                .map(|by_id| by_id.values().cloned().collect())
                .unwrap_or_default()
        };
        for handler in &handlers {
            handler(params);
        }
        !handlers.is_empty()
    }
}

/// Whether this connection may watch its server's tool-list notices.
///
/// Both halves are required: the spec lets a server change its tools only after
/// declaring it will say so, and a transport that reads no server-initiated
/// messages carries nothing to watch.
pub fn watches_tool_list_changes(declared: bool, transport_reads_notifications: bool) -> bool {
    declared && transport_reads_notifications
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn every_handler_for_a_method_runs_once_per_notification() {
        let router = SharedRouter::new();
        let hits = Arc::new(AtomicUsize::new(0));
        let first = {
            let hits = hits.clone();
            Arc::new(move |_: &Value| {
                hits.fetch_add(1, Ordering::SeqCst);
            }) as NotificationHandler
        };
        let second = {
            let hits = hits.clone();
            Arc::new(move |_: &Value| {
                hits.fetch_add(10, Ordering::SeqCst);
            }) as NotificationHandler
        };
        let a = router.register("notifications/tools/list_changed", Some(first));
        let _b = router.register("notifications/tools/list_changed", Some(second));
        assert!(router.dispatch("notifications/tools/list_changed", &Value::Null));
        assert_eq!(hits.load(Ordering::SeqCst), 11);
        assert!(
            !router.dispatch("notifications/roots/list_changed", &Value::Null),
            "a method nobody registered for ran no handler"
        );
        a.unsubscribe();
        router.dispatch("notifications/tools/list_changed", &Value::Null);
        assert_eq!(
            hits.load(Ordering::SeqCst),
            21,
            "only the unregistered handler stopped"
        );
    }

    #[test]
    fn an_empty_method_or_an_absent_handler_registers_nothing() {
        let router = SharedRouter::new();
        let hits = Arc::new(AtomicUsize::new(0));
        let handler = {
            let hits = hits.clone();
            Arc::new(move |_: &Value| {
                hits.fetch_add(1, Ordering::SeqCst);
            }) as NotificationHandler
        };
        router.register("", Some(handler.clone()));
        router.register("m", None);
        assert!(!router.dispatch("m", &Value::Null));
        assert_eq!(hits.load(Ordering::SeqCst), 0);
        router.register("m", Some(handler));
        assert!(router.dispatch("m", &Value::Null));
        assert_eq!(hits.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn a_handler_may_unsubscribe_itself_without_deadlocking_the_dispatch() {
        let router = Arc::new(SharedRouter::new());
        let ran = Arc::new(AtomicUsize::new(0));
        let slot: Arc<Mutex<Option<Subscription>>> = Arc::new(Mutex::new(None));
        let inner = router.clone();
        let ran_clone = ran.clone();
        let slot_clone = slot.clone();
        let handler: NotificationHandler = Arc::new(move |_| {
            ran_clone.fetch_add(1, Ordering::SeqCst);
            let taken = slot_clone.lock().expect("slot mutex").take();
            if let Some(subscription) = taken {
                subscription.unsubscribe();
            }
            let _ = &inner;
        });
        let subscription = router.register("m", Some(handler));
        *slot.lock().expect("slot mutex") = Some(subscription);
        router.dispatch("m", &Value::Null);
        router.dispatch("m", &Value::Null);
        assert_eq!(ran.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn an_undeclared_or_notification_blind_connection_watches_nothing() {
        assert!(!watches_tool_list_changes(false, true));
        assert!(!watches_tool_list_changes(true, false));
        assert!(watches_tool_list_changes(true, true));
    }
}
