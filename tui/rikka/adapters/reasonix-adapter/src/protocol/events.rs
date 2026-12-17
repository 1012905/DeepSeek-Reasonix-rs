use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use super::status::{CompactionState, GoalState, StatusField, SubagentState, TodoItem};
use super::types::{
    AdapterInfo, BlobRef, CapabilitySet, PromptDelivery, RequestId, Seq, SessionId, SessionMeta,
    TurnId,
};
use super::ui::{RequestCancelReason, UiRequest};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Usage {
    pub input_tokens: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_hit_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_miss_tokens: Option<u64>,
    pub output_tokens: u64,
    pub cost_usd: Option<f64>,
}

/// 会话 token 的统计口径；`reported` 才带 `usage`
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UsageMode {
    Reported,
    Accumulate,
    Estimate,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiffStatus {
    Added,
    Deleted,
    Modified,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ContentBlock {
    Text {
        text: String,
    },
    Thinking {
        /// 推理段标识：同一段的 delta 与收尾帧共用
        segment: String,
        /// `elapsed_ms` 缺省时是本段增量；携带时是本段完整文本（可为空）
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        elapsed_ms: Option<u64>,
    },
    ToolCall {
        call_id: String,
        name: String,
        arguments: String,
        /// 参数里的展示字段；缺省展示原始参数
        #[serde(default, skip_serializing_if = "Option::is_none")]
        key_field: Option<String>,
    },
    ToolResult {
        call_id: String,
        output: String,
        is_error: bool,
    },
    Diff {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        call_id: Option<String>,
        path: String,
        patch: String,
        status: DiffStatus,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        additions: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        deletions: Option<u32>,
    },
    Image {
        blob: BlobRef,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        call_id: Option<String>,
    },
    FileRef {
        path: String,
    },
    FileContent {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        call_id: Option<String>,
        path: String,
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        start_line: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        truncated: Option<bool>,
    },
    Notice {
        code: String,
        params: BTreeMap<String, String>,
    },
    /// 注入给模型的上下文文本；只有轨迹屏画它
    Context {
        #[serde(default)]
        source: String,
        text: String,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum AdapterEvent {
    Initialized {
        adapter: AdapterInfo,
        capabilities: CapabilitySet,
    },
    CapabilitiesChanged {
        capabilities: CapabilitySet,
    },
    /// 前端进入挂起态：全屏加载圈与文案，输入全部屏蔽；`id` 与 `Resume` 配对
    Suspend {
        id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        title: Option<String>,
        text: String,
    },
    /// 解除当前挂起；只认 id 匹配的那一次
    Resume {
        id: String,
    },
    /// 请求前端退出：模态确认，确认后走正常退出路径
    ExitRequest {
        id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        title: Option<String>,
        text: String,
    },
    SessionCreated {
        meta: SessionMeta,
    },
    SessionUpdated {
        meta: SessionMeta,
    },
    SessionRemoved {
        session: SessionId,
    },
    /// 会话已回退：`at` 是第一条被删除的回合
    SessionRewound {
        session: SessionId,
        at: TurnId,
    },
    /// 会话级系统提示词；空文本表示清空
    SystemPrompt {
        session: SessionId,
        text: String,
    },
    TurnStarted {
        session: SessionId,
        turn: TurnId,
    },
    UserMessage {
        session: SessionId,
        turn: TurnId,
        text: String,
        delivery: PromptDelivery,
        /// 原样回显用户附件引用；缺省为空
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        attachments: Vec<BlobRef>,
    },
    ContentDelta {
        session: SessionId,
        turn: TurnId,
        seq: Seq,
        block: ContentBlock,
    },
    TurnCompleted {
        session: SessionId,
        turn: TurnId,
        usage: Option<Usage>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        ended_at_ms: Option<u64>,
    },
    TurnFailed {
        session: SessionId,
        turn: TurnId,
        error: crate::error::AdapterError,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        ended_at_ms: Option<u64>,
    },
    Request {
        session: SessionId,
        request: UiRequest,
    },
    RequestCancelled {
        session: SessionId,
        request: RequestId,
        reason: RequestCancelReason,
    },
    RequestResolved {
        session: SessionId,
        request: RequestId,
        value: serde_json::Value,
    },
    Compaction {
        session: SessionId,
        compaction: CompactionState,
    },
    Todos {
        session: SessionId,
        todos: Vec<TodoItem>,
    },
    Subagents {
        session: SessionId,
        subagents: Vec<SubagentState>,
    },
    StatusFields {
        session: SessionId,
        fields: Vec<StatusField>,
    },
    /// 会话 token 的统计口径；`reported` 下 `usage` 是会话累计总量
    StatusUsage {
        session: SessionId,
        mode: UsageMode,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        usage: Option<Usage>,
    },
    /// 会话目标整份快照；`goal` 为 `None` 即清除
    Goal {
        session: SessionId,
        goal: Option<GoalState>,
    },
    Notice {
        session: Option<SessionId>,
        code: String,
        params: BTreeMap<String, String>,
    },
    Error {
        error: crate::error::AdapterError,
    },
    Exited {
        code: Option<i32>,
    },
}

impl AdapterEvent {
    /// Session-scoped events carry a per-session `seq`; global events do not.
    pub fn session_id(&self) -> Option<&SessionId> {
        match self {
            Self::Initialized { .. }
            | Self::CapabilitiesChanged { .. }
            | Self::Suspend { .. }
            | Self::Resume { .. }
            | Self::ExitRequest { .. }
            | Self::Exited { .. } => None,
            Self::SessionCreated { meta } | Self::SessionUpdated { meta } => Some(&meta.id),
            Self::SessionRemoved { session }
            | Self::SessionRewound { session, .. }
            | Self::SystemPrompt { session, .. }
            | Self::TurnStarted { session, .. }
            | Self::UserMessage { session, .. }
            | Self::ContentDelta { session, .. }
            | Self::TurnCompleted { session, .. }
            | Self::TurnFailed { session, .. }
            | Self::Request { session, .. }
            | Self::RequestCancelled { session, .. }
            | Self::RequestResolved { session, .. }
            | Self::Compaction { session, .. }
            | Self::Todos { session, .. }
            | Self::Subagents { session, .. }
            | Self::StatusFields { session, .. }
            | Self::StatusUsage { session, .. }
            | Self::Goal { session, .. } => Some(session),
            Self::Notice { session, .. } => session.as_ref(),
            Self::Error { error } => error.session.as_ref(),
        }
    }
}

/// One adapter-to-shell event notification.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EventNotification {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seq: Option<Seq>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at_ms: Option<u64>,
    pub event: AdapterEvent,
}

impl EventNotification {
    pub fn session(seq: Seq, event: AdapterEvent) -> Self {
        Self {
            seq: Some(seq),
            at_ms: None,
            event,
        }
    }

    pub fn global(event: AdapterEvent) -> Self {
        Self {
            seq: None,
            at_ms: None,
            event,
        }
    }

    pub fn with_at_ms(mut self, at_ms: Option<u64>) -> Self {
        self.at_ms = at_ms;
        self
    }

    pub fn validate(&self) -> Result<(), String> {
        match (self.event.session_id(), self.seq) {
            (Some(_), Some(_)) => Ok(()),
            (None, None) => Ok(()),
            (Some(_), None) => Err("session event requires seq".into()),
            (None, Some(_)) => Err("global event must not carry seq".into()),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReplayEvent {
    pub seq: Seq,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at_ms: Option<u64>,
    pub event: AdapterEvent,
}

impl ReplayEvent {
    pub fn new(seq: Seq, at_ms: Option<u64>, event: AdapterEvent) -> Self {
        Self { seq, at_ms, event }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AttachHistory {
    pub session: SessionMeta,
    pub events: Vec<ReplayEvent>,
    pub next_cursor: Option<String>,
}
