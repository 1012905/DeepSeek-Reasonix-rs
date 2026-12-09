//! The ordered delivery state machine for extension provider streams.
//!
//! Chunks arrive with 1-based contiguous sequence numbers, buffer out of order,
//! and flush contiguously. `stream/end` freezes the terminal boundary, and a
//! gap converts a missing tail chunk into an interruption instead of a hang.

use crate::provider::{ProviderChunk, StreamChunkParams, StreamEndParams};
use std::collections::BTreeMap;

/// Bounds out-of-order buffering: a sequencing bug must not grow host memory.
pub const PENDING_WINDOW_LIMIT: i64 = 256;

/// Why one routed message changed nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ignored {
    /// No stream is registered under that id.
    UnknownStream,
    /// The chunk duplicates or precedes the delivery boundary.
    DuplicateSequence,
    /// The chunk is held until the sequence in front of it arrives.
    Buffered,
    /// The chunk belongs to a superseded runtime generation.
    StaleGeneration,
}

/// The terminal state of one stream.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Terminal {
    /// The producer closed the stream exactly at its boundary.
    Clean,
    /// The producer reported a failure (message already redacted by the host).
    Failed(String),
    /// A gap, overflow, or crash interrupted delivery.
    Interrupted(String),
}

/// What one routing call released for delivery.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Routed {
    pub chunks: Vec<ProviderChunk>,
    pub terminal: Option<Terminal>,
}

/// One routing call's result.
#[derive(Debug, Clone, PartialEq)]
pub enum Routing {
    Ignored(Ignored),
    Routed(Routed),
}

#[derive(Debug)]
struct Route {
    next_seq: i64,
    pending: BTreeMap<i64, ProviderChunk>,
    ended: bool,
    end_seq: i64,
    end_error: String,
    interrupted: bool,
    gap_armed: bool,
    delivery: Vec<ProviderChunk>,
    terminal: Option<Terminal>,
}

impl Route {
    fn new() -> Self {
        Self {
            next_seq: 1,
            pending: BTreeMap::new(),
            ended: false,
            end_seq: 0,
            end_error: String::new(),
            interrupted: false,
            gap_armed: false,
            delivery: Vec::new(),
            terminal: None,
        }
    }

    fn finish(&mut self, terminal: Terminal) {
        if self.terminal.is_none() {
            self.terminal = Some(terminal);
        }
    }

    fn take(&mut self) -> Routed {
        Routed {
            chunks: std::mem::take(&mut self.delivery),
            terminal: self.terminal.take(),
        }
    }
}

/// The registered streams of one runtime generation.
#[derive(Debug, Default)]
pub struct StreamTable {
    streams: BTreeMap<String, Route>,
}

impl StreamTable {
    /// Registers a stream before its open call returns.
    pub fn register(&mut self, stream_id: &str) {
        self.streams.insert(stream_id.to_owned(), Route::new());
    }

    /// Drops a stream whose open never completed.
    pub fn remove(&mut self, stream_id: &str) {
        self.streams.remove(stream_id);
    }

    /// Whether the stream is still registered.
    pub fn contains(&self, stream_id: &str) -> bool {
        self.streams.contains_key(stream_id)
    }

    /// The next sequence the stream is waiting for.
    pub fn next_seq(&self, stream_id: &str) -> Option<i64> {
        self.streams.get(stream_id).map(|route| route.next_seq)
    }

    /// Routes one chunk into its stream and flushes the contiguous prefix.
    pub fn chunk(&mut self, params: &StreamChunkParams) -> Routing {
        let Some(route) = self.streams.get_mut(&params.stream_id) else {
            return Routing::Ignored(Ignored::UnknownStream);
        };
        if params.seq < route.next_seq {
            return Routing::Ignored(Ignored::DuplicateSequence);
        }
        if route.ended && params.seq > route.end_seq {
            route.finish(Terminal::Interrupted(format!(
                "extension stream {}: chunk seq {} exceeds frozen LastSeq {}",
                params.stream_id, params.seq, route.end_seq
            )));
            return self.finished(&params.stream_id);
        }
        if params.seq >= route.next_seq + PENDING_WINDOW_LIMIT {
            route.finish(Terminal::Interrupted(format!(
                "extension stream {}: chunk seq {} exceeds the pending window of stream seq {}",
                params.stream_id, params.seq, route.next_seq
            )));
            return self.finished(&params.stream_id);
        }
        route.pending.insert(params.seq, params.chunk.clone());
        self.flush(&params.stream_id);
        self.drain(&params.stream_id)
    }

    /// Routes one `stream/end`, freezing the boundary it names.
    pub fn end(&mut self, params: &StreamEndParams) -> Routing {
        let Some(route) = self.streams.get_mut(&params.stream_id) else {
            return Routing::Ignored(Ignored::UnknownStream);
        };
        if route.ended {
            if route.end_seq != params.last_seq
                || route.end_error != params.error
                || route.interrupted != params.interrupted
            {
                route.finish(Terminal::Interrupted(format!(
                    "extension stream {}: conflicting duplicate end changed frozen LastSeq or terminal state",
                    params.stream_id
                )));
                return self.finished(&params.stream_id);
            }
            self.flush(&params.stream_id);
            return self.drain(&params.stream_id);
        }
        route.ended = true;
        route.end_seq = params.last_seq;
        route.end_error = params.error.clone();
        route.interrupted = params.interrupted;
        if let Some(seq) = route.pending.keys().find(|seq| **seq > route.end_seq) {
            let seq = *seq;
            route.finish(Terminal::Interrupted(format!(
                "extension stream {}: buffered chunk seq {} exceeds frozen LastSeq {}",
                params.stream_id, seq, route.end_seq
            )));
            return self.finished(&params.stream_id);
        }
        self.flush(&params.stream_id);
        if let Some(route) = self.streams.get_mut(&params.stream_id)
            && route.next_seq <= route.end_seq
        {
            route.gap_armed = true;
        }
        self.drain(&params.stream_id)
    }

    /// Fails every stream whose frozen boundary still misses a chunk, naming
    /// the stream with each released terminal so the caller can deliver it.
    pub fn expire_gaps(&mut self) -> Vec<(String, Routed)> {
        let ids: Vec<String> = self
            .streams
            .iter()
            .filter(|(_, route)| route.ended && route.gap_armed && route.next_seq <= route.end_seq)
            .map(|(id, _)| id.clone())
            .collect();
        let mut out = Vec::new();
        for id in ids {
            if let Some(route) = self.streams.get_mut(&id) {
                route.finish(Terminal::Interrupted(format!(
                    "extension provider stream missing chunk {} of {}",
                    route.next_seq, route.end_seq
                )));
            }
            if let Routing::Routed(routed) = self.finished(&id) {
                out.push((id, routed));
            }
        }
        out
    }

    fn flush(&mut self, stream_id: &str) {
        let Some(route) = self.streams.get_mut(stream_id) else {
            return;
        };
        while let Some(chunk) = route.pending.remove(&route.next_seq) {
            route.delivery.push(chunk);
            route.next_seq += 1;
        }
        if !route.ended || route.next_seq <= route.end_seq {
            return;
        }
        let terminal = if route.interrupted {
            let message = if route.end_error.is_empty() {
                "extension provider stream was interrupted".to_owned()
            } else {
                route.end_error.clone()
            };
            Terminal::Interrupted(message)
        } else if !route.end_error.is_empty() {
            Terminal::Failed(route.end_error.clone())
        } else {
            Terminal::Clean
        };
        route.finish(terminal);
    }

    fn finished(&mut self, stream_id: &str) -> Routing {
        let Some(mut route) = self.streams.remove(stream_id) else {
            return Routing::Ignored(Ignored::UnknownStream);
        };
        let mut routed = route.take();
        if routed.chunks.is_empty() && routed.terminal.is_none() {
            return Routing::Ignored(Ignored::DuplicateSequence);
        }
        Routing::Routed(std::mem::take(&mut routed))
    }

    fn drain(&mut self, stream_id: &str) -> Routing {
        let finished = self
            .streams
            .get(stream_id)
            .is_some_and(|route| route.terminal.is_some());
        if finished {
            return self.finished(stream_id);
        }
        match self.streams.get_mut(stream_id) {
            Some(route) => {
                let routed = route.take();
                if routed.chunks.is_empty() {
                    Routing::Ignored(Ignored::Buffered)
                } else {
                    Routing::Routed(routed)
                }
            }
            None => Routing::Ignored(Ignored::UnknownStream),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::enums::ProviderChunkType;
    use crate::provider::StreamEndParams;

    fn chunk(stream: &str, seq: i64) -> StreamChunkParams {
        StreamChunkParams {
            stream_id: stream.into(),
            seq,
            chunk: ProviderChunk {
                type_: ProviderChunkType::Text,
                text: format!("c{seq}"),
                ..Default::default()
            },
            generation: 0,
            epoch: String::new(),
        }
    }

    fn end(stream: &str, last_seq: i64) -> StreamEndParams {
        StreamEndParams {
            stream_id: stream.into(),
            last_seq,
            error: String::new(),
            interrupted: false,
        }
    }

    fn texts(routed: Routed) -> Vec<String> {
        routed.chunks.into_iter().map(|c| c.text).collect()
    }

    fn routed(routing: Routing) -> Routed {
        match routing {
            Routing::Routed(routed) => routed,
            Routing::Ignored(why) => panic!("expected delivery, got {why:?}"),
        }
    }

    #[test]
    fn contiguous_chunks_deliver_in_order() {
        let mut table = StreamTable::default();
        table.register("s1");
        assert_eq!(texts(routed(table.chunk(&chunk("s1", 1)))), vec!["c1"]);
        assert_eq!(texts(routed(table.chunk(&chunk("s1", 2)))), vec!["c2"]);
        let done = routed(table.end(&end("s1", 2)));
        assert_eq!(done.terminal, Some(Terminal::Clean));
        assert!(!table.contains("s1"));
    }

    #[test]
    fn out_of_order_chunks_buffer_until_the_gap_fills() {
        let mut table = StreamTable::default();
        table.register("s1");
        assert_eq!(
            table.chunk(&chunk("s1", 2)),
            Routing::Ignored(Ignored::Buffered)
        );
        let flushed = routed(table.chunk(&chunk("s1", 1)));
        assert_eq!(texts(flushed), vec!["c1", "c2"]);
        assert_eq!(
            table.chunk(&chunk("s1", 1)),
            Routing::Ignored(Ignored::DuplicateSequence)
        );
    }

    #[test]
    fn unknown_streams_are_ignored() {
        let mut table = StreamTable::default();
        assert_eq!(
            table.chunk(&chunk("missing", 1)),
            Routing::Ignored(Ignored::UnknownStream)
        );
        assert_eq!(
            table.end(&end("missing", 1)),
            Routing::Ignored(Ignored::UnknownStream)
        );
    }

    #[test]
    fn a_pending_window_overflow_interrupts_instead_of_growing() {
        let mut table = StreamTable::default();
        table.register("s1");
        let overflow = routed(table.chunk(&chunk("s1", PENDING_WINDOW_LIMIT + 1)));
        let Some(Terminal::Interrupted(message)) = overflow.terminal else {
            panic!("expected an interruption");
        };
        assert!(message.contains("pending window"));
        assert!(!table.contains("s1"));
    }

    #[test]
    fn chunks_beyond_the_frozen_boundary_interrupt() {
        let mut table = StreamTable::default();
        table.register("s1");
        table.chunk(&chunk("s1", 1));
        routed(table.end(&end("s1", 1)));
        assert!(!table.contains("s1"));
        table.register("s2");
        table.chunk(&chunk("s2", 1));
        table.end(&end("s2", 1));
        assert_eq!(
            table.chunk(&chunk("s2", 3)),
            Routing::Ignored(Ignored::UnknownStream)
        );
    }

    #[test]
    fn a_gap_after_end_expires_as_an_interruption() {
        let mut table = StreamTable::default();
        table.register("s1");
        table.chunk(&chunk("s1", 1));
        assert_eq!(
            table.end(&end("s1", 3)),
            Routing::Ignored(Ignored::Buffered)
        );
        assert_eq!(table.next_seq("s1"), Some(2));
        let expired = table.expire_gaps();
        assert_eq!(expired.len(), 1);
        assert_eq!(expired[0].0, "s1");
        let Some(Terminal::Interrupted(message)) = expired[0].1.terminal.clone() else {
            panic!("expected an interruption");
        };
        assert_eq!(message, "extension provider stream missing chunk 2 of 3");
        assert!(!table.contains("s1"));
    }

    #[test]
    fn a_conflicting_duplicate_end_interrupts() {
        let mut table = StreamTable::default();
        table.register("s1");
        table.chunk(&chunk("s1", 1));
        table.end(&end("s1", 2));
        let conflicting = routed(table.end(&end("s1", 5)));
        let Some(Terminal::Interrupted(message)) = conflicting.terminal else {
            panic!("expected an interruption");
        };
        assert!(message.contains("conflicting duplicate end"));
    }

    #[test]
    fn a_failed_end_reports_the_error_and_an_interrupted_end_wins() {
        let mut table = StreamTable::default();
        table.register("s1");
        table.chunk(&chunk("s1", 1));
        let mut failed = end("s1", 1);
        failed.error = "upstream 500".into();
        let done = routed(table.end(&failed));
        assert_eq!(done.terminal, Some(Terminal::Failed("upstream 500".into())));

        table.register("s2");
        let mut interrupted = end("s2", 0);
        interrupted.interrupted = true;
        let done = routed(table.end(&interrupted));
        assert_eq!(
            done.terminal,
            Some(Terminal::Interrupted(
                "extension provider stream was interrupted".into()
            ))
        );
    }

    #[test]
    fn a_buffered_run_at_the_window_edge_still_flushes_contiguously() {
        let mut table = StreamTable::default();
        table.register("s1");
        for seq in (2..=PENDING_WINDOW_LIMIT).rev() {
            assert_eq!(
                table.chunk(&chunk("s1", seq)),
                Routing::Ignored(Ignored::Buffered)
            );
        }
        let flushed = routed(table.chunk(&chunk("s1", 1)));
        assert_eq!(flushed.chunks.len(), PENDING_WINDOW_LIMIT as usize);
        assert_eq!(flushed.chunks[0].text, "c1");
        assert_eq!(
            flushed.chunks.last().unwrap().text,
            format!("c{PENDING_WINDOW_LIMIT}")
        );
    }
}
