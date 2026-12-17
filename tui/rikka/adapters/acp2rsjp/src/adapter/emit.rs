//! 事件发射：分配 seq、写回放、按流控缓冲

use crate::protocol::{
    AdapterEvent, EventNotification, ReplayEvent, Seq, SessionId, TimestampMs, notification_line,
};

use super::replay::Replay;
use super::state::State;
use super::writer::Writer;

/// 会话事件：seq 单点分配，回放与实时共用同一份内容
pub(super) fn session(
    state: &mut State,
    writer: &Writer,
    session: &SessionId,
    at_ms: TimestampMs,
    build: impl FnOnce(Seq) -> AdapterEvent,
) -> bool {
    let Some(notification) = record(state, session, at_ms, build) else {
        return false;
    };
    if state.paused.contains(session) {
        state
            .outbox
            .entry(session.clone())
            .or_default()
            .push(notification);
    } else {
        send(writer, &notification);
    }
    true
}

/// 只写回放、不发通知：历史由 attach 分页交给前端，不能当实时事件播出去
pub(super) fn replay(
    state: &mut State,
    session: &SessionId,
    at_ms: TimestampMs,
    build: impl FnOnce(Seq) -> AdapterEvent,
) -> bool {
    record(state, session, at_ms, build).is_some()
}

fn record(
    state: &mut State,
    session: &SessionId,
    at_ms: TimestampMs,
    build: impl FnOnce(Seq) -> AdapterEvent,
) -> Option<EventNotification> {
    if !state.sessions.contains_key(session) {
        return None;
    }
    let seq = {
        let next = state.seqs.entry(session.clone()).or_insert(0);
        *next += 1;
        Seq(*next)
    };
    let event = build(seq);
    let notification = EventNotification::session(seq, event.clone()).with_at_ms(Some(at_ms));
    let max_events = state.replay_max_events;
    let max_bytes = state.replay_max_bytes;
    state
        .replay
        .entry(session.clone())
        .or_insert_with(|| Replay::new(max_events, max_bytes))
        .push(ReplayEvent::new(seq, Some(at_ms), event));
    Some(notification)
}

pub(super) fn global(writer: &Writer, event: AdapterEvent) {
    send(writer, &EventNotification::global(event));
}

pub(super) fn flush(state: &mut State, writer: &Writer, session: &SessionId) {
    let Some(buffered) = state.outbox.remove(session) else {
        return;
    };
    for notification in buffered {
        send(writer, &notification);
    }
}

fn send(writer: &Writer, notification: &EventNotification) {
    let params = serde_json::to_value(notification).expect("event notification serializes");
    writer.send(notification_line("event", &params));
}
