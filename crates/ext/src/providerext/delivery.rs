//! Bounded delivery between the routing table and one port stream.
//!
//! The routing table releases contiguous chunks; this queue holds them until
//! the port stream pulls. Overflow interrupts instead of growing without bound,
//! and a slow consumer is waited on outside the routing lock.

use crate::provider::ProviderChunk;
use crate::providerext::stream::{Routed, Terminal};
use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Mutex};
use tokio::sync::Notify;

/// One stream may hold this many undelivered chunks, terminal slot included.
pub const DELIVERY_QUEUE_LIMIT: usize = 256;

/// One queued item a port stream pulls.
#[derive(Debug, Clone, PartialEq)]
pub enum Delivery {
    Chunk(Box<ProviderChunk>),
    Terminal(Terminal),
}

/// What one pull found.
#[derive(Debug, Clone, PartialEq)]
pub enum Pop {
    /// One chunk or the terminal boundary, in delivery order.
    Item(Delivery),
    /// Nothing queued yet; the stream may still produce.
    Empty,
    /// The queue is drained and the stream is closed.
    Ended,
}

#[derive(Debug)]
struct Slot {
    queue: VecDeque<Delivery>,
    chunks: usize,
    ended: bool,
    notify: Arc<Notify>,
}

impl Slot {
    fn new() -> Self {
        Self {
            queue: VecDeque::new(),
            chunks: 0,
            ended: false,
            notify: Arc::new(Notify::new()),
        }
    }
}

/// The per-stream delivery queues of one resolver.
#[derive(Debug, Default)]
pub struct Deliveries {
    slots: Mutex<BTreeMap<String, Slot>>,
}

impl Deliveries {
    /// Registers a stream before its open call returns.
    pub fn open(&self, stream_id: &str) {
        self.slots
            .lock()
            .expect("delivery mutex")
            .insert(stream_id.to_owned(), Slot::new());
    }

    /// Drops a stream's queue; a later push is a no-op.
    pub fn close(&self, stream_id: &str) {
        self.slots.lock().expect("delivery mutex").remove(stream_id);
    }

    /// Queues one routed release, interrupting the stream on overflow.
    pub fn push(&self, stream_id: &str, routed: &Routed) {
        let mut slots = self.slots.lock().expect("delivery mutex");
        let Some(slot) = slots.get_mut(stream_id) else {
            return;
        };
        if slot.ended {
            return;
        }
        if slot.chunks + routed.chunks.len() > DELIVERY_QUEUE_LIMIT - 1 {
            // One slot stays reserved for the terminal boundary.
            slot.queue
                .push_back(Delivery::Terminal(Terminal::Interrupted(
                    "extension provider stream output overflow".to_owned(),
                )));
            slot.ended = true;
            slot.notify.notify_one();
            return;
        }
        for chunk in &routed.chunks {
            slot.queue
                .push_back(Delivery::Chunk(Box::new(chunk.clone())));
            slot.chunks += 1;
        }
        if let Some(terminal) = &routed.terminal {
            slot.queue.push_back(Delivery::Terminal(terminal.clone()));
            slot.ended = true;
        }
        slot.notify.notify_one();
    }

    /// Pulls the next item, or reports that the stream has ended.
    pub fn pop(&self, stream_id: &str) -> Pop {
        let mut slots = self.slots.lock().expect("delivery mutex");
        let Some(slot) = slots.get_mut(stream_id) else {
            return Pop::Ended;
        };
        if let Some(item) = slot.queue.pop_front() {
            if matches!(item, Delivery::Chunk(_)) {
                slot.chunks = slot.chunks.saturating_sub(1);
            }
            return Pop::Item(item);
        }
        let ended = slot.ended;
        if ended {
            slots.remove(stream_id);
            return Pop::Ended;
        }
        Pop::Empty
    }

    /// Waits for the next push on one stream, or returns once it is closed.
    pub async fn wait(&self, stream_id: &str) {
        let notify = {
            let slots = self.slots.lock().expect("delivery mutex");
            slots.get(stream_id).map(|slot| Arc::clone(&slot.notify))
        };
        if let Some(notify) = notify {
            notify.notified().await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::enums::ProviderChunkType;

    fn chunk(text: &str) -> ProviderChunk {
        ProviderChunk {
            type_: ProviderChunkType::Text,
            text: text.into(),
            ..Default::default()
        }
    }

    fn pushed(texts: &[&str], terminal: Option<Terminal>) -> Routed {
        Routed {
            chunks: texts.iter().map(|text| chunk(text)).collect(),
            terminal,
        }
    }

    #[test]
    fn chunks_deliver_in_order_before_the_terminal() {
        let deliveries = Deliveries::default();
        deliveries.open("s1");
        deliveries.push("s1", &pushed(&["a", "b"], Some(Terminal::Clean)));
        assert_eq!(
            deliveries.pop("s1"),
            Pop::Item(Delivery::Chunk(Box::new(chunk("a"))))
        );
        assert_eq!(
            deliveries.pop("s1"),
            Pop::Item(Delivery::Chunk(Box::new(chunk("b"))))
        );
        assert_eq!(
            deliveries.pop("s1"),
            Pop::Item(Delivery::Terminal(Terminal::Clean))
        );
        assert_eq!(deliveries.pop("s1"), Pop::Ended);
    }

    #[test]
    fn an_overflowing_stream_is_interrupted_and_ignores_more_pushes() {
        let deliveries = Deliveries::default();
        deliveries.open("s1");
        let texts = vec!["x"; DELIVERY_QUEUE_LIMIT];
        deliveries.push("s1", &pushed(&texts, None));
        deliveries.push("s1", &pushed(&["late"], None));
        let mut last = None;
        while let Pop::Item(item) = deliveries.pop("s1") {
            last = Some(item);
        }
        assert_eq!(
            last,
            Some(Delivery::Terminal(Terminal::Interrupted(
                "extension provider stream output overflow".to_owned()
            )))
        );
        assert_eq!(deliveries.pop("s1"), Pop::Ended);
    }

    #[test]
    fn a_closed_stream_is_ended_and_pushes_are_dropped() {
        let deliveries = Deliveries::default();
        deliveries.open("s1");
        deliveries.close("s1");
        deliveries.push("s1", &pushed(&["a"], None));
        assert_eq!(deliveries.pop("s1"), Pop::Ended);
    }

    #[tokio::test]
    async fn a_waiter_wakes_when_a_push_arrives_even_after_the_check() {
        let deliveries = Arc::new(Deliveries::default());
        deliveries.open("s1");
        let waiter = {
            let deliveries = Arc::clone(&deliveries);
            tokio::spawn(async move { deliveries.wait("s1").await })
        };
        deliveries.push("s1", &pushed(&["a"], Some(Terminal::Clean)));
        tokio::time::timeout(std::time::Duration::from_secs(5), waiter)
            .await
            .expect("the waiter wakes")
            .expect("no panic");
        assert_eq!(
            deliveries.pop("s1"),
            Pop::Item(Delivery::Chunk(Box::new(chunk("a"))))
        );
    }
}
