//! 会话表、事件序号与回放、pending 请求与取消标记

use std::collections::{BTreeMap, BTreeSet};
use std::sync::mpsc::Sender;
use std::time::{Duration, Instant};

use tui_model::{
    AdapterError, AdapterEvent, BlobRef, CapabilitySet, McpServerSpec, McpState, McpStatus,
    McpTransport, ModelSpec, ProviderSpec, RequestCancelReason, RequestId, Seq, SessionId,
    SessionMeta, SessionStatus, SkillSpec, TurnId,
};
use tui_protocol::{EventNotification, ReplayEvent};

use super::now_ms;

pub(super) struct State {
    pub(super) capabilities: CapabilitySet,
    pub(super) sessions: BTreeMap<SessionId, Session>,
    pub(super) replay: BTreeMap<SessionId, Vec<ReplayEvent>>,
    pub(super) seqs: BTreeMap<SessionId, u64>,
    /// 供应商目录；模型选择与模型编辑都从这里取
    pub(super) providers: Vec<ProviderSpec>,
    /// 注入面的进程级 MCP 集合：`mcp.apply` 整份替换它
    pub(super) mcp: Vec<McpServerSpec>,
    /// 技能目录：由 agent 自带的几项播种，注入会改它
    pub(super) skills: Vec<SkillSpec>,
    /// 已挂载的技能根
    pub(super) skill_roots: BTreeSet<String>,
    pub(super) next_session: u64,
    pub(super) next_turn: u64,
    pub(super) next_compaction: u64,
    pub(super) next_request: u64,
    pub(super) next_goal: u64,
    pub(super) pending: BTreeMap<RequestId, Pending>,
    pub(super) paused: BTreeSet<SessionId>,
    /// Cancelled turns kept per session so a deleted session drops its markers.
    pub(super) cancelled: BTreeMap<SessionId, BTreeSet<TurnId>>,
}

impl State {
    /// 所有供应商的模型摊平成一份目录；模型选择器仍按平铺列表展示
    pub(super) fn models(&self) -> Vec<ModelSpec> {
        self.providers
            .iter()
            .flat_map(|provider| provider.models.iter().cloned())
            .collect()
    }

    pub(super) fn model(&self, id: &str) -> Option<ModelSpec> {
        self.providers
            .iter()
            .flat_map(|provider| provider.models.iter())
            .find(|model| model.id == id)
            .cloned()
    }

    pub(super) fn provider_mut(&mut self, id: &str) -> Option<&mut ProviderSpec> {
        self.providers.iter_mut().find(|provider| provider.id == id)
    }

    /// agent 侧的 MCP 投影：进程级集合加上各会话带进来的，
    /// 同名时会话级覆盖进程级——它更具体
    pub(super) fn mcp_states(&self) -> Vec<McpState> {
        let mut rows: BTreeMap<String, McpState> = self
            .mcp
            .iter()
            .map(|server| (server.id.clone(), mcp_state(server)))
            .collect();
        for session in self.sessions.values() {
            for server in &session.mcp {
                rows.insert(server.id.clone(), mcp_state(server));
            }
        }
        rows.into_values().collect()
    }
}

/// 一条清单在 agent 侧的确定性结果：没启用就是 `disabled`，缺端点算连不上，
/// 其余都当连上并报两个工具（mock 不真的连）
fn mcp_state(server: &McpServerSpec) -> McpState {
    let endpoint_missing = match server.transport {
        McpTransport::Stdio => server
            .command
            .as_deref()
            .is_none_or(|command| command.trim().is_empty()),
        McpTransport::Http | McpTransport::Sse => server
            .url
            .as_deref()
            .is_none_or(|url| url.trim().is_empty()),
    };
    if !server.enabled {
        McpState {
            id: server.id.clone(),
            status: McpStatus::Disabled,
            title: None,
            tools: None,
            error: None,
        }
    } else if endpoint_missing {
        McpState {
            id: server.id.clone(),
            status: McpStatus::Failed,
            title: None,
            tools: None,
            error: Some("transport endpoint is missing".to_owned()),
        }
    } else {
        McpState {
            id: server.id.clone(),
            status: McpStatus::Connected,
            title: Some(server.id.clone()),
            tools: Some(2),
            error: None,
        }
    }
}

pub(super) struct Session {
    pub(super) meta: SessionMeta,
    pub(super) active_turn: Option<TurnId>,
    /// 已接受、等当前回合结束后才开新回合的排队项：回合 id 在接收时就分配
    pub(super) queued: Vec<(TurnId, String, Vec<BlobRef>, Vec<String>)>,
    /// 已收齐的 blob：脚本产出的 fixture 与用户上传共用，`blob.get` 只服务这里
    pub(super) blobs: BTreeMap<String, StoredBlob>,
    /// 未收齐的用户上传；超时无新块就丢
    pub(super) uploads: BTreeMap<String, Upload>,
    /// 建会话时带下来的会话级 MCP 集合
    pub(super) mcp: Vec<McpServerSpec>,
}

#[derive(Clone)]
pub(super) struct StoredBlob {
    pub(super) mime: String,
    pub(super) sha256: String,
    pub(super) bytes: Vec<u8>,
}

pub(super) struct Upload {
    pub(super) mime: String,
    pub(super) size: u64,
    pub(super) sha256: String,
    pub(super) bytes: Vec<u8>,
    pub(super) touched: Instant,
}

pub(super) const UPLOAD_TTL: Duration = Duration::from_secs(10 * 60);

impl Session {
    pub(super) fn store_blob(&mut self, blob: &BlobRef, bytes: Vec<u8>) {
        self.blobs.insert(
            blob.id.clone(),
            StoredBlob {
                mime: blob.mime.clone(),
                sha256: blob.sha256.to_lowercase(),
                bytes,
            },
        );
    }

    /// 引用的 blob 必须已收齐，且 mime、总长与 sha256 与声明一致
    pub(super) fn blob_matches(&self, blob: &BlobRef) -> bool {
        self.blobs.get(&blob.id).is_some_and(|stored| {
            stored.mime == blob.mime
                && stored.bytes.len() as u64 == blob.size
                && stored.sha256 == blob.sha256.to_lowercase()
        })
    }

    pub(super) fn prune_uploads(&mut self, now: Instant) {
        self.uploads
            .retain(|_, upload| now.duration_since(upload.touched) < UPLOAD_TTL);
    }
}

pub(super) struct Pending {
    pub(super) session: SessionId,
    pub(super) sender: Sender<Answer>,
}

/// 用户对挂起请求的两种动作：带答案，或直接放弃
pub(super) enum Answer {
    Value(serde_json::Value),
    Dismiss,
}

pub(super) fn session_event(
    state: &mut State,
    session: &SessionId,
    event: AdapterEvent,
) -> Option<EventNotification> {
    session_event_at(state, session, event, now_ms())
}

/// 带指定时刻的会话事件：脚本给出可复现的时间线时用
pub(super) fn session_event_at(
    state: &mut State,
    session: &SessionId,
    event: AdapterEvent,
    at_ms: u64,
) -> Option<EventNotification> {
    if !state.sessions.contains_key(session) {
        return None;
    }
    let seq = allocate_seq(state, session);
    let notification = EventNotification::session(seq, event.clone()).with_at_ms(Some(at_ms));
    record_event(state, session, seq, at_ms, event);
    Some(notification)
}

pub(super) fn allocate_seq(state: &mut State, session: &SessionId) -> Seq {
    let next = state.seqs.entry(session.clone()).or_insert(0);
    *next += 1;
    Seq(*next)
}

pub(super) fn record_event(
    state: &mut State,
    session: &SessionId,
    seq: Seq,
    at_ms: u64,
    event: AdapterEvent,
) {
    state
        .replay
        .entry(session.clone())
        .or_default()
        .push(ReplayEvent::new(seq, Some(at_ms), event));
}

pub(super) fn remove_session_locked(
    state: &mut State,
    session: &SessionId,
) -> Option<EventNotification> {
    let at_ms = now_ms();
    let seq = allocate_seq(state, session);
    let event = AdapterEvent::SessionRemoved {
        session: session.clone(),
    };
    let notification = EventNotification::session(seq, event.clone()).with_at_ms(Some(at_ms));
    record_event(state, session, seq, at_ms, event);
    state.sessions.remove(session);
    state.replay.remove(session);
    state.seqs.remove(session);
    state.cancelled.remove(session);
    Some(notification)
}

pub(super) fn set_status_locked(
    state: &mut State,
    session: &SessionId,
    status: SessionStatus,
) -> Option<EventNotification> {
    let meta = {
        let entry = state.sessions.get_mut(session)?;
        entry.meta.status = status;
        entry.meta.updated_at_ms = now_ms();
        entry.meta.clone()
    };
    session_event(state, session, AdapterEvent::SessionUpdated { meta })
}

pub(super) fn remove_pending_for_session(
    state: &mut State,
    session: &SessionId,
    cancel: Option<RequestCancelReason>,
) -> Vec<EventNotification> {
    let keys: Vec<RequestId> = state
        .pending
        .iter()
        .filter(|(_, pending)| &pending.session == session)
        .map(|(request, _)| request.clone())
        .collect();
    let mut events = Vec::new();
    for request in keys {
        if let Some(pending) = state.pending.remove(&request) {
            drop(pending.sender);
            if let Some(reason) = cancel
                && let Some(event) = session_event(
                    state,
                    session,
                    AdapterEvent::RequestCancelled {
                        session: session.clone(),
                        request,
                        reason,
                    },
                )
            {
                events.push(event);
            }
        }
    }
    events
}

pub(super) fn cancel_turn(state: &mut State, session: &SessionId, turn: &TurnId) {
    state
        .cancelled
        .entry(session.clone())
        .or_default()
        .insert(turn.clone());
}

pub(super) fn is_cancelled(state: &State, session: &SessionId, turn: &TurnId) -> bool {
    state
        .cancelled
        .get(session)
        .is_some_and(|turns| turns.contains(turn))
}

pub(super) fn fail_turn_locked(
    state: &mut State,
    session: &SessionId,
    turn: &TurnId,
    status: SessionStatus,
    error: AdapterError,
    clear_queue: bool,
) -> Vec<EventNotification> {
    let meta = {
        let Some(entry) = state.sessions.get_mut(session) else {
            return Vec::new();
        };
        if entry.active_turn.as_ref() != Some(turn) {
            return Vec::new();
        }
        entry.active_turn = None;
        if clear_queue {
            entry.queued.clear();
        }
        entry.meta.status = status;
        entry.meta.updated_at_ms = now_ms();
        entry.meta.clone()
    };

    let mut events = Vec::new();
    if let Some(event) = session_event(state, session, AdapterEvent::SessionUpdated { meta }) {
        events.push(event);
    }
    if let Some(event) = session_event(
        state,
        session,
        AdapterEvent::TurnFailed {
            session: session.clone(),
            turn: turn.clone(),
            error,
            ended_at_ms: Some(now_ms()),
        },
    ) {
        events.push(event);
    }
    events
}
