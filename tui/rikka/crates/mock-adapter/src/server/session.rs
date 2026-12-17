//! 会话生命周期：创建、列表、附着回放、分叉、打断、改名与删除

use std::collections::{BTreeMap, BTreeSet};

use serde_json::Value;
use tui_model::{
    AdapterEvent, ContentBlock, RequestCancelReason, Seq, SessionId, SessionMeta, SessionStatus,
    UsageMode, caps,
};
use tui_protocol::{
    AttachHistory, ReplayEvent, ResponseError, SessionAttachParams, SessionCreateParams,
    SessionCreateResult, SessionDeleteParams, SessionForkParams, SessionForkResult,
    SessionInterruptParams, SessionListParams, SessionListResult, SessionRenameParams,
    SessionRewindParams, error_code,
};

use super::fixtures::{default_agent, mock_agents, mock_status_fields, system_prompt};
use super::state::{
    Session, StoredBlob, cancel_turn, fail_turn_locked, remove_pending_for_session,
    remove_session_locked, session_event,
};
use super::{
    After, Control, Server, cancelled_error, check_effort, decode_params, now_ms, reply, to_value,
    unknown_session,
};

const DEFAULT_ATTACH_LIMIT: u32 = 100;
const MAX_ATTACH_LIMIT: u32 = 500;

impl Server {
    pub(super) fn session_create(&self, params: Value) -> Result<Control, ResponseError> {
        let params: SessionCreateParams = decode_params(params)?;
        self.require_cap(caps::SESSIONS_CREATE, None)?;
        if params.model.is_some() {
            self.require_cap(caps::MODELS_LIST, None)?;
        }
        if params.agent.is_some() {
            self.require_cap(caps::AGENTS_LIST, None)?;
        }
        if let Some(agent) = params.agent.as_deref()
            && !mock_agents().iter().any(|entry| entry.id == agent)
        {
            return Err(ResponseError::new(
                error_code::INVALID_PARAMS,
                format!("unknown agent `{agent}`"),
            ));
        }
        if params.effort.is_some() {
            self.require_cap(caps::MODELS_EFFORT, None)?;
        }
        // 会话级 MCP 集合：只在声明了 `mcp.session` 时收，形状检查与 `mcp.apply` 同一套
        if !params.mcp.is_empty() {
            self.require_cap(caps::MCP_SESSION, None)?;
            super::mcp::check_servers(&params.mcp)?;
        }
        let servers = params.mcp;

        let (result, events) = {
            let mut state = self.state.lock().unwrap();
            let selected = if state.capabilities.contains(caps::MODELS_LIST) {
                match params.model.as_deref() {
                    Some(id) => Some(state.model(id).ok_or_else(|| {
                        ResponseError::new(
                            error_code::INVALID_PARAMS,
                            format!("unknown model `{id}`"),
                        )
                    })?),
                    None => {
                        let models = state.models();
                        let index = models
                            .iter()
                            .position(|model| model.is_default)
                            .unwrap_or(0);
                        models.into_iter().nth(index)
                    }
                }
            } else {
                None
            };
            state.next_session += 1;
            let session = SessionId::new(format!("s-{}", state.next_session));
            let model = selected.as_ref().map(|model| model.id.clone());
            let agent = if state.capabilities.contains(caps::AGENTS_LIST) {
                params
                    .agent
                    .clone()
                    .or_else(|| Some(default_agent().to_owned()))
            } else {
                None
            };
            let effort = match (params.effort.as_deref(), selected.as_ref()) {
                (Some(effort), Some(model)) => {
                    check_effort(model, effort)?;
                    (effort != tui_model::DEFAULT_EFFORT).then(|| effort.to_owned())
                }
                // 目录为空时没有模型可挂档位
                (Some(_), None) => None,
                (None, _) => None,
            };
            let meta = SessionMeta {
                id: session.clone(),
                title: params
                    .title
                    .unwrap_or_else(|| format!("Session {}", state.next_session)),
                cwd: params.cwd,
                status: SessionStatus::Idle,
                updated_at_ms: now_ms(),
                model,
                agent,
                effort,
                permission: state
                    .capabilities
                    .contains(caps::INTERACTION_PERMISSION)
                    .then(|| super::fixtures::permission_state("ask")),
            };
            state.sessions.insert(
                session.clone(),
                Session {
                    meta: meta.clone(),
                    active_turn: None,
                    queued: Vec::new(),
                    blobs: BTreeMap::new(),
                    uploads: BTreeMap::new(),
                    mcp: servers,
                },
            );
            state.seqs.insert(session.clone(), 0);
            state.replay.insert(session.clone(), Vec::new());

            let event = session_event(
                &mut state,
                &session,
                AdapterEvent::SessionCreated { meta: meta.clone() },
            )
            .expect("new session exists");
            let mut events = vec![After::Event(event)];
            if state.capabilities.contains(caps::CONTEXT_INJECT)
                && let Some(prompt) = session_event(
                    &mut state,
                    &session,
                    AdapterEvent::SystemPrompt {
                        session: session.clone(),
                        text: system_prompt(),
                    },
                )
            {
                events.push(After::Event(prompt));
            }
            if state.capabilities.contains(caps::STATUS_FIELDS)
                && let Some(status) = session_event(
                    &mut state,
                    &session,
                    AdapterEvent::StatusFields {
                        session: session.clone(),
                        fields: mock_status_fields(),
                    },
                )
            {
                events.push(After::Event(status));
            }
            if state.capabilities.contains(caps::STATUS_USAGE)
                && let Some(usage) = session_event(
                    &mut state,
                    &session,
                    AdapterEvent::StatusUsage {
                        session: session.clone(),
                        mode: UsageMode::Accumulate,
                        usage: None,
                    },
                )
            {
                events.push(After::Event(usage));
            }
            (to_value(&SessionCreateResult { session: meta }), events)
        };

        Ok(reply(result, events))
    }

    /// 分叉到 `at` 这一轮为止：新会话拿到该回合及之前的全部历史，回合标识与正文都保留
    pub(super) fn session_fork(&self, params: Value) -> Result<Control, ResponseError> {
        let params: SessionForkParams = decode_params(params)?;
        self.require_cap(caps::SESSIONS_FORK, Some(&params.session))?;
        let (result, events) = {
            let mut state = self.state.lock().unwrap();
            let Some(source) = state
                .sessions
                .get(&params.session)
                .map(|entry| entry.meta.clone())
            else {
                return Err(ResponseError::new(
                    error_code::INVALID_PARAMS,
                    format!("unknown session `{}`", params.session),
                ));
            };
            // 分叉到 `at` 这一轮为止：边界落在下一个回合的第一条事件上，
            // 没有下一轮就复制到会话末尾
            let replay: &[ReplayEvent] =
                state.replay.get(&params.session).map_or(&[], Vec::as_slice);
            let Some(start) = replay.iter().position(|entry| {
                matches!(
                    &entry.event,
                    AdapterEvent::TurnStarted { turn, .. } if turn == &params.at
                )
            }) else {
                return Err(ResponseError::new(
                    error_code::INVALID_PARAMS,
                    format!("unknown turn `{}`", params.at),
                ));
            };
            let boundary = replay[start + 1..]
                .iter()
                .find(|entry| {
                    matches!(
                        &entry.event,
                        AdapterEvent::TurnStarted { turn, .. } if turn != &params.at
                    )
                })
                .map_or(Seq(u64::MAX), |entry| entry.seq);
            let history: Vec<AdapterEvent> = state
                .replay
                .get(&params.session)
                .map(|events| {
                    events
                        .iter()
                        .filter(|entry| entry.seq < boundary)
                        // 会话元数据由新会话自己的快照给出，复制过来会把标题改回源会话；
                        // goal 是会话级状态，分叉不继承父会话的目标
                        .filter(|entry| {
                            !matches!(
                                entry.event,
                                AdapterEvent::SessionCreated { .. }
                                    | AdapterEvent::SessionUpdated { .. }
                                    | AdapterEvent::SessionRemoved { .. }
                                    | AdapterEvent::Goal { .. }
                            )
                        })
                        .map(|entry| entry.event.clone())
                        .collect()
                })
                .unwrap_or_default();
            // blob 只保证本会话可读：历史里引用到的字节一起搬过去，
            // 否则新会话按 id 取图一律落空
            let blobs: BTreeMap<String, StoredBlob> = {
                let referenced = referenced_blobs(&history);
                state
                    .sessions
                    .get(&params.session)
                    .map(|entry| {
                        entry
                            .blobs
                            .iter()
                            .filter(|(id, _)| referenced.contains(id.as_str()))
                            .map(|(id, stored)| (id.clone(), stored.clone()))
                            .collect()
                    })
                    .unwrap_or_default()
            };

            // 会话级集合跟着分叉走：新会话面对的是同一份运行时
            let inherited_mcp = state
                .sessions
                .get(&params.session)
                .map(|entry| entry.mcp.clone())
                .unwrap_or_default();

            state.next_session += 1;
            let session = SessionId::new(format!("s-{}", state.next_session));
            let meta = SessionMeta {
                id: session.clone(),
                title: format!("{} fork", source.title),
                cwd: source.cwd.clone(),
                status: SessionStatus::Idle,
                updated_at_ms: now_ms(),
                model: source.model.clone(),
                agent: source.agent.clone(),
                effort: source.effort.clone(),
                permission: if state.capabilities.contains(caps::INTERACTION_PERMISSION) {
                    source.permission.clone()
                } else {
                    None
                },
            };
            state.sessions.insert(
                session.clone(),
                Session {
                    meta: meta.clone(),
                    active_turn: None,
                    queued: Vec::new(),
                    blobs,
                    uploads: BTreeMap::new(),
                    mcp: inherited_mcp,
                },
            );
            state.seqs.insert(session.clone(), 0);
            state.replay.insert(session.clone(), Vec::new());

            let mut events = Vec::new();
            if let Some(event) = session_event(
                &mut state,
                &session,
                AdapterEvent::SessionCreated { meta: meta.clone() },
            ) {
                events.push(After::Event(event));
            }
            if state.capabilities.contains(caps::STATUS_USAGE)
                && let Some(usage) = session_event(
                    &mut state,
                    &session,
                    AdapterEvent::StatusUsage {
                        session: session.clone(),
                        mode: UsageMode::Accumulate,
                        usage: None,
                    },
                )
            {
                events.push(After::Event(usage));
            }
            for event in history {
                if let Some(event) = session_event(&mut state, &session, event.rebind(&session)) {
                    events.push(After::Event(event));
                }
            }
            (to_value(&SessionForkResult { session: meta }), events)
        };

        Ok(reply(result, events))
    }

    /// 回退到 `at` 这一轮之前：删掉该轮及之后的回放，保留更早的历史。事件是
    /// 权威；`at` 必须是一轮带用户消息的起点，运行中的会话拒绝
    pub(super) fn session_rewind(&self, params: Value) -> Result<Control, ResponseError> {
        let params: SessionRewindParams = decode_params(params)?;
        self.require_cap(caps::SESSIONS_REWIND, Some(&params.session))?;
        let events = {
            let mut state = self.state.lock().unwrap();
            let Some(entry) = state.sessions.get(&params.session) else {
                return Err(unknown_session(&params.session));
            };
            if matches!(
                entry.meta.status,
                SessionStatus::Working | SessionStatus::Waiting
            ) {
                return Err(ResponseError::new(
                    error_code::BUSINESS_ERROR,
                    format!("session `{}` is running", params.session),
                ));
            }
            let replay: &[ReplayEvent] =
                state.replay.get(&params.session).map_or(&[], Vec::as_slice);
            let Some(start) = replay.iter().position(|event| {
                matches!(
                    &event.event,
                    AdapterEvent::TurnStarted { turn, .. } if turn == &params.at
                )
            }) else {
                return Err(ResponseError::new(
                    error_code::INVALID_PARAMS,
                    format!("unknown turn `{}`", params.at),
                ));
            };
            let end = replay[start + 1..]
                .iter()
                .position(|event| {
                    matches!(
                        &event.event,
                        AdapterEvent::TurnStarted { turn, .. } if turn != &params.at
                    )
                })
                .map_or(replay.len(), |offset| start + 1 + offset);
            if !replay[start..end].iter().any(|event| {
                matches!(
                    &event.event,
                    AdapterEvent::UserMessage { turn, .. } if turn == &params.at
                )
            }) {
                return Err(ResponseError::new(
                    error_code::INVALID_PARAMS,
                    format!("turn `{}` has no user message", params.at),
                ));
            }

            if let Some(replay) = state.replay.get_mut(&params.session) {
                replay.truncate(start);
            }
            state.paused.remove(&params.session);
            let meta = {
                let entry = state
                    .sessions
                    .get_mut(&params.session)
                    .expect("session checked above");
                entry.active_turn = None;
                entry.queued.clear();
                entry.meta.status = SessionStatus::Idle;
                entry.meta.updated_at_ms = now_ms();
                entry.meta.clone()
            };
            let mut events = Vec::new();
            if let Some(event) = session_event(
                &mut state,
                &params.session,
                AdapterEvent::SessionUpdated { meta },
            ) {
                events.push(event);
            }
            if let Some(event) = session_event(
                &mut state,
                &params.session,
                AdapterEvent::SessionRewound {
                    session: params.session.clone(),
                    at: params.at.clone(),
                },
            ) {
                events.push(event);
            }
            events
        };

        Ok(reply(
            Value::Null,
            events.into_iter().map(After::Event).collect(),
        ))
    }

    pub(super) fn session_list(&self, params: Value) -> Result<Control, ResponseError> {
        let _: SessionListParams = decode_params(params)?;
        self.require_cap(caps::SESSIONS_LIST, None)?;
        let sessions = {
            let state = self.state.lock().unwrap();
            state
                .sessions
                .values()
                .map(|entry| entry.meta.clone())
                .collect()
        };
        Ok(reply(to_value(&SessionListResult { sessions }), Vec::new()))
    }

    pub(super) fn session_attach(&self, params: Value) -> Result<Control, ResponseError> {
        let params: SessionAttachParams = decode_params(params)?;
        let limit = match params.limit {
            Some(0) => {
                return Err(ResponseError::new(
                    error_code::INVALID_PARAMS,
                    "limit must be greater than zero",
                ));
            }
            Some(limit) => limit.min(MAX_ATTACH_LIMIT),
            None => DEFAULT_ATTACH_LIMIT,
        };
        let cursor = match params.cursor.as_deref() {
            None => 0,
            Some(cursor) => cursor.parse::<u64>().map_err(|_| {
                ResponseError::new(
                    error_code::INVALID_PARAMS,
                    format!("invalid cursor `{cursor}`"),
                )
            })?,
        };

        let state = self.state.lock().unwrap();
        let Some(entry) = state.sessions.get(&params.session) else {
            return Err(unknown_session(&params.session));
        };
        let meta = entry.meta.clone();
        let replay_supported = state.capabilities.contains(caps::SESSIONS_REPLAY);
        let all_events: Vec<ReplayEvent> = if replay_supported {
            state
                .replay
                .get(&params.session)
                .map(|events| {
                    events
                        .iter()
                        .filter(|event| event.seq.0 > cursor)
                        .cloned()
                        .collect()
                })
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        let remaining = all_events.len();
        let events: Vec<ReplayEvent> = all_events.into_iter().take(limit as usize).collect();
        let next_cursor = if remaining > events.len() {
            events.last().map(|event| event.seq.0.to_string())
        } else {
            None
        };

        Ok(reply(
            to_value(&AttachHistory {
                session: meta,
                events,
                next_cursor,
            }),
            Vec::new(),
        ))
    }

    /// 打断正在跑的回合：回合以 cancelled 收尾，会话回到空闲。
    /// `keep_queue` 为真时排队项保留，当前回合收尾后照常开下一轮
    pub(super) fn session_interrupt(&self, params: Value) -> Result<Control, ResponseError> {
        let params: SessionInterruptParams = decode_params(params)?;
        self.require_cap(caps::SESSIONS_INTERRUPT, Some(&params.session))?;
        if params.keep_queue {
            self.require_cap(caps::SESSIONS_INTERRUPT_KEEP_QUEUE, Some(&params.session))?;
        }

        let events = {
            let mut state = self.state.lock().unwrap();
            if !state.sessions.contains_key(&params.session) {
                return Err(unknown_session(&params.session));
            }
            let turn = state
                .sessions
                .get(&params.session)
                .and_then(|entry| entry.active_turn.clone());
            let mut events = remove_pending_for_session(
                &mut state,
                &params.session,
                Some(RequestCancelReason::Superseded),
            );
            if let Some(turn) = turn {
                cancel_turn(&mut state, &params.session, &turn);
                events.extend(fail_turn_locked(
                    &mut state,
                    &params.session,
                    &turn,
                    SessionStatus::Idle,
                    cancelled_error(&params.session, &turn),
                    !params.keep_queue,
                ));
            } else if !params.keep_queue
                && let Some(entry) = state.sessions.get_mut(&params.session)
            {
                entry.queued.clear();
            }
            events
        };

        Ok(reply(
            Value::Null,
            events.into_iter().map(After::Event).collect(),
        ))
    }

    pub(super) fn session_rename(&self, params: Value) -> Result<Control, ResponseError> {
        let params: SessionRenameParams = decode_params(params)?;
        self.require_cap(caps::SESSIONS_TITLE, Some(&params.session))?;
        let title = params.title.trim();
        if title.is_empty() {
            return Err(ResponseError::new(
                error_code::INVALID_PARAMS,
                "title must not be empty",
            ));
        }
        let event = {
            let mut state = self.state.lock().unwrap();
            let Some(entry) = state.sessions.get_mut(&params.session) else {
                return Err(unknown_session(&params.session));
            };
            entry.meta.title = title.to_owned();
            entry.meta.updated_at_ms = now_ms();
            let meta = entry.meta.clone();
            session_event(
                &mut state,
                &params.session,
                AdapterEvent::SessionUpdated { meta },
            )
        };
        Ok(reply(
            Value::Null,
            event.into_iter().map(After::Event).collect(),
        ))
    }

    pub(super) fn session_delete(&self, params: Value) -> Result<Control, ResponseError> {
        let params: SessionDeleteParams = decode_params(params)?;
        self.require_cap(caps::SESSIONS_DELETE, Some(&params.session))?;
        let event = {
            let mut state = self.state.lock().unwrap();
            if !state.sessions.contains_key(&params.session) {
                return Err(unknown_session(&params.session));
            }
            remove_pending_for_session(&mut state, &params.session, None);
            state.paused.remove(&params.session);
            remove_session_locked(&mut state, &params.session)
        };
        Ok(reply(
            Value::Null,
            event.into_iter().map(After::Event).collect(),
        ))
    }
}

/// 历史里被引用到的 blob：用户附件与图片内容块。分叉要把这些字节一起搬走
fn referenced_blobs(events: &[AdapterEvent]) -> BTreeSet<&str> {
    let mut ids = BTreeSet::new();
    for event in events {
        match event {
            AdapterEvent::UserMessage { attachments, .. } => {
                ids.extend(attachments.iter().map(|blob| blob.id.as_str()));
            }
            AdapterEvent::ContentDelta {
                block: ContentBlock::Image { blob, .. },
                ..
            } => {
                ids.insert(blob.id.as_str());
            }
            _ => {}
        }
    }
    ids
}
