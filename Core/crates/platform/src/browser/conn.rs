//! One transport, many callers: the CDP request and event multiplexer.
//!
//! Commands carry a host-allocated id and are answered out of order; events
//! carry no id and go to whoever watches the session that produced them, the
//! browser itself being session `""`. A reply is matched to its caller by that
//! id alone, never by the order the commands left.

use std::collections::HashMap;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::fail::BrowserError;
use super::transport::Transport;

/// One browser event: the method that names it and the parameters beside it.
#[derive(Debug, Clone, PartialEq)]
pub struct Event {
    /// CDP's dotted method name, as `Page.loadEventFired`.
    pub method: String,
    /// The event body, or `Value::Null` when the browser sent none.
    pub params: Value,
}

/// The session an event belongs to, which is absent on the wire for the browser
/// itself and so reads as the empty string.
const BROWSER_SESSION: &str = "";

/// The reply half of one wire message. An id means a command was answered;
/// without one the message is an event.
#[derive(Deserialize)]
struct WireMessage {
    #[serde(default)]
    id: Option<i64>,
    #[serde(default)]
    method: Option<String>,
    #[serde(default)]
    params: Option<Value>,
    #[serde(rename = "sessionId", default)]
    session_id: Option<String>,
    #[serde(default)]
    result: Option<Value>,
    #[serde(default)]
    error: Option<WireError>,
}

/// The browser refusing one command, which is not the connection failing.
#[derive(Deserialize)]
struct WireError {
    code: i64,
    #[serde(default)]
    message: String,
}

/// One command heading out. `params` and `sessionId` are absent rather than
/// empty, because that is what the browser's own encoder omits.
#[derive(Serialize)]
struct WireRequest<'a> {
    id: i64,
    method: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    params: Option<&'a Value>,
    #[serde(rename = "sessionId", skip_serializing_if = "Option::is_none")]
    session_id: Option<&'a str>,
}

/// Drives one browser over one [`Transport`].
pub struct Conn {
    inner: Arc<Inner>,
}

struct Inner {
    transport: Box<dyn Transport>,
    shared: Mutex<Shared>,
}

/// The state the reader and every caller touch, under one lock.
struct Shared {
    /// Ids are allocated here so two concurrent commands cannot claim one reply.
    next_id: i64,
    /// Commands awaiting an answer.
    pending: HashMap<i64, Sender<Result<Value, BrowserError>>>,
    /// Event queues by session, in the order they subscribed.
    subscribers: HashMap<String, Vec<(u64, Sender<Event>)>>,
    /// Registration identity, so unsubscribing removes one entry and not the
    /// entry that took its place under the same session key.
    next_sub: u64,
    /// Why the reader stopped. Set once; after it, nothing is queued and nothing
    /// is delivered.
    closed: Option<BrowserError>,
}

fn lock<T>(guard: &Mutex<T>) -> MutexGuard<'_, T> {
    guard.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Conn {
    /// Take a live transport and start correlating what comes back on it.
    pub fn new(transport: Box<dyn Transport>) -> Self {
        let inner = Arc::new(Inner {
            transport,
            shared: Mutex::new(Shared {
                next_id: 0,
                pending: HashMap::new(),
                subscribers: HashMap::new(),
                next_sub: 0,
                closed: None,
            }),
        });
        let reader = Arc::clone(&inner);
        std::thread::spawn(move || read_loop(&reader));
        Self { inner }
    }

    /// Send one command and wait for the answer that carries its id.
    ///
    /// `session_id` is empty for the browser itself. A `timeout` bounds the wait
    /// for the answer only: the command stays sent either way, and a late reply
    /// is dropped rather than delivered to the next caller.
    pub fn call(
        &self,
        session_id: &str,
        method: &str,
        params: Option<&Value>,
        timeout: Option<Duration>,
    ) -> Result<Value, BrowserError> {
        let (id, reply) = self.send(session_id, method, params)?;
        match timeout {
            Some(limit) => match reply.recv_timeout(limit) {
                Ok(answered) => answered,
                Err(RecvTimeoutError::Timeout) => {
                    self.forget(id);
                    Err(BrowserError::Timeout)
                }
                // Only a reader that died mid-answer disconnects without a reason.
                Err(RecvTimeoutError::Disconnected) => {
                    self.forget(id);
                    Err(BrowserError::Closed)
                }
            },
            None => reply.recv().map_err(|_| BrowserError::Closed)?,
        }
    }

    /// Queue every event of `session_id` until the subscription is dropped.
    pub fn subscribe(&self, session_id: &str) -> Result<Subscription, BrowserError> {
        let mut shared = lock(&self.inner.shared);
        if let Some(reason) = &shared.closed {
            return Err(reason.clone());
        }
        let id = shared.next_sub;
        shared.next_sub += 1;
        let (queue, rx) = std::sync::mpsc::channel();
        shared
            .subscribers
            .entry(session_id.to_string())
            .or_default()
            .push((id, queue));
        Ok(Subscription {
            session_id: session_id.to_string(),
            id,
            rx,
            inner: Arc::clone(&self.inner),
        })
    }

    /// Hand an event to a session's subscribers without going through the reader.
    ///
    /// A host that carries the bytes itself needs this to feed one connection's
    /// watchers. The count is how many queues took it; `SubscriberGone` is the
    /// reason none did, which also retires those registrations.
    pub fn deliver(&self, session_id: &str, event: Event) -> Result<usize, BrowserError> {
        if let Some(reason) = lock(&self.inner.shared).closed.clone() {
            return Err(reason);
        }
        self.inner.fan_out(session_id, event)
    }

    /// Whether the connection to the browser has ended.
    pub fn is_closed(&self) -> bool {
        lock(&self.inner.shared).closed.is_some()
    }

    /// End the connection. A reader blocked on the transport wakes and reports
    /// the death, which is what releases every waiter and subscription.
    pub fn close(&self) -> Result<(), BrowserError> {
        self.inner.transport.close()
    }

    /// Allocate the id, register the waiter, and put one command on the wire.
    fn send(
        &self,
        session_id: &str,
        method: &str,
        params: Option<&Value>,
    ) -> Result<(i64, Receiver<Result<Value, BrowserError>>), BrowserError> {
        let (id, reply) = {
            let mut shared = lock(&self.inner.shared);
            // Reserving under the same lock that records the death is what keeps
            // a command from being queued after the transport is gone.
            if let Some(reason) = &shared.closed {
                return Err(reason.clone());
            }
            shared.next_id += 1;
            let id = shared.next_id;
            let (queue, reply) = std::sync::mpsc::channel();
            shared.pending.insert(id, queue);
            (id, reply)
        };
        let body = encode(id, session_id, method, params);
        match body.and_then(|body| self.inner.transport.write(&body)) {
            Ok(()) => Ok((id, reply)),
            Err(reason) => {
                self.forget(id);
                Err(reason)
            }
        }
    }

    fn forget(&self, id: i64) {
        lock(&self.inner.shared).pending.remove(&id);
    }
}

fn encode(
    id: i64,
    session_id: &str,
    method: &str,
    params: Option<&Value>,
) -> Result<Vec<u8>, BrowserError> {
    let request = WireRequest {
        id,
        method,
        params,
        session_id: (session_id != BROWSER_SESSION).then_some(session_id),
    };
    serde_json::to_vec(&request).map_err(|err| BrowserError::Framing {
        detail: err.to_string(),
    })
}

impl Inner {
    /// Complete one waiter, outside the state lock: a transport write from the
    /// answering thread must not be able to wait on it.
    fn answer(&self, id: i64, answered: Result<Value, BrowserError>) {
        let waiter = lock(&self.shared).pending.remove(&id);
        if let Some(waiter) = waiter {
            let _ = waiter.send(answered);
        }
    }

    /// Route one event, retiring the queues that no longer have a receiver.
    fn fan_out(&self, session_id: &str, event: Event) -> Result<usize, BrowserError> {
        let queues = {
            let shared = lock(&self.shared);
            shared
                .subscribers
                .get(session_id)
                .cloned()
                .unwrap_or_default()
        };
        let mut delivered = 0;
        let mut gone: Vec<u64> = Vec::new();
        for (id, queue) in queues {
            if queue.send(event.clone()).is_err() {
                gone.push(id);
            } else {
                delivered += 1;
            }
        }
        if !gone.is_empty() {
            let mut shared = lock(&self.shared);
            if let Some(listed) = shared.subscribers.get_mut(session_id) {
                listed.retain(|(id, _)| !gone.contains(id));
                if listed.is_empty() {
                    shared.subscribers.remove(session_id);
                }
            }
        }
        if delivered == 0 && !gone.is_empty() {
            return Err(BrowserError::SubscriberGone);
        }
        Ok(delivered)
    }

    /// Record the death once, release every waiter, and stop every queue.
    fn shutdown(&self, reason: BrowserError) {
        let (waiters, queues) = {
            let mut shared = lock(&self.shared);
            if shared.closed.is_some() {
                return;
            }
            shared.closed = Some(reason.clone());
            (
                std::mem::take(&mut shared.pending),
                std::mem::take(&mut shared.subscribers),
            )
        };
        for (_, waiter) in waiters {
            let _ = waiter.send(Err(reason.clone()));
        }
        drop(queues);
        let _ = self.transport.close();
    }
}

impl Drop for Conn {
    fn drop(&mut self) {
        let _ = self.inner.transport.close();
    }
}

/// The event half of a connection: drop it to stop receiving.
pub struct Subscription {
    session_id: String,
    id: u64,
    rx: Receiver<Event>,
    inner: Arc<Inner>,
}

impl Subscription {
    /// The session these events came from.
    pub fn session_id(&self) -> &str {
        &self.session_id
    }

    /// The next event, waiting for one. `None` means the connection ended, which
    /// leaves events already queued still readable. Named for the channel it
    /// reads, because an iterator here would promise a size it does not have.
    pub fn recv(&mut self) -> Option<Event> {
        self.rx.recv().ok()
    }

    /// The next event if one is already queued.
    pub fn try_recv(&mut self) -> Option<Event> {
        self.rx.try_recv().ok()
    }
}

impl Drop for Subscription {
    fn drop(&mut self) {
        let mut shared = lock(&self.inner.shared);
        if let Some(listed) = shared.subscribers.get_mut(&self.session_id) {
            listed.retain(|(id, _)| *id != self.id);
            if listed.is_empty() {
                shared.subscribers.remove(&self.session_id);
            }
        }
    }
}

impl std::fmt::Debug for Subscription {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Subscription")
            .field("session_id", &self.session_id)
            .finish_non_exhaustive()
    }
}

fn read_loop(inner: &Arc<Inner>) {
    loop {
        match inner.transport.read() {
            Ok(raw) => dispatch(inner, &raw),
            Err(reason) => {
                inner.shutdown(reason);
                return;
            }
        }
    }
}

fn dispatch(inner: &Arc<Inner>, raw: &[u8]) {
    let Ok(msg) = serde_json::from_slice::<WireMessage>(raw) else {
        // Bytes that are not a CDP message are the browser's to explain; reading
        // a meaning into them would answer a command nobody sent.
        return;
    };
    if let Some(id) = msg.id {
        inner.answer(id, answered(msg));
        return;
    }
    let Some(method) = msg.method else { return };
    let session_id = msg
        .session_id
        .unwrap_or_else(|| BROWSER_SESSION.to_string());
    let event = Event {
        method,
        params: msg.params.unwrap_or(Value::Null),
    };
    let _ = inner.fan_out(&session_id, event);
}

fn answered(msg: WireMessage) -> Result<Value, BrowserError> {
    match msg.error {
        Some(error) => Err(BrowserError::Protocol {
            code: error.code,
            message: error.message,
        }),
        None => Ok(msg.result.unwrap_or(Value::Null)),
    }
}
