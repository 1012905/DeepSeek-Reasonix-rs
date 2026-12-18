//! 适配器协议的模型类型
//!
//! 字段形状与主仓库 `crates/model` 一致；只保留桥会收发的部分

use std::collections::BTreeMap;
use std::fmt;

use serde::{Deserialize, Serialize};
use serde_json::Value;

pub type TimestampMs = u64;

macro_rules! string_id {
    ($name:ident, $doc:literal) => {
        #[doc = $doc]
        #[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
        #[serde(transparent)]
        pub struct $name(String);

        impl $name {
            pub fn new(value: impl Into<String>) -> Self {
                Self(value.into())
            }

            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&self.0)
            }
        }
    };
}

string_id!(SessionId, "Stable identifier of an agent session.");
string_id!(TurnId, "Identifier of one model turn inside a session.");
string_id!(
    RequestId,
    "Identifier of a UI request raised by an adapter."
);

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Seq(pub u64);

impl Seq {
    pub fn next(self) -> Self {
        Self(self.0 + 1)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AdapterInfo {
    pub id: String,
    pub name: String,
    pub version: String,
}

/// 适配器发布的能力集：有序、可幂等覆盖
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct CapabilitySet {
    entries: std::collections::BTreeSet<String>,
}

impl CapabilitySet {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with(mut self, id: impl Into<String>) -> Self {
        self.entries.insert(id.into());
        self
    }

    pub fn insert(&mut self, id: impl Into<String>) {
        self.entries.insert(id.into());
    }

    pub fn contains(&self, id: &str) -> bool {
        self.entries.contains(id)
    }

    pub fn ids(&self) -> impl Iterator<Item = &str> {
        self.entries.iter().map(String::as_str)
    }

    /// 去掉画像禁用的能力位；disable 是前缀，`models` 命中 `models.*`
    pub fn without(mut self, disabled: &std::collections::BTreeSet<String>) -> Self {
        self.entries.retain(|id| !is_disabled(disabled, id));
        self
    }
}

/// 能力是否被 disable 前缀命中：同 id 或以 `prefix.` 开头
pub fn is_disabled(disabled: &std::collections::BTreeSet<String>, id: &str) -> bool {
    disabled.iter().any(|prefix| {
        id == prefix
            || id
                .strip_prefix(prefix.as_str())
                .is_some_and(|rest| rest.starts_with('.'))
    })
}

/// 适配器与前端共用的能力标识
pub mod caps {
    pub const CHAT_STREAM: &str = "chat.stream";
    pub const CHAT_REASONING: &str = "chat.reasoning";
    pub const CHAT_TOOLS: &str = "chat.tools";
    pub const CHAT_DIFF: &str = "chat.diff";
    pub const CHAT_IMAGES: &str = "chat.images";
    pub const PROMPT_SEND: &str = "prompt.send";
    pub const PROMPT_DELIVERY: &str = "prompt.delivery";
    pub const PROMPT_ATTACHMENTS: &str = "prompt.attachments";
    pub const TASKS_TODOS: &str = "tasks.todos";
    pub const SESSIONS_CREATE: &str = "sessions.create";
    pub const SESSIONS_LIST: &str = "sessions.list";
    pub const SESSIONS_PARK: &str = "sessions.park";
    pub const SESSIONS_SWITCH_RUNNING: &str = "sessions.switch_running";
    pub const SESSIONS_REPLAY: &str = "sessions.replay";
    pub const SESSIONS_INTERRUPT: &str = "sessions.interrupt";
    pub const SESSIONS_INTERRUPT_KEEP_QUEUE: &str = "sessions.interrupt_keep_queue";
    pub const SESSIONS_DELETE: &str = "sessions.delete";
    pub const SESSIONS_TITLE: &str = "sessions.title";
    pub const INTERACTION_APPROVALS: &str = "interaction.approvals";
    pub const INTERACTION_QUESTIONS: &str = "interaction.questions";
    pub const INTERACTION_SUSPEND: &str = "interaction.suspend";
    pub const MODELS_LIST: &str = "models.list";
    pub const MODELS_SWITCH: &str = "models.switch";
    pub const MODELS_EFFORT: &str = "models.effort";
    pub const AGENTS_LIST: &str = "agents.list";
    pub const AGENTS_SWITCH: &str = "agents.switch";
    pub const COMMANDS_INVOKE: &str = "commands.invoke";
    pub const COMMANDS_LIST: &str = "commands.list";
    pub const STATUS_FIELDS: &str = "status.fields";
    pub const STATUS_COST: &str = "status.cost";
    pub const CONTEXT_INJECT: &str = "context.inject";
    pub const EVENTS_TIMESTAMP: &str = "events.timestamp";
    pub const MCP_SESSION: &str = "mcp.session";
}

/// MCP 传输方式；ACP 侧按 agent 声明的 `mcpCapabilities` 收窄
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum McpTransport {
    Stdio,
    Http,
    Sse,
}

/// 会话级 MCP 集合的一条。ACP 只有"连不连"这一维度，没有登而不连的开关
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct McpServerSpec {
    pub id: String,
    pub transport: McpTransport,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub headers: BTreeMap<String, String>,
    /// 缺省为启用；`false` 的那条不下发——ACP 没有"登记但不连接"
    #[serde(default = "enabled_by_default")]
    pub enabled: bool,
}

const fn enabled_by_default() -> bool {
    true
}

/// agent 自报的 MCP 传输能力；stdio 按规范必须支持，所以只有 http/sse 需要探测
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct McpSupport {
    pub http: bool,
    pub sse: bool,
}

impl McpSupport {
    pub fn supports(self, transport: McpTransport) -> bool {
        match transport {
            // 规范要求所有 agent 支持 stdio
            McpTransport::Stdio => true,
            McpTransport::Http => self.http,
            McpTransport::Sse => self.sse,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionStatus {
    Idle,
    Working,
    Waiting,
    Error,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionMeta {
    pub id: SessionId,
    pub title: String,
    pub cwd: Option<String>,
    pub status: SessionStatus,
    pub updated_at_ms: TimestampMs,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Usage {
    pub input_tokens: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_hit_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_miss_tokens: Option<u64>,
    pub output_tokens: u64,
    pub cost_usd: Option<f64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PromptDelivery {
    Steer,
    FollowUp,
    Interrupt,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    Auth,
    RateLimit,
    ContextOverflow,
    Cancelled,
    ToolFailed,
    Protocol,
    Internal,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AdapterError {
    pub code: ErrorCode,
    pub message: String,
    pub retryable: bool,
    pub session: Option<SessionId>,
    pub turn: Option<TurnId>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RequestKind {
    Approval,
    Question,
    PlanReview,
    Select,
    Confirm,
    Form,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UiOption {
    pub id: String,
    pub label: String,
    pub description: Option<String>,
    pub destructive: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UiFieldKind {
    Text,
    Multiline,
    Bool,
    Select,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UiField {
    pub id: String,
    pub label: String,
    pub kind: UiFieldKind,
    pub required: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<Value>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<UiOption>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub placeholder: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_len: Option<u32>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub multiple: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub custom: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

fn is_false(value: &bool) -> bool {
    !*value
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UiRequest {
    pub id: RequestId,
    pub kind: RequestKind,
    pub title: String,
    pub body: String,
    pub options: Vec<UiOption>,
    pub custom: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fields: Vec<UiField>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at_ms: Option<TimestampMs>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RequestCancelReason {
    Dismissed,
    Superseded,
    Timeout,
    SessionStopped,
    AdapterShutdown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiffStatus {
    Added,
    Deleted,
    Modified,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BlobRef {
    pub id: String,
    pub mime: String,
    pub size: u64,
    /// Lowercase SHA-256 of the blob bytes; the app verifies it while reassembling chunks
    pub sha256: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ContentBlock {
    Text {
        text: String,
    },
    Thinking {
        segment: String,
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        elapsed_ms: Option<u64>,
    },
    ToolCall {
        call_id: String,
        name: String,
        arguments: String,
        /// 参数里的展示字段；前端优先显示该字段的值，缺省展示原始参数
        #[serde(default, skip_serializing_if = "Option::is_none")]
        key_field: Option<String>,
    },
    ToolResult {
        call_id: String,
        output: String,
        is_error: bool,
    },
    Image {
        blob: BlobRef,
        /// 产出该图的工具调用；缺省表示独立图片
        #[serde(default, skip_serializing_if = "Option::is_none")]
        call_id: Option<String>,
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
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TodoStatus {
    Pending,
    InProgress,
    Completed,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TodoItem {
    pub id: String,
    pub content: String,
    pub status: TodoStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_form: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StatusTone {
    Dim,
    Normal,
    Accent,
    Success,
    Warning,
    Error,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StatusField {
    pub id: String,
    pub label: String,
    pub value: String,
    pub tone: StatusTone,
    pub priority: u8,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ModelSpec {
    pub id: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default)]
    pub is_default: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub efforts: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AgentSpec {
    pub id: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default)]
    pub is_default: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CommandSpec {
    pub name: String,
    pub description: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub args_hint: Option<String>,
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
    /// 前端进入挂起态：全屏加载圈与适配器文案，输入全部屏蔽
    Suspend {
        id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        title: Option<String>,
        text: String,
    },
    /// 解除挂起：只认 id 匹配的那一次
    Resume {
        id: String,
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
        ended_at_ms: Option<TimestampMs>,
    },
    TurnFailed {
        session: SessionId,
        turn: TurnId,
        error: AdapterError,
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
    Todos {
        session: SessionId,
        todos: Vec<TodoItem>,
    },
    StatusFields {
        session: SessionId,
        fields: Vec<StatusField>,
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

/// 一条适配器到前端的事件通知；会话事件带每会话 `seq`，全局事件不带
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EventNotification {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seq: Option<Seq>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at_ms: Option<TimestampMs>,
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

    pub fn with_at_ms(mut self, at_ms: Option<TimestampMs>) -> Self {
        self.at_ms = at_ms;
        self
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReplayEvent {
    pub seq: Seq,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at_ms: Option<TimestampMs>,
    pub event: AdapterEvent,
}

impl ReplayEvent {
    pub fn new(seq: Seq, at_ms: Option<TimestampMs>, event: AdapterEvent) -> Self {
        Self { seq, at_ms, event }
    }
}
