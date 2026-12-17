//! 每会话回放：按条数与字节双上限丢最旧

use std::collections::VecDeque;

use crate::protocol::ReplayEvent;

pub(crate) struct Replay {
    events: VecDeque<Entry>,
    bytes: usize,
    max_events: usize,
    max_bytes: usize,
    dropped: u64,
    /// 已丢弃的最后一条 seq；attach 的 cursor 早于它就说明历史不完整
    dropped_through: u64,
}

struct Entry {
    event: ReplayEvent,
    size: usize,
}

pub(crate) struct Page {
    pub events: Vec<ReplayEvent>,
    pub next_cursor: Option<String>,
    pub truncated: bool,
    pub dropped: u64,
    pub first_seq: Option<u64>,
}

impl Replay {
    pub(crate) fn new(max_events: usize, max_bytes: usize) -> Self {
        Self {
            events: VecDeque::new(),
            bytes: 0,
            max_events,
            max_bytes,
            dropped: 0,
            dropped_through: 0,
        }
    }

    pub(crate) fn push(&mut self, event: ReplayEvent) {
        let size = serde_json::to_vec(&event)
            .map(|value| value.len())
            .unwrap_or_default();
        self.bytes += size;
        self.events.push_back(Entry { event, size });
        while self.events.len() > self.max_events || self.bytes > self.max_bytes {
            let Some(dropped) = self.events.pop_front() else {
                break;
            };
            self.bytes = self.bytes.saturating_sub(dropped.size);
            self.dropped += 1;
            self.dropped_through = dropped.event.seq.0;
        }
    }

    pub(crate) fn page(&self, cursor: u64, limit: usize) -> Page {
        let truncated = cursor < self.dropped_through;
        let mut remaining = self
            .events
            .iter()
            .filter(|entry| entry.event.seq.0 > cursor);
        let mut events = Vec::with_capacity(limit.min(self.events.len()));
        for entry in remaining.by_ref().take(limit) {
            events.push(entry.event.clone());
        }
        let has_more = remaining.next().is_some();
        let next_cursor = has_more
            .then(|| events.last().map(|event| event.seq.0.to_string()))
            .flatten();
        Page {
            first_seq: events.first().map(|event| event.seq.0),
            events,
            next_cursor,
            truncated,
            dropped: self.dropped,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::{AdapterEvent, Seq, SessionId};

    fn event(seq: u64) -> ReplayEvent {
        ReplayEvent::new(
            Seq(seq),
            Some(seq),
            AdapterEvent::Notice {
                session: Some(SessionId::new("s-1")),
                code: format!("e{seq}"),
                params: Default::default(),
            },
        )
    }

    #[test]
    fn keeps_the_newest_by_event_count() {
        let mut replay = Replay::new(3, 1 << 20);
        for seq in 1..=5 {
            replay.push(event(seq));
        }
        let page = replay.page(0, 10);
        assert_eq!(page.events.len(), 3);
        assert_eq!(page.events[0].seq.0, 3);
        assert!(page.truncated);
        assert_eq!(page.dropped, 2);
        assert_eq!(page.first_seq, Some(3));
        assert_eq!(page.next_cursor, None);
    }

    #[test]
    fn cursor_inside_the_retained_window_is_not_truncated() {
        let mut replay = Replay::new(3, 1 << 20);
        for seq in 1..=5 {
            replay.push(event(seq));
        }
        assert!(!replay.page(2, 10).truncated);
        assert!(replay.page(1, 10).truncated);
    }

    #[test]
    fn pages_with_cursor() {
        let mut replay = Replay::new(10, 1 << 20);
        for seq in 1..=5 {
            replay.push(event(seq));
        }
        let first = replay.page(0, 2);
        assert_eq!(first.events.len(), 2);
        assert_eq!(first.next_cursor.as_deref(), Some("2"));
        let second = replay.page(2, 10);
        assert_eq!(second.events.len(), 3);
        assert_eq!(second.next_cursor, None);
    }

    #[test]
    fn byte_cap_drops_the_oldest() {
        let one = serde_json::to_vec(&event(1)).expect("size").len();
        let mut replay = Replay::new(100, one * 2 + one / 2);
        for seq in 1..=4 {
            replay.push(event(seq));
        }
        let page = replay.page(0, 100);
        assert!(page.events.len() <= 2, "kept {}", page.events.len());
        assert!(page.truncated);
    }
}
