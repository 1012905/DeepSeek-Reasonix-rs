//! The session registry: one entry per live session, the transcript lease
//! that guards it, and the lifecycle transitions it allows (service.go:
//! 1422-1447; session.go:28-57; lifecycle.rs).
//!
//! The lease is mutual exclusion over one transcript: a second session that
//! opens the same transcript is refused with the held holder, so the client
//! is told which window to close instead of guessing.

use std::collections::BTreeMap;

use crate::errors::RpcError;
use crate::lifecycle::LifecycleEvent;
use crate::lifecycle::{LeaseRefusal, SessionState, lease_error, next_state};

/// One registered session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionEntry {
    pub id: String,
    pub state: SessionState,
    /// The transcript the session writes to; empty when it has none.
    pub transcript: String,
    /// The holder of the transcript lease, when the session holds one.
    pub lease_holder: Option<String>,
}

/// A held transcript lease.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeaseToken {
    pub session_id: String,
    pub transcript: String,
}

/// Who holds a transcript's lease.
#[derive(Debug, Clone, PartialEq, Eq)]
struct LeaseRecord {
    session_id: String,
    holder: String,
}

/// The live sessions and the transcripts they hold.
#[derive(Debug, Default)]
pub struct SessionRegistry {
    sessions: BTreeMap<String, SessionEntry>,
    /// Transcript → the holder of its lease.
    leases: BTreeMap<String, LeaseRecord>,
}

impl SessionRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers a session. A second registration of the same id is refused:
    /// the id names one session.
    pub fn open(&mut self, id: &str, transcript: &str) -> Result<(), RpcError> {
        if self.sessions.contains_key(id) {
            return Err(RpcError::invalid_params(format!(
                "session/new: session {id} already exists"
            )));
        }
        self.sessions.insert(
            id.to_owned(),
            SessionEntry {
                id: id.to_owned(),
                state: SessionState::New,
                transcript: transcript.to_owned(),
                lease_holder: None,
            },
        );
        Ok(())
    }

    /// Acquires the transcript lease for a session. A transcript another
    /// session already holds is refused with that holder (session.go:28-57).
    pub fn acquire_lease(
        &mut self,
        method: &str,
        id: &str,
        transcript: &str,
        holder: &str,
    ) -> Result<LeaseToken, RpcError> {
        if let Some(current) = self.leases.get(transcript)
            && current.session_id != id
        {
            return Err(lease_error(
                method,
                LeaseRefusal::Held {
                    holder: current.holder.clone(),
                },
            ));
        }
        self.leases.insert(
            transcript.to_owned(),
            LeaseRecord {
                session_id: id.to_owned(),
                holder: holder.to_owned(),
            },
        );
        if let Some(entry) = self.sessions.get_mut(id) {
            entry.lease_holder = Some(holder.to_owned());
        }
        Ok(LeaseToken {
            session_id: id.to_owned(),
            transcript: transcript.to_owned(),
        })
    }

    /// Releases the lease a session holds. Releasing again is a no-op.
    pub fn release_lease(&mut self, id: &str) {
        let transcript = self
            .sessions
            .get(id)
            .map(|entry| entry.transcript.clone())
            .unwrap_or_default();
        if !transcript.is_empty()
            && self
                .leases
                .get(&transcript)
                .is_some_and(|record| record.session_id == id)
        {
            self.leases.remove(&transcript);
        }
        if let Some(entry) = self.sessions.get_mut(id) {
            entry.lease_holder = None;
        }
    }

    /// The session that holds a transcript's lease.
    pub fn lease_holder(&self, transcript: &str) -> Option<&str> {
        self.leases
            .get(transcript)
            .map(|record| record.holder.as_str())
    }

    /// The state of a session.
    pub fn state(&self, id: &str) -> Option<SessionState> {
        self.sessions.get(id).map(|entry| entry.state)
    }

    /// The registered session.
    pub fn entry(&self, id: &str) -> Option<&SessionEntry> {
        self.sessions.get(id)
    }

    /// The number of registered sessions.
    pub fn len(&self) -> usize {
        self.sessions.len()
    }

    pub fn is_empty(&self) -> bool {
        self.sessions.is_empty()
    }

    /// Applies a lifecycle event to a session. Closing an unknown session is a
    /// no-op, as the reference's idempotent teardown is.
    pub fn apply(&mut self, id: &str, event: LifecycleEvent) -> Result<SessionState, RpcError> {
        let Some(entry) = self.sessions.get(id) else {
            return Err(RpcError::invalid_params(format!(
                "session/close: unknown session {id}"
            )));
        };
        let state = entry.state;
        let next = next_state(state, event).map_err(|_| {
            RpcError::invalid_params(format!("session/close: invalid transition for {id}"))
        })?;
        if let Some(entry) = self.sessions.get_mut(id) {
            entry.state = next;
        }
        if matches!(event, LifecycleEvent::Close | LifecycleEvent::Delete) {
            self.release_lease(id);
        }
        Ok(next)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::errors::RpcErrorCode;

    #[test]
    fn a_transcript_is_held_by_one_session_at_a_time() {
        let mut registry = SessionRegistry::new();
        registry.open("s1", "/t/a.jsonl").unwrap();
        registry.open("s2", "/t/b.jsonl").unwrap();
        registry
            .acquire_lease("session/load", "s1", "/t/a.jsonl", "window-1")
            .unwrap();

        let err = registry
            .acquire_lease("session/load", "s2", "/t/a.jsonl", "window-2")
            .unwrap_err();
        assert_eq!(err.code, RpcErrorCode::SessionLeaseHeld);
        assert_eq!(err.code.code(), -32022);
        assert_eq!(err.data.as_ref().unwrap()["code"], "busy.session_in_use");
        assert!(err.message.contains("window-1"));
        assert_eq!(registry.lease_holder("/t/a.jsonl"), Some("window-1"));
    }

    #[test]
    fn the_same_session_may_hold_its_own_transcript() {
        let mut registry = SessionRegistry::new();
        registry.open("s1", "/t/a.jsonl").unwrap();
        registry
            .acquire_lease("session/load", "s1", "/t/a.jsonl", "window-1")
            .unwrap();
        registry
            .acquire_lease("session/load", "s1", "/t/a.jsonl", "window-1")
            .unwrap();
    }

    #[test]
    fn releasing_a_lease_frees_the_transcript() {
        let mut registry = SessionRegistry::new();
        registry.open("s1", "/t/a.jsonl").unwrap();
        registry.open("s2", "/t/b.jsonl").unwrap();
        registry
            .acquire_lease("session/load", "s1", "/t/a.jsonl", "window-1")
            .unwrap();
        registry.release_lease("s1");
        assert_eq!(registry.lease_holder("/t/a.jsonl"), None);
        registry
            .acquire_lease("session/load", "s2", "/t/a.jsonl", "window-2")
            .unwrap();
    }

    #[test]
    fn closing_a_session_releases_its_lease() {
        let mut registry = SessionRegistry::new();
        registry.open("s1", "/t/a.jsonl").unwrap();
        registry
            .acquire_lease("session/load", "s1", "/t/a.jsonl", "window-1")
            .unwrap();
        registry.apply("s1", LifecycleEvent::Open).unwrap();
        assert_eq!(registry.state("s1"), Some(SessionState::Active));
        registry.apply("s1", LifecycleEvent::Close).unwrap();
        assert_eq!(registry.state("s1"), Some(SessionState::Closed));
        assert_eq!(registry.lease_holder("/t/a.jsonl"), None);
    }

    #[test]
    fn a_duplicate_session_id_is_refused() {
        let mut registry = SessionRegistry::new();
        registry.open("s1", "/t/a.jsonl").unwrap();
        let err = registry.open("s1", "/t/b.jsonl").unwrap_err();
        assert_eq!(err.message, "session/new: session s1 already exists");
    }

    #[test]
    fn an_unknown_session_cannot_be_closed() {
        let mut registry = SessionRegistry::new();
        let err = registry.apply("s9", LifecycleEvent::Close).unwrap_err();
        assert_eq!(err.message, "session/close: unknown session s9");
    }
}
