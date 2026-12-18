use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};

use tokio::sync::mpsc::{self, Receiver, Sender, UnboundedSender};

use crate::error::{AdapterError, ErrorCode};
use crate::protocol::{AdapterEvent, EventNotification, SessionId};

pub const MAX_PENDING_BYTES: usize = 4 * 1024 * 1024;

#[derive(Default)]
struct FlowState {
    manual_pause: bool,
    blocked: bool,
    overflow: bool,
    queue: VecDeque<(EventNotification, usize)>,
    bytes: usize,
}

#[derive(Clone)]
pub struct EventSink {
    tx: Sender<EventNotification>,
    flows: Arc<Mutex<HashMap<String, FlowState>>>,
    globals: Arc<Mutex<VecDeque<EventNotification>>>,
    overflow_tx: Arc<Mutex<Option<UnboundedSender<String>>>>,
}

impl EventSink {
    pub fn channel(capacity: usize) -> (Self, Receiver<EventNotification>) {
        let (tx, rx) = mpsc::channel(capacity.max(1));
        (
            Self {
                tx,
                flows: Arc::new(Mutex::new(HashMap::new())),
                globals: Arc::new(Mutex::new(VecDeque::new())),
                overflow_tx: Arc::new(Mutex::new(None)),
            },
            rx,
        )
    }

    /// 运行时接上重建队列：缓冲溢出时直接触发会话重建，不依赖客户端再发 resume
    pub fn on_overflow(&self, tx: UnboundedSender<String>) {
        *self
            .overflow_tx
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = Some(tx);
    }

    pub fn emit(&self, notification: EventNotification) {
        let size = serde_json::to_vec(&notification).map_or(0, |bytes| bytes.len());
        let Some(session) = notification_session(&notification) else {
            self.queue_global(notification);
            return;
        };
        let overflow = {
            let mut flows = self.flows.lock().unwrap_or_else(|error| error.into_inner());
            let state = flows.entry(session.clone()).or_default();
            if state.overflow {
                return;
            }
            if !state.manual_pause
                && !state.blocked
                && self.tx.try_send(notification.clone()).is_ok()
            {
                return;
            }
            if !state.manual_pause {
                state.blocked = true;
            }
            state.queue.push_back((notification, size));
            state.bytes = state.bytes.saturating_add(size);
            if state.bytes <= MAX_PENDING_BYTES {
                None
            } else {
                state.queue.clear();
                state.bytes = 0;
                state.overflow = true;
                state.blocked = false;
                Some(EventNotification::global(AdapterEvent::Error {
                    error: AdapterError::new(
                        ErrorCode::Internal,
                        "event buffer exceeded 4 MiB; session will rebuild",
                        true,
                    ),
                }))
            }
        };
        if let Some(error) = overflow {
            self.queue_global(error);
            self.notify_overflow(&session);
        }
    }

    fn notify_overflow(&self, session: &str) {
        let tx = self
            .overflow_tx
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clone();
        if let Some(tx) = tx {
            let _ = tx.send(session.to_owned());
        }
    }

    fn queue_global(&self, notification: EventNotification) {
        if self.tx.try_send(notification.clone()).is_ok() {
            return;
        }
        self.globals
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .push_back(notification);
    }

    pub fn pause(&self, session: &SessionId) {
        let mut flows = self.flows.lock().unwrap_or_else(|error| error.into_inner());
        flows
            .entry(session.as_str().to_owned())
            .or_default()
            .manual_pause = true;
    }

    pub fn resume(&self, session: &SessionId) {
        {
            let mut flows = self.flows.lock().unwrap_or_else(|error| error.into_inner());
            flows
                .entry(session.as_str().to_owned())
                .or_default()
                .manual_pause = false;
        }
        self.flush();
    }

    /// 通道每次腾出空间后调用：把因背压缓冲的事件补发出去，直到再次写满
    pub fn flush(&self) {
        self.flush_globals();
        let mut flows = self.flows.lock().unwrap_or_else(|error| error.into_inner());
        for state in flows.values_mut() {
            if state.manual_pause || state.overflow {
                continue;
            }
            while let Some((notification, size)) = state.queue.front().cloned() {
                if self.tx.try_send(notification).is_err() {
                    state.blocked = true;
                    break;
                }
                state.queue.pop_front();
                state.bytes = state.bytes.saturating_sub(size);
            }
            state.blocked = !state.queue.is_empty();
        }
    }

    fn flush_globals(&self) {
        let mut globals = self
            .globals
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        while let Some(notification) = globals.front().cloned() {
            if self.tx.try_send(notification).is_err() {
                break;
            }
            globals.pop_front();
        }
    }

    /// 重建后丢掉旧缓冲，但保留客户端显式暂停
    pub fn reset_after_rebuild(&self, session: &SessionId) {
        let mut flows = self.flows.lock().unwrap_or_else(|error| error.into_inner());
        let state = flows.entry(session.as_str().to_owned()).or_default();
        state.queue.clear();
        state.bytes = 0;
        state.overflow = false;
        state.blocked = false;
    }

    /// 重建失败时清掉溢出标记，旧缓冲若还在就继续挡住新事件，保持顺序
    pub fn clear_overflow(&self, session: &SessionId) {
        let mut flows = self.flows.lock().unwrap_or_else(|error| error.into_inner());
        let state = flows.entry(session.as_str().to_owned()).or_default();
        state.overflow = false;
        state.blocked = !state.queue.is_empty();
    }
}

fn notification_session(notification: &EventNotification) -> Option<String> {
    match &notification.event {
        AdapterEvent::SessionCreated { meta } | AdapterEvent::SessionUpdated { meta } => {
            Some(meta.id.as_str().to_owned())
        }
        AdapterEvent::SessionRemoved { session }
        | AdapterEvent::SessionRewound { session, .. }
        | AdapterEvent::SystemPrompt { session, .. }
        | AdapterEvent::TurnStarted { session, .. }
        | AdapterEvent::UserMessage { session, .. }
        | AdapterEvent::ContentDelta { session, .. }
        | AdapterEvent::TurnCompleted { session, .. }
        | AdapterEvent::TurnFailed { session, .. }
        | AdapterEvent::Request { session, .. }
        | AdapterEvent::RequestCancelled { session, .. }
        | AdapterEvent::RequestResolved { session, .. }
        | AdapterEvent::Compaction { session, .. }
        | AdapterEvent::Todos { session, .. }
        | AdapterEvent::Subagents { session, .. }
        | AdapterEvent::StatusFields { session, .. }
        | AdapterEvent::StatusUsage { session, .. }
        | AdapterEvent::Goal { session, .. } => Some(session.as_str().to_owned()),
        AdapterEvent::Notice { session, .. } => {
            session.as_ref().map(|session| session.as_str().to_owned())
        }
        AdapterEvent::Error { error } => error
            .session
            .as_ref()
            .map(|session| session.as_str().to_owned()),
        AdapterEvent::Initialized { .. }
        | AdapterEvent::CapabilitiesChanged { .. }
        | AdapterEvent::Suspend { .. }
        | AdapterEvent::Resume { .. }
        | AdapterEvent::ExitRequest { .. }
        | AdapterEvent::Exited { .. } => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::{AdapterEvent, Seq, SessionId, TurnId};

    fn event(session: &str, text: &str) -> EventNotification {
        EventNotification::session(
            Seq(1),
            AdapterEvent::ContentDelta {
                session: SessionId::new(session),
                turn: TurnId::new("turn-1"),
                seq: Seq(1),
                block: crate::protocol::ContentBlock::Text { text: text.into() },
            },
        )
    }

    #[test]
    fn pause_buffers_and_resume_flushes_in_order() {
        let (sink, mut rx) = EventSink::channel(8);
        sink.pause(&SessionId::new("r1"));
        sink.emit(event("r1", "a"));
        sink.emit(event("r1", "b"));
        assert!(rx.try_recv().is_err());
        sink.resume(&SessionId::new("r1"));
        assert_eq!(rx.try_recv().unwrap().event, event("r1", "a").event);
        assert_eq!(rx.try_recv().unwrap().event, event("r1", "b").event);
    }

    #[test]
    fn full_channel_buffers_and_flush_drains_in_order() {
        let (sink, mut rx) = EventSink::channel(1);
        sink.emit(event("r1", "a"));
        sink.emit(event("r1", "b"));
        assert_eq!(rx.try_recv().unwrap().event, event("r1", "a").event);
        assert!(rx.try_recv().is_err());
        sink.flush();
        assert_eq!(rx.try_recv().unwrap().event, event("r1", "b").event);
    }

    #[test]
    fn rebuild_reset_keeps_manual_pause() {
        let (sink, mut rx) = EventSink::channel(1);
        sink.pause(&SessionId::new("r1"));
        sink.emit(event("r1", "old"));
        sink.reset_after_rebuild(&SessionId::new("r1"));
        assert!(rx.try_recv().is_err());
        sink.emit(event("r1", "new"));
        sink.resume(&SessionId::new("r1"));
        assert_eq!(rx.try_recv().unwrap().event, event("r1", "new").event);
    }

    #[test]
    fn overflow_is_reported_and_requires_rebuild() {
        let (sink, mut rx) = EventSink::channel(1);
        let (overflow_tx, mut overflow_rx) = mpsc::unbounded_channel();
        sink.on_overflow(overflow_tx);
        sink.pause(&SessionId::new("r1"));
        sink.emit(event("r1", &"x".repeat(MAX_PENDING_BYTES)));
        let error = rx.try_recv().unwrap();
        assert!(matches!(error.event, AdapterEvent::Error { .. }));
        assert_eq!(overflow_rx.try_recv().unwrap(), "r1");
        sink.resume(&SessionId::new("r1"));
    }
}
