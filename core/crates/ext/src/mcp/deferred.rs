//! Deferred-spawn bookkeeping (MCP-017).
//!
//! Oracle: `internal/ext/plugin/deferred_spawn.go`. A server that connects
//! after the call that asked for it needs three things: the generation that
//! recognises its result as stale, a cancel the host's Close can reach, and
//! the claim that keeps two callers from handshaking one server twice.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

/// The cancel a background connect can be asked to honour.
#[derive(Clone, Debug, Default)]
pub struct CancelToken {
    cancelled: Arc<AtomicBool>,
}

impl CancelToken {
    pub fn new() -> Self {
        Self::default()
    }

    /// Marks the token cancelled; the reason travels with the flag.
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }
}

/// What a finished spawn produced.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SpawnOutcome {
    /// Namespaced tool names the server offered.
    pub tools: Vec<String>,
    /// Why the spawn failed; empty when it succeeded.
    pub error: String,
}

/// One claimed spawn. The owner fills the outcome and wakes the joiners.
#[derive(Debug)]
pub struct SpawnAttempt {
    server: String,
    outcome: Mutex<Option<SpawnOutcome>>,
    ready: Condvar,
}

impl SpawnAttempt {
    fn new(server: impl Into<String>) -> Self {
        Self {
            server: server.into(),
            outcome: Mutex::new(None),
            ready: Condvar::new(),
        }
    }

    pub fn server(&self) -> &str {
        &self.server
    }

    /// Waits for the owner to publish the outcome. `None` on timeout.
    pub fn wait(&self, timeout: Duration) -> Option<SpawnOutcome> {
        let guard = self.outcome.lock().expect("spawn outcome mutex");
        if guard.is_some() {
            return guard.clone();
        }
        let (guard, _) = self
            .ready
            .wait_timeout(guard, timeout)
            .expect("spawn outcome mutex");
        guard.clone()
    }

    fn publish(&self, outcome: SpawnOutcome) {
        let mut guard = self.outcome.lock().expect("spawn outcome mutex");
        *guard = Some(outcome);
        self.ready.notify_all();
    }
}

#[derive(Default)]
struct Inner {
    closed: bool,
    generations: BTreeMap<String, u64>,
    cancels: BTreeMap<String, Vec<CancelToken>>,
    spawning: BTreeMap<String, Arc<SpawnAttempt>>,
    in_flight: usize,
}

/// The host's deferred-spawn ledger.
#[derive(Default)]
pub struct DeferredSpawns {
    inner: Mutex<Inner>,
}

impl DeferredSpawns {
    pub fn new() -> Self {
        Self::default()
    }

    /// Records a background connect so Close can reach it, and returns the
    /// generation its result is checked against. Zero means the host is closed
    /// and the caller must not start.
    pub fn register_deferred_cancel(&self, name: &str, cancel: CancelToken) -> u64 {
        let mut inner = self.inner.lock().expect("deferred spawn mutex");
        if inner.closed {
            cancel.cancel();
            return 0;
        }
        let generation = match inner.generations.get(name) {
            Some(existing) => *existing,
            None => {
                inner.generations.insert(name.to_owned(), 1);
                1
            }
        };
        inner
            .cancels
            .entry(name.to_owned())
            .or_default()
            .push(cancel);
        generation
    }

    /// Joins the wait group Close drains, reporting false when the host is
    /// already closed.
    pub fn begin_deferred_spawn(&self) -> bool {
        let mut inner = self.inner.lock().expect("deferred spawn mutex");
        if inner.closed {
            return false;
        }
        inner.in_flight += 1;
        true
    }

    pub fn end_deferred_spawn(&self) {
        let mut inner = self.inner.lock().expect("deferred spawn mutex");
        inner.in_flight = inner.in_flight.saturating_sub(1);
    }

    /// How many deferred spawns have not finished.
    pub fn in_flight(&self) -> usize {
        self.inner.lock().expect("deferred spawn mutex").in_flight
    }

    /// Claims the sole right to spawn the named server. The owner proceeds; a
    /// joiner receives the same attempt and stays quiet.
    pub fn begin_spawn(&self, key: &str, server: &str) -> (Arc<SpawnAttempt>, bool) {
        let mut inner = self.inner.lock().expect("deferred spawn mutex");
        if let Some(existing) = inner.spawning.get(key) {
            return (existing.clone(), false);
        }
        let attempt = Arc::new(SpawnAttempt::new(server));
        inner.spawning.insert(key.to_owned(), attempt.clone());
        (attempt, true)
    }

    /// Releases the claim for the named server and publishes its outcome.
    pub fn end_spawn(&self, key: &str, outcome: SpawnOutcome) {
        let attempt = {
            let mut inner = self.inner.lock().expect("deferred spawn mutex");
            inner.spawning.remove(key)
        };
        if let Some(attempt) = attempt {
            attempt.publish(outcome);
        }
    }

    /// Server names whose handshake is in flight.
    pub fn connecting_servers(&self) -> Vec<String> {
        let inner = self.inner.lock().expect("deferred spawn mutex");
        let mut names: Vec<String> = inner
            .spawning
            .values()
            .map(|attempt| attempt.server().to_owned())
            .collect();
        names.sort();
        names.dedup();
        names
    }

    /// The generation a server's next result is checked against.
    pub fn generation(&self, name: &str) -> u64 {
        self.inner
            .lock()
            .expect("deferred spawn mutex")
            .generations
            .get(name)
            .copied()
            .unwrap_or(0)
    }

    /// Cancels every registered background connect and refuses new ones.
    pub fn close(&self) {
        let (tokens, cancels) = {
            let mut inner = self.inner.lock().expect("deferred spawn mutex");
            inner.closed = true;
            let tokens: Vec<CancelToken> = inner.cancels.values().flatten().cloned().collect();
            let cancels = std::mem::take(&mut inner.cancels);
            (tokens, cancels)
        };
        let _ = cancels;
        for token in tokens {
            token.cancel();
        }
    }

    pub fn is_closed(&self) -> bool {
        self.inner.lock().expect("deferred spawn mutex").closed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_closed_host_refuses_a_background_connect() {
        let spawns = DeferredSpawns::new();
        spawns.close();
        let token = CancelToken::new();
        assert_eq!(spawns.register_deferred_cancel("m", token.clone()), 0);
        assert!(token.is_cancelled());
        assert!(!spawns.begin_deferred_spawn());
    }

    #[test]
    fn the_first_generation_of_a_name_is_one_and_is_kept() {
        let spawns = DeferredSpawns::new();
        assert_eq!(spawns.register_deferred_cancel("m", CancelToken::new()), 1);
        assert_eq!(spawns.register_deferred_cancel("m", CancelToken::new()), 1);
        assert_eq!(spawns.generation("m"), 1);
        assert_eq!(spawns.generation("other"), 0);
    }

    #[test]
    fn close_cancels_every_registered_connect() {
        let spawns = DeferredSpawns::new();
        let token = CancelToken::new();
        spawns.register_deferred_cancel("m", token.clone());
        spawns.close();
        assert!(token.is_cancelled());
    }

    #[test]
    fn a_second_caller_joins_the_claimed_spawn() {
        let spawns = DeferredSpawns::new();
        let (first, owner) = spawns.begin_spawn("m", "server");
        assert!(owner);
        let (second, owner) = spawns.begin_spawn("m", "server");
        assert!(!owner);
        assert!(Arc::ptr_eq(&first, &second));
        assert_eq!(spawns.connecting_servers(), vec!["server".to_owned()]);
        spawns.end_spawn(
            "m",
            SpawnOutcome {
                tools: vec!["mcp__server__a".to_owned()],
                error: String::new(),
            },
        );
        let outcome = first.wait(Duration::from_secs(1)).expect("outcome");
        assert_eq!(outcome.tools, vec!["mcp__server__a".to_owned()]);
        assert!(spawns.connecting_servers().is_empty());
    }

    #[test]
    fn deferred_spawns_are_counted_until_they_end() {
        let spawns = DeferredSpawns::new();
        assert!(spawns.begin_deferred_spawn());
        assert!(spawns.begin_deferred_spawn());
        assert_eq!(spawns.in_flight(), 2);
        spawns.end_deferred_spawn();
        assert_eq!(spawns.in_flight(), 1);
        spawns.end_deferred_spawn();
        assert_eq!(spawns.in_flight(), 0);
    }
}
