//! 适配器事件、事件信封与回放条目

use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::capability::{CapabilitySet, caps};
use crate::command::PromptDelivery;
use crate::content::{BlobRef, ContentBlock};
use crate::error::AdapterError;
use crate::goal::GoalState;
use crate::ids::{RequestId, Seq, SessionId, TimestampMs, TurnId};
use crate::session::{SessionMeta, Usage};
use crate::status::{CompactionState, StatusField, SubagentState, TodoItem};
use crate::ui::UiRequest;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct AdapterInfo {
    pub id: String,
    pub name: String,
    pub version: String,
}

/// 会话 token 的统计口径。适配器发 `status_usage` 时选一种，前端不再猜。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum UsageMode {
    /// 适配器直接给会话累计总量；`status_usage.usage` 必填
    Reported,
    /// 前端累加每回合的 `turn_completed.usage`
    Accumulate,
    /// 前端按正文估算，不依赖适配器给的 token 数据
    Estimate,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum AdapterEvent {
    Initialized {
        adapter: AdapterInfo,
        capabilities: CapabilitySet,
    },
    CapabilitiesChanged {
        capabilities: CapabilitySet,
    },
    /// 前端进入挂起态：全屏加载圈与适配器文案，输入全部屏蔽。`id` 与 `resume`
    /// 配对；同 id 重发只更新文案，新 id 替换当前挂起
    Suspend {
        id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        title: Option<String>,
        text: String,
    },
    /// 解除当前挂起或退出请求；只认 id 匹配的那一次
    Resume {
        id: String,
    },
    /// 请求前端退出：模态确认，确认后走正常退出路径；`id` 与 `resume`
    /// 配对，条件消失后可用匹配的 `resume` 撤回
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
    /// 会话已回退：`at` 是第一条被删除的回合。适配器删除历史后再发这条，前端据
    /// 它截断投影；事件是唯一权威，应答不改历史
    SessionRewound {
        session: SessionId,
        at: TurnId,
    },
    /// 会话级系统提示词。允许重发，后到的覆盖先到的，空文本表示清空；不进回合条目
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
        /// 随这条用户消息上行的附件；适配器原样回显引用，不重传字节
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        attachments: Vec<BlobRef>,
        /// 技能触发回显的技能名；`@skill:<name>` 展示用，`text` 只留任务正文
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        skills: Vec<String>,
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
        /// 适配器记录的结束时刻。缺省即没提供，回合落款不显示时间
        #[serde(default, skip_serializing_if = "Option::is_none")]
        ended_at_ms: Option<TimestampMs>,
    },
    TurnFailed {
        session: SessionId,
        turn: TurnId,
        error: AdapterError,
        /// 同 `TurnCompleted::ended_at_ms`
        #[serde(default, skip_serializing_if = "Option::is_none")]
        ended_at_ms: Option<TimestampMs>,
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
        value: Value,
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
    /// 会话 token 的统计口径。`reported` 模式下 `usage` 是会话累计总量；
    /// 其余模式不带 `usage`，前端按对应规则自己算
    StatusUsage {
        session: SessionId,
        mode: UsageMode,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        usage: Option<Usage>,
    },
    /// 会话目标整份快照；`goal` 为空即清除。前端不数轮次、不判完成，只显示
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
        error: AdapterError,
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

    /// 把事件改挂到另一个会话。适配器复制历史（分叉、回溯）时用：事件内容不变，
    /// 只换会话标识；`SessionRemoved` 与全局事件不参与复制，原样返回
    pub fn rebind(self, session: &SessionId) -> Self {
        let bind = session.clone();
        match self {
            Self::Initialized {
                adapter,
                capabilities,
            } => Self::Initialized {
                adapter,
                capabilities,
            },
            Self::CapabilitiesChanged { capabilities } => {
                Self::CapabilitiesChanged { capabilities }
            }
            Self::Suspend { id, title, text } => Self::Suspend { id, title, text },
            Self::Resume { id } => Self::Resume { id },
            Self::ExitRequest { id, title, text } => Self::ExitRequest { id, title, text },
            Self::Exited { code } => Self::Exited { code },
            Self::SessionCreated { mut meta } => {
                meta.id = bind;
                Self::SessionCreated { meta }
            }
            Self::SessionUpdated { mut meta } => {
                meta.id = bind;
                Self::SessionUpdated { meta }
            }
            Self::SessionRemoved { .. } => Self::SessionRemoved { session: bind },
            Self::SessionRewound { at, .. } => Self::SessionRewound { session: bind, at },
            Self::SystemPrompt { text, .. } => Self::SystemPrompt {
                session: bind,
                text,
            },
            Self::TurnStarted { turn, .. } => Self::TurnStarted {
                session: bind,
                turn,
            },
            Self::UserMessage {
                turn,
                text,
                delivery,
                attachments,
                skills,
                ..
            } => Self::UserMessage {
                session: bind,
                turn,
                text,
                delivery,
                attachments,
                skills,
            },
            Self::ContentDelta {
                turn, seq, block, ..
            } => Self::ContentDelta {
                session: bind,
                turn,
                seq,
                block,
            },
            Self::TurnCompleted {
                turn,
                usage,
                ended_at_ms,
                ..
            } => Self::TurnCompleted {
                session: bind,
                turn,
                usage,
                ended_at_ms,
            },
            Self::TurnFailed {
                turn,
                error,
                ended_at_ms,
                ..
            } => Self::TurnFailed {
                session: bind,
                turn,
                error,
                ended_at_ms,
            },
            Self::Request { request, .. } => Self::Request {
                session: bind,
                request,
            },
            Self::RequestCancelled {
                request, reason, ..
            } => Self::RequestCancelled {
                session: bind,
                request,
                reason,
            },
            Self::RequestResolved { request, value, .. } => Self::RequestResolved {
                session: bind,
                request,
                value,
            },
            Self::Compaction { compaction, .. } => Self::Compaction {
                session: bind,
                compaction,
            },
            Self::Todos { todos, .. } => Self::Todos {
                session: bind,
                todos,
            },
            Self::Subagents { subagents, .. } => Self::Subagents {
                session: bind,
                subagents,
            },
            Self::StatusFields { fields, .. } => Self::StatusFields {
                session: bind,
                fields,
            },
            Self::StatusUsage { mode, usage, .. } => Self::StatusUsage {
                session: bind,
                mode,
                usage,
            },
            Self::Goal { goal, .. } => Self::Goal {
                session: bind,
                goal,
            },
            Self::Notice {
                session: Some(_),
                code,
                params,
            } => Self::Notice {
                session: Some(bind),
                code,
                params,
            },
            Self::Notice {
                session: None,
                code,
                params,
            } => Self::Notice {
                session: None,
                code,
                params,
            },
            Self::Error { mut error } => {
                error.session = Some(bind);
                Self::Error { error }
            }
        }
    }

    /// 这条事件只有在适配器声明了对应能力时才能发送。前端对未声明就发来的
    /// 事件按严格帧处理：记录诊断并丢弃
    pub fn required_capability(&self) -> Option<&'static str> {
        match self {
            Self::Suspend { .. } | Self::Resume { .. } => Some(caps::INTERACTION_SUSPEND),
            Self::ExitRequest { .. } => Some(caps::INTERACTION_EXIT),
            Self::SessionRewound { .. } => Some(caps::SESSIONS_REWIND),
            Self::SystemPrompt { .. } => Some(caps::CONTEXT_INJECT),
            Self::Goal { .. } => Some(caps::GOAL_STATE),
            Self::StatusUsage { .. } => Some(caps::STATUS_USAGE),
            Self::ContentDelta {
                block: ContentBlock::Context { .. },
                ..
            } => Some(caps::CONTEXT_INJECT),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum RequestCancelReason {
    /// The user dismissed the request without answering.
    Dismissed,
    /// A newer request replaced this one.
    Superseded,
    /// The adapter's expiry timer fired.
    Timeout,
    /// The session was stopped.
    SessionStopped,
    /// The adapter process is shutting down.
    AdapterShutdown,
}

/// One adapter-to-shell event notification. Session events carry a per-session
/// `seq`; global events omit it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct EventNotification {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seq: Option<Seq>,
    /// 适配器发出该事件的墙钟时刻；缺省即没提供
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at_ms: Option<TimestampMs>,
    pub event: AdapterEvent,
}

impl EventNotification {
    pub fn new(seq: Option<Seq>, event: AdapterEvent) -> Self {
        Self {
            seq,
            at_ms: None,
            event,
        }
    }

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

    /// 带上投递时刻；信封构造器保持无时刻的默认形态
    pub fn with_at_ms(mut self, at_ms: Option<TimestampMs>) -> Self {
        self.at_ms = at_ms;
        self
    }

    pub fn validate(&self) -> Result<(), String> {
        match (self.event.session_id(), self.seq) {
            (Some(_), Some(_)) => Ok(()),
            (None, None) => Ok(()),
            (Some(_), None) => Err("session event requires seq".to_owned()),
            (None, Some(_)) => Err("global event must not carry seq".to_owned()),
        }
    }
}

/// One sequenced event inside an attach history page.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ReplayEvent {
    pub seq: Seq,
    /// 回放条目的时刻；适配器给不出就缺省，按无时长处理
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at_ms: Option<TimestampMs>,
    pub event: AdapterEvent,
}

impl ReplayEvent {
    pub fn new(seq: Seq, at_ms: Option<TimestampMs>, event: AdapterEvent) -> Self {
        Self { seq, at_ms, event }
    }
}
