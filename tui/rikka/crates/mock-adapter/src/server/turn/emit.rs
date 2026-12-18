//! 回合输出原语：内容增量、会话事件、UI 请求与回合完成/失败

use std::collections::BTreeMap;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::Duration;

use tui_model::{
    AdapterError, AdapterEvent, ContentBlock, RequestCancelReason, RequestId, RequestKind,
    SessionId, SessionStatus, TurnId, UiField, UiOption, UiRequest, Usage,
};
use tui_protocol::{EventNotification, Message, method};

use crate::Config;

use super::super::state::{
    Answer, Pending, State, allocate_seq, fail_turn_locked, is_cancelled, record_event,
    session_event, session_event_at, set_status_locked,
};
use super::super::writer::Writer;
use super::super::{cancelled_error, now_ms};
use super::wait_turn;

pub(super) fn emit_content(
    state: &Arc<Mutex<State>>,
    pause: &Arc<Condvar>,
    writer: &Writer,
    config: &Config,
    session: &SessionId,
    turn: &TurnId,
    block: ContentBlock,
) -> bool {
    emit_content_at(state, pause, writer, config, session, turn, block, now_ms())
}

/// 带指定时刻的内容增量：脚本按固定时间线演示时长时用
#[allow(clippy::too_many_arguments)]
pub(super) fn emit_content_at(
    state: &Arc<Mutex<State>>,
    pause: &Arc<Condvar>,
    writer: &Writer,
    config: &Config,
    session: &SessionId,
    turn: &TurnId,
    block: ContentBlock,
    at_ms: u64,
) -> bool {
    if !wait_turn(state, pause, session, turn) {
        return false;
    }
    let notification = {
        let mut guard = state.lock().unwrap();
        if !guard.sessions.contains_key(session) || is_cancelled(&guard, session, turn) {
            return false;
        }
        let seq = allocate_seq(&mut guard, session);
        let event = AdapterEvent::ContentDelta {
            session: session.clone(),
            turn: turn.clone(),
            seq,
            block,
        };
        let notification = EventNotification::session(seq, event.clone()).with_at_ms(Some(at_ms));
        record_event(&mut guard, session, seq, at_ms, event);
        notification
    };
    writer.send(Message::notification(
        method::EVENT,
        serde_json::to_value(&notification).expect("event notification serializes"),
    ));
    if config.chunk_delay_ms > 0 {
        thread::sleep(Duration::from_millis(config.chunk_delay_ms));
    }
    true
}

pub(super) fn emit_session_event(
    state: &Arc<Mutex<State>>,
    writer: &Writer,
    session: &SessionId,
    event: AdapterEvent,
) -> bool {
    let notification = {
        let mut guard = state.lock().unwrap();
        session_event(&mut guard, session, event)
    };
    if let Some(notification) = notification {
        writer.send(Message::notification(
            method::EVENT,
            serde_json::to_value(&notification).expect("event notification serializes"),
        ));
        true
    } else {
        false
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn request_turn(
    state: &Arc<Mutex<State>>,
    pause: &Arc<Condvar>,
    writer: &Writer,
    session: &SessionId,
    turn: &TurnId,
    kind: RequestKind,
    title: &str,
    body: &str,
    options: Vec<UiOption>,
    fields: Vec<UiField>,
    timeout: Duration,
) {
    let (request, updated, request_event, receiver) = {
        let mut guard = state.lock().unwrap();
        if !guard.sessions.contains_key(session) || is_cancelled(&guard, session, turn) {
            return;
        }
        guard.next_request += 1;
        let request = UiRequest {
            id: RequestId::new(format!("r-{}", guard.next_request)),
            kind,
            title: title.to_owned(),
            body: body.to_owned(),
            options,
            custom: kind == RequestKind::Question,
            fields,
            expires_at_ms: Some(now_ms() + timeout.as_millis() as u64),
        };
        let (sender, receiver) = mpsc::channel();
        guard.pending.insert(
            request.id.clone(),
            Pending {
                session: session.clone(),
                sender,
            },
        );
        let updated = set_status_locked(&mut guard, session, SessionStatus::Waiting);
        let request_event = session_event(
            &mut guard,
            session,
            AdapterEvent::Request {
                session: session.clone(),
                request: request.clone(),
            },
        );
        (request, updated, request_event, receiver)
    };

    if let Some(event) = updated {
        send_event(writer, event);
    }
    let Some(event) = request_event else {
        return;
    };
    send_event(writer, event);

    match receiver.recv_timeout(timeout) {
        Ok(Answer::Value(value)) => {
            let (updated, resolved, notice) = {
                let mut guard = state.lock().unwrap();
                let updated = set_status_locked(&mut guard, session, SessionStatus::Working);
                let resolved = session_event(
                    &mut guard,
                    session,
                    AdapterEvent::RequestResolved {
                        session: session.clone(),
                        request: request.id.clone(),
                        value: value.clone(),
                    },
                );
                let notice = session_event(
                    &mut guard,
                    session,
                    AdapterEvent::Notice {
                        session: Some(session.clone()),
                        code: "mock.response".to_owned(),
                        params: BTreeMap::from([("value".to_owned(), value.to_string())]),
                    },
                );
                (updated, resolved, notice)
            };
            if let Some(event) = updated {
                send_event(writer, event);
            }
            if let Some(event) = resolved {
                send_event(writer, event);
            }
            if let Some(event) = notice {
                send_event(writer, event);
            }
            if wait_turn(state, pause, session, turn) {
                complete_turn(state, writer, session, turn, "request");
            }
        }
        Ok(Answer::Dismiss) => {
            let (updated, cancelled) = {
                let mut guard = state.lock().unwrap();
                let updated = set_status_locked(&mut guard, session, SessionStatus::Working);
                let cancelled = session_event(
                    &mut guard,
                    session,
                    AdapterEvent::RequestCancelled {
                        session: session.clone(),
                        request: request.id.clone(),
                        reason: RequestCancelReason::Dismissed,
                    },
                );
                (updated, cancelled)
            };
            if let Some(event) = updated {
                send_event(writer, event);
            }
            if let Some(event) = cancelled {
                send_event(writer, event);
            }
            if wait_turn(state, pause, session, turn) {
                complete_turn(state, writer, session, turn, "request");
            }
        }
        Err(RecvTimeoutError::Timeout) => {
            let events = {
                let mut guard = state.lock().unwrap();
                if guard.pending.remove(&request.id).is_none() {
                    return;
                }
                let cancelled = session_event(
                    &mut guard,
                    session,
                    AdapterEvent::RequestCancelled {
                        session: session.clone(),
                        request: request.id.clone(),
                        reason: RequestCancelReason::Timeout,
                    },
                );
                let mut events = Vec::new();
                if let Some(event) = cancelled {
                    events.push(event);
                }
                events.extend(fail_turn_locked(
                    &mut guard,
                    session,
                    turn,
                    SessionStatus::Idle,
                    cancelled_error(session, turn),
                    false,
                ));
                events
            };
            for event in events {
                send_event(writer, event);
            }
        }
        Err(RecvTimeoutError::Disconnected) => {}
    }
}

pub(super) fn complete_turn(
    state: &Arc<Mutex<State>>,
    writer: &Writer,
    session: &SessionId,
    turn: &TurnId,
    text: &str,
) {
    complete_turn_at(state, writer, session, turn, text, now_ms());
}

pub(super) fn complete_turn_at(
    state: &Arc<Mutex<State>>,
    writer: &Writer,
    session: &SessionId,
    turn: &TurnId,
    text: &str,
    ended_at_ms: u64,
) {
    let events = {
        let mut guard = state.lock().unwrap();
        if is_cancelled(&guard, session, turn) {
            return;
        }
        let Some(entry) = guard.sessions.get_mut(session) else {
            return;
        };
        if entry.active_turn.as_ref() != Some(turn) {
            return;
        }
        entry.active_turn = None;
        entry.meta.status = SessionStatus::Idle;
        entry.meta.updated_at_ms = ended_at_ms;
        let meta = entry.meta.clone();
        let tokens = text.chars().count() as u64;

        let mut events = Vec::new();
        if let Some(event) = session_event_at(
            &mut guard,
            session,
            AdapterEvent::SessionUpdated { meta },
            ended_at_ms,
        ) {
            events.push(event);
        }
        let completed = AdapterEvent::TurnCompleted {
            session: session.clone(),
            turn: turn.clone(),
            usage: Some(Usage {
                input_tokens: tokens,
                cache_hit_tokens: Some(tokens / 2),
                cache_miss_tokens: Some(tokens - tokens / 2),
                output_tokens: tokens,
                cost_usd: None,
            }),
            ended_at_ms: Some(ended_at_ms),
        };
        if let Some(event) = session_event_at(&mut guard, session, completed, ended_at_ms) {
            events.push(event);
        }
        events
    };
    for event in events {
        send_event(writer, event);
    }
}

pub(super) fn fail_turn(
    state: &Arc<Mutex<State>>,
    writer: &Writer,
    session: &SessionId,
    turn: &TurnId,
    error: AdapterError,
) {
    let events = {
        let mut guard = state.lock().unwrap();
        fail_turn_locked(&mut guard, session, turn, SessionStatus::Idle, error, false)
    };
    for event in events {
        send_event(writer, event);
    }
}

fn send_event(writer: &Writer, event: EventNotification) {
    let params = serde_json::to_value(&event).expect("event notification serializes");
    writer.send(Message::notification(method::EVENT, params));
}
