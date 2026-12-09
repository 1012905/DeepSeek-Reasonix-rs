//! The in-process probe cache and its singleflight join (paths.md §10.5).
//!
//! Parity target: `internal/platform/environment/probe.go`.

use std::collections::BTreeMap;
use std::sync::{Arc, Condvar, Mutex, OnceLock};

use chrono::{DateTime, Utc};

use crate::probe::age;

use crate::probe::PROBE_CACHE_TTL;
use crate::probe::result::ProbeResult;

/// One cached answer set and when it was taken.
struct Entry {
    stored_at: DateTime<Utc>,
    results: Vec<ProbeResult>,
}

/// The run one caller owns; everyone else waits for it to publish.
#[derive(Default)]
pub(crate) struct Call {
    settled: Mutex<Option<Vec<ProbeResult>>>,
    woken: Condvar,
}

#[derive(Default)]
struct State {
    cache: BTreeMap<String, Entry>,
    inflight: BTreeMap<String, Arc<Call>>,
}

fn state() -> &'static Mutex<State> {
    static STATE: OnceLock<Mutex<State>> = OnceLock::new();
    STATE.get_or_init(Mutex::default)
}

/// The cached answer for a key, when one is inside the TTL; an expired entry is
/// dropped on the way past.
pub(crate) fn cached_results(key: &str, now: DateTime<Utc>) -> Option<Vec<ProbeResult>> {
    let mut guard = state().lock().expect("probe cache mutex");
    let entry = guard.cache.get(key)?;
    if age(entry.stored_at, now) >= PROBE_CACHE_TTL {
        guard.cache.remove(key);
        return None;
    }
    Some(entry.results.clone())
}

/// Claims the key, answering None when the caller becomes the leader and Some
/// when a run is already under way (Go `beginProbe`).
pub(crate) fn begin_probe(key: &str) -> Option<Arc<Call>> {
    let mut guard = state().lock().expect("probe cache mutex");
    if let Some(call) = guard.inflight.get(key) {
        return Some(Arc::clone(call));
    }
    guard.inflight.insert(key.to_owned(), Arc::default());
    None
}

/// Whether a run is under way for this key.
#[cfg(test)]
pub(crate) fn inflight_exists(key: &str) -> bool {
    state()
        .lock()
        .expect("probe cache mutex")
        .inflight
        .contains_key(key)
}

/// Hands an answer to whoever is waiting on this key without recording it. The
/// waiters check it against their own deny roots the way the caller did, so a
/// result that describes one workspace unblocks them rather than becoming what
/// the next one is told.
pub(crate) fn release_probe(key: &str, results: &[ProbeResult]) {
    let mut guard = state().lock().expect("probe cache mutex");
    if let Some(call) = guard.inflight.remove(key) {
        settle(&call, results.to_vec());
    }
}

/// Records the answer for the TTL and resolves the waiters.
pub(crate) fn finish_probe(key: &str, results: &[ProbeResult], now: DateTime<Utc>) {
    let mut guard = state().lock().expect("probe cache mutex");
    let entry = Entry {
        stored_at: now,
        results: results.to_vec(),
    };
    guard.cache.insert(key.to_owned(), entry);
    if let Some(call) = guard.inflight.remove(key) {
        let cached = guard
            .cache
            .get(key)
            .map(|entry| entry.results.clone())
            .unwrap_or_default();
        settle(&call, cached);
    }
}

fn settle(call: &Arc<Call>, results: Vec<ProbeResult>) {
    let mut settled = call.settled.lock().expect("probe inflight mutex");
    *settled = Some(results);
    call.woken.notify_all();
}

/// Waits for the leading run to publish (Go's `<-call.done`).
pub(crate) fn await_call(call: &Arc<Call>) -> Vec<ProbeResult> {
    let guard = call.settled.lock().expect("probe inflight mutex");
    let settled = call
        .woken
        .wait_while(guard, |pending| pending.is_none())
        .expect("probe inflight mutex");
    settled.clone().unwrap_or_default()
}
