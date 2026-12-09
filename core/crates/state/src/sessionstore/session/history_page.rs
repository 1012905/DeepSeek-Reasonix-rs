//! Anchored history paging (Go: `history_page.go`).
//!
//! The read index is derived forward from the message log and reused while
//! the log only grows; any rewrite or shrink rebuilds it under a fresh
//! snapshot identity, so a cursor held across one fails rather than reading
//! a shifted window.

use std::collections::HashMap;

use reasonix_contract::provider::{Message, Role, ToolCall};
use reasonix_contract::surfacespec::ACTION_MESSAGE_NAME;

use super::{Session, SessionState};
use crate::sessionstore::preview::steer_kind;
use crate::sessionstore::turn::classify_turn;

/// The largest page a caller may ask for (Go: the `Limit > 500` bound).
pub const HISTORY_PAGE_MAX_LIMIT: i64 = 500;

/// Why a page read refused (Go: the two sentinels).
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum HistoryPageError {
    #[error("history snapshot changed")]
    SnapshotChanged,
    #[error("invalid history page range")]
    PageRange,
}

/// One page request (Go: `HistoryPageRequest`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HistoryPageRequest {
    /// The snapshot identity a prior page reported; empty reads the tail.
    pub identity: String,
    /// The transcript length the cursor was taken against.
    pub anchor: i64,
    /// The exclusive end of the window.
    pub before: i64,
    /// The maximum number of messages in the page.
    pub limit: i64,
}

/// Tool context carried across a page boundary (Go: `HistoryToolContext`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HistoryToolContext {
    pub message_index: i64,
    pub ordinal: i64,
    pub call: ToolCall,
}

/// One page and the projection context around it (Go: `HistoryPageRead`).
#[derive(Debug, Clone, Default)]
pub struct HistoryPageRead {
    pub identity: String,
    pub version: u64,
    pub start: i64,
    pub end: i64,
    pub total: i64,
    pub messages: Vec<Message>,
    pub work_ms: Vec<i64>,
    pub tool_context: Vec<HistoryToolContext>,
    pub turn_started_at: i64,
}

/// Turn accumulation carried from one message to the next (Go: `historyRun`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct HistoryRun {
    turn: i64,
    run: i64,
    /// Index of the message that can still close this turn; -1 for none.
    closing: i64,
    started: i64,
}

/// Derived forward-only index over the transcript (Go: `historyReadIndex`).
#[derive(Debug, Clone, Default)]
pub(crate) struct HistoryReadIndex {
    identity: String,
    version: u64,
    rewrite: i64,
    calls: HashMap<String, HistoryToolContext>,
    results: HashMap<usize, HistoryToolContext>,
    outputs: HashMap<String, usize>,
    prefix: Vec<HistoryRun>,
    work: Vec<i64>,
    closed_at: Vec<i64>,
}

impl HistoryReadIndex {
    fn new(rewrite: i64) -> HistoryReadIndex {
        HistoryReadIndex {
            identity: new_snapshot_identity(),
            rewrite,
            ..HistoryReadIndex::default()
        }
    }

    fn extend(&mut self, messages: &[Message], version: u64) {
        let mut state = match self.prefix.last() {
            Some(last) => *last,
            None => HistoryRun {
                closing: -1,
                ..HistoryRun::default()
            },
        };
        let from = self.prefix.len();
        for (index, m) in messages.iter().enumerate().skip(from) {
            let visible = !m.local_only || m.name != ACTION_MESSAGE_NAME;
            self.work.push(0);
            self.closed_at.push(0);
            if m.role == Role::USER {
                self.extend_user(m, &mut state, index);
            } else if m.role == Role::ASSISTANT {
                self.extend_assistant(m, &mut state, index, visible);
            } else if m.role == Role::TOOL {
                self.extend_tool(m, index, visible);
            }
            self.prefix.push(state);
        }
        self.version = version;
    }

    fn extend_user(&mut self, m: &Message, state: &mut HistoryRun, index: usize) {
        let (_, _, steer) = steer_kind(&m.content);
        let action = m.local_only && m.name == ACTION_MESSAGE_NAME;
        if !steer && !m.host_authored && !action {
            state.started = m.created_at;
        }
        let class = classify_turn(m, 0);
        if class.steer {
            return;
        }
        state.turn += state.run;
        state.run = 0;
        if !class.starts_turn {
            return;
        }
        if state.closing >= 0 {
            let closing = state.closing as usize;
            self.work[closing] = state.turn;
            self.closed_at[closing] = index as i64;
        }
        *state = HistoryRun {
            closing: -1,
            started: state.started,
            ..HistoryRun::default()
        };
    }

    fn extend_assistant(
        &mut self,
        m: &Message,
        state: &mut HistoryRun,
        index: usize,
        visible: bool,
    ) {
        if m.tool_calls.is_empty() && m.work_duration_ms > 0 {
            state.run = state.run.max(m.work_duration_ms);
            state.closing = index as i64;
        }
        if !visible {
            return;
        }
        for (ordinal, call) in m.tool_calls.iter().enumerate() {
            self.calls.insert(
                call.id.clone(),
                HistoryToolContext {
                    message_index: index as i64,
                    ordinal: ordinal as i64,
                    call: call.clone(),
                },
            );
        }
    }

    fn extend_tool(&mut self, m: &Message, index: usize, visible: bool) {
        if !visible {
            return;
        }
        self.outputs.insert(m.tool_call_id.clone(), index);
        if let Some(call) = self.calls.get(&m.tool_call_id).cloned() {
            self.results.insert(index, call);
        }
    }

    fn page_context(
        &self,
        start: usize,
        end: usize,
        anchor: usize,
    ) -> (Vec<i64>, Vec<HistoryToolContext>) {
        let mut work = vec![0i64; end - start];
        let mut contexts: Vec<HistoryToolContext> = Vec::new();
        let mut seen: Vec<(i64, i64)> = Vec::new();
        for index in start..end {
            let closed = self.closed_at[index];
            if closed > 0 && (closed as usize) < anchor {
                work[index - start] = self.work[index];
            }
            if let Some(call) = self
                .results
                .get(&index)
                .filter(|c| (c.message_index as usize) < start)
            {
                let key = (call.message_index, call.ordinal);
                if !seen.contains(&key) {
                    seen.push(key);
                    contexts.push(call.clone());
                }
            }
        }
        if anchor > 0 {
            let state = self.prefix[anchor - 1];
            if state.closing >= start as i64 && state.closing < end as i64 {
                work[(state.closing - start as i64) as usize] = state.turn + state.run;
            }
        }
        contexts.sort_by(|a, b| {
            a.message_index
                .cmp(&b.message_index)
                .then(a.ordinal.cmp(&b.ordinal))
        });
        (work, contexts)
    }
}

/// Reuses the cached index while the log only grew (Go: `historyIndexLocked`).
fn index_locked(st: &mut SessionState) {
    let count = st.messages.len();
    let rebuild = match &st.history_read {
        None => true,
        Some(idx) => {
            idx.rewrite != st.rewrite_version
                || idx.prefix.len() > count
                || st.version.wrapping_sub(idx.version) != (count - idx.prefix.len()) as u64
        }
    };
    let mut index = if rebuild {
        HistoryReadIndex::new(st.rewrite_version)
    } else {
        st.history_read.take().unwrap_or_default()
    };
    index.extend(&st.messages, st.version);
    st.history_read = Some(index);
}

fn page_locked(
    index: &HistoryReadIndex,
    st: &SessionState,
    count: usize,
    request: &HistoryPageRequest,
) -> Result<HistoryPageRead, HistoryPageError> {
    if !request.identity.is_empty() && request.identity != index.identity {
        return Err(HistoryPageError::SnapshotChanged);
    }
    let (mut anchor, mut end) = (request.anchor, request.before);
    if request.identity.is_empty() {
        anchor = count as i64;
        end = count as i64;
    }
    if request.limit <= 0
        || request.limit > HISTORY_PAGE_MAX_LIMIT
        || anchor < 0
        || anchor > count as i64
        || end < 0
        || end > anchor
    {
        return Err(HistoryPageError::PageRange);
    }
    let start = (end - request.limit).max(0) as usize;
    let end = end as usize;
    let mut page = HistoryPageRead {
        identity: index.identity.clone(),
        version: st.version,
        start: start as i64,
        end: end as i64,
        total: anchor,
        messages: st.messages[start..end].to_vec(),
        ..HistoryPageRead::default()
    };
    if start > 0 {
        page.turn_started_at = index.prefix[start - 1].started;
    }
    let (work, contexts) = index.page_context(start, end, anchor as usize);
    page.work_ms = work;
    page.tool_context = contexts;
    Ok(page)
}

impl Session {
    /// Captures range, identity and projection context under one session lock
    /// (Go: `ReadHistoryPage`).
    pub fn read_history_page(
        &self,
        request: &HistoryPageRequest,
    ) -> Result<HistoryPageRead, HistoryPageError> {
        let mut st = self.write();
        index_locked(&mut st);
        let count = st.messages.len();
        let index = st
            .history_read
            .as_ref()
            .expect("index_locked always installs one");
        page_locked(index, &st, count, request)
    }

    /// The stored output of a tool call, from the same index a page was cut
    /// against (Go: `ReadHistoryToolOutput`).
    pub fn read_history_tool_output(&self, id: &str) -> Option<String> {
        let mut st = self.write();
        index_locked(&mut st);
        let at = st
            .history_read
            .as_ref()
            .and_then(|idx| idx.outputs.get(id).copied())?;
        st.messages.get(at).map(|m| m.content.clone())
    }
}

/// A snapshot token; nothing persists it, so it needs no vendor alphabet.
fn new_snapshot_identity() -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut bytes = [0u8; 8];
    let fallback = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    if getrandom::fill(&mut bytes).is_err() {
        bytes = fallback.to_le_bytes();
    }
    let mut out = String::with_capacity(16);
    for byte in bytes {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0f) as usize] as char);
    }
    out
}

#[cfg(test)]
#[path = "history_page_tests.rs"]
mod tests;
