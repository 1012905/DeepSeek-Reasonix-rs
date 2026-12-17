//! Per-session in-flight counters and pause/resume watermarks.

use std::collections::BTreeMap;
use std::sync::Mutex;

use tui_model::SessionId;

struct State {
    limit: u32,
    entries: BTreeMap<SessionId, Entry>,
}

#[derive(Default)]
struct Entry {
    inflight: u32,
    paused: bool,
}

/// Counts events delivered to the shell but not yet acknowledged. The adapter
/// runtime turns "crossed the limit" and "drained below half" into protocol
/// pause/resume requests.
pub(crate) struct FlowGauge {
    client_limit: u32,
    state: Mutex<State>,
}

impl FlowGauge {
    pub(crate) fn new(client_limit: u32) -> Self {
        let client_limit = client_limit.max(1);
        Self {
            client_limit,
            state: Mutex::new(State {
                limit: client_limit,
                entries: BTreeMap::new(),
            }),
        }
    }

    /// Applies the adapter's handshake declaration; neither side may raise the
    /// watermark the other declared.
    pub(crate) fn negotiate(&self, adapter_limit: u32) {
        if let Ok(mut state) = self.state.lock() {
            state.limit = self.client_limit.min(adapter_limit).max(1);
        }
    }

    /// Records one delivered event; returns whether a pause should be sent.
    pub(crate) fn on_enqueue(&self, session: &SessionId) -> bool {
        self.transition(session, true)
    }

    /// Records one consumed event; returns whether a resume should be sent.
    pub(crate) fn on_ack(&self, session: &SessionId) -> bool {
        self.transition(session, false)
    }

    pub(crate) fn remove(&self, session: &SessionId) {
        if let Ok(mut state) = self.state.lock() {
            state.entries.remove(session);
        }
    }

    fn transition(&self, session: &SessionId, enqueue: bool) -> bool {
        let Ok(mut state) = self.state.lock() else {
            return false;
        };
        let limit = state.limit;
        let resume_at = limit / 2;
        let entry = state.entries.entry(session.clone()).or_default();
        if enqueue {
            entry.inflight = entry.inflight.saturating_add(1);
        } else {
            entry.inflight = entry.inflight.saturating_sub(1);
        }
        if enqueue {
            if !entry.paused && entry.inflight >= limit {
                entry.paused = true;
                true
            } else {
                false
            }
        } else if entry.paused && entry.inflight <= resume_at {
            entry.paused = false;
            true
        } else {
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn negotiated_watermark_is_the_smaller_declaration() {
        let client = FlowGauge::new(64);
        client.negotiate(u32::MAX);
        let session = SessionId::new("s-1");
        for _ in 0..63 {
            assert!(!client.on_enqueue(&session));
        }
        assert!(
            client.on_enqueue(&session),
            "adapter cannot raise the client cap"
        );

        let adapter = FlowGauge::new(64);
        adapter.negotiate(4);
        let session = SessionId::new("s-2");
        for _ in 0..3 {
            assert!(!adapter.on_enqueue(&session));
        }
        assert!(adapter.on_enqueue(&session), "adapter can lower the cap");
    }

    #[test]
    fn pause_at_limit_and_resume_at_half() {
        let gauge = FlowGauge::new(4);
        let session = SessionId::new("s-1");
        assert!(!gauge.on_enqueue(&session));
        assert!(!gauge.on_enqueue(&session));
        assert!(!gauge.on_enqueue(&session));
        assert!(gauge.on_enqueue(&session), "fourth event pauses");
        assert!(!gauge.on_enqueue(&session), "pause is sent once");
        assert!(!gauge.on_ack(&session));
        assert!(!gauge.on_ack(&session), "still above half");
        assert!(gauge.on_ack(&session), "draining to half resumes");
        assert!(!gauge.on_ack(&session));
    }

    #[test]
    fn sessions_are_independent() {
        let gauge = FlowGauge::new(4);
        let first = SessionId::new("s-1");
        let second = SessionId::new("s-2");
        assert!(!gauge.on_enqueue(&first));
        assert!(!gauge.on_enqueue(&first));
        assert!(!gauge.on_enqueue(&first));
        assert!(gauge.on_enqueue(&first), "first reaches its own limit");
        assert!(!gauge.on_enqueue(&second));
        assert!(!gauge.on_enqueue(&second));
        assert!(
            !gauge.on_enqueue(&second),
            "second is still below its limit"
        );
        assert!(gauge.on_enqueue(&second), "second reaches its own limit");
    }

    #[test]
    fn removing_a_session_clears_its_state() {
        let gauge = FlowGauge::new(1);
        let session = SessionId::new("s-1");
        assert!(gauge.on_enqueue(&session));
        gauge.remove(&session);
        assert!(!gauge.on_ack(&session));
    }
}
