//! 宿主接口的请求、应答、效果、事件与失败码

use std::fmt;
use std::path::PathBuf;

use serde::Serialize;
use serde_json::Value;
use tui_model::{
    AgentSpec, BlobRef, ErrorCode, ModelSpec, PermissionMode, PromptDelivery, RequestId,
    RequestKind, SessionId, SessionMeta, TimestampMs, TurnId, UiField, UiOption, Usage,
};

use crate::read::{LastOutcome, SessionState};
use crate::view::{ContextTree, ItemContent, ItemKinds, Truncate, TurnRange};

/// 谁在调用编排核心
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Caller {
    User,
    Session(SessionId),
}

impl Caller {
    pub fn session(&self) -> Option<&SessionId> {
        match self {
            Self::User => None,
            Self::Session(session) => Some(session),
        }
    }
}

/// 调用方要看的会话范围
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Scope {
    /// 调用者直接派遣的子代理
    Children,
    /// 本进程启动后观察到 `session_created` 的会话
    #[default]
    Frontend,
    /// 启动时的历史加上 `frontend`
    All,
}

/// 上下文树里的条目 id：`<turn>:<index>`，嵌套子条目追加 `.<n>`
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(transparent)]
pub struct ItemId(String);

impl ItemId {
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for ItemId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

macro_rules! ordinal_id {
    ($name:ident, $doc:literal) => {
        #[doc = $doc]
        #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
        #[serde(transparent)]
        pub struct $name(u64);

        impl $name {
            pub fn new(value: u64) -> Self {
                Self(value)
            }

            pub fn get(self) -> u64 {
                self.0
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, "{}", self.0)
            }
        }
    };
}

ordinal_id!(SpawnId, "一次派遣的标识，由核心按递增序号分配");
ordinal_id!(WatchId, "一条监听注册的标识，由核心按递增序号分配");

/// 发提示词的投递方式
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SendMode {
    /// 运行或等待中走 `follow_up`，空闲走 `steer`
    Auto,
    /// 排在当前回合之后
    Queue,
    /// 插进当前回合，空闲时等同开新回合
    Steer,
    /// 打断当前回合并立刻从这句话开新回合，排队保留
    Restart,
}

/// 回应或放弃一个待处理请求
#[derive(Debug, Clone, PartialEq)]
pub enum RespondAction {
    Answer(Value),
    Dismiss,
}

/// `read` 的取法：单条或按顺序的 id 区间
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ItemRef {
    One(ItemId),
    Range { from: ItemId, to: ItemId },
}

#[derive(Debug, Clone, PartialEq)]
pub enum OrchRequest {
    List {
        scope: Scope,
    },
    Get {
        session: SessionId,
    },
    View {
        session: SessionId,
        range: TurnRange,
        kinds: ItemKinds,
        truncate: Truncate,
    },
    Read {
        session: SessionId,
        items: ItemRef,
        truncate: Truncate,
    },
    Send {
        session: SessionId,
        text: String,
        mode: SendMode,
        attachments: Vec<BlobRef>,
    },
    Respond {
        session: SessionId,
        request: RequestId,
        action: RespondAction,
    },
    Interrupt {
        session: SessionId,
        keep_queue: bool,
        with_children: bool,
    },
    Spawn(SpawnSpec),
    Watch(WatchSpec),
    Unwatch {
        id: WatchId,
    },
    Catalog {
        session: Option<SessionId>,
        repo: Option<PathBuf>,
    },
}

/// 派遣规格；父节点固定是调用者会话
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpawnSpec {
    pub prompt: String,
    /// 只用于 `target` 路径的 `session.create`；`inherit` 路径没有标题参数
    pub title: Option<String>,
    /// 与 `inherit` 互斥
    pub target: Option<SpawnTarget>,
    /// 从某个会话的某个回合分叉；需要 `sessions.fork` 与 `sessions.park`
    pub inherit: Option<InheritSpec>,
    pub model: Option<String>,
    pub agent: Option<String>,
    pub effort: Option<String>,
    pub permission: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SpawnTarget {
    Directory { cwd: PathBuf },
    Worktree(WorktreeSpec),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorktreeSpec {
    /// 缺省沿用调用者的仓库
    pub repo: Option<PathBuf>,
    pub branch: String,
    pub mode: WorktreeMode,
    /// 新分支的起点；缺省 HEAD
    pub base: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorktreeMode {
    New,
    Existing,
}

/// 继承到 `at` 回合为止的前缀
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InheritSpec {
    pub session: SessionId,
    pub at: TurnId,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WatchSpec {
    pub target: WatchTarget,
    /// 空即关键事件全集
    pub events: Vec<WatchEvent>,
    pub mode: WatchMode,
    /// `None` 不限；`Some(n)` 命中 n 次后注销；`Some(0)` 等价注销同目标的手动注册
    pub count: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum WatchTarget {
    Session(SessionId),
    Children,
    Visible,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum WatchEvent {
    TurnCompleted,
    TurnFailed,
    RequestPending,
    RequestResolved,
    SessionRemoved,
}

impl WatchEvent {
    pub const ALL: [Self; 5] = [
        Self::TurnCompleted,
        Self::TurnFailed,
        Self::RequestPending,
        Self::RequestResolved,
        Self::SessionRemoved,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::TurnCompleted => "turn_completed",
            Self::TurnFailed => "turn_failed",
            Self::RequestPending => "request_pending",
            Self::RequestResolved => "request_resolved",
            Self::SessionRemoved => "session_removed",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum WatchMode {
    Async,
    /// 一次性，命中即产生 `watch_resolved`
    Blocking,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum OrchResponse {
    /// 只读操作没有附带动作
    Acknowledged,
    /// 效果已下发，最终结果等 `on_effect_result`
    Accepted,
    Sessions(Vec<SessionRow>),
    Session(Box<SessionDetail>),
    View(ContextTree),
    Items(Vec<ItemContent>),
    Sent {
        session: SessionId,
        turn: TurnId,
    },
    Responded,
    Interrupted,
    Spawned {
        spawn: SpawnId,
    },
    Watching {
        watch: WatchId,
    },
    Unwatched,
    Catalog(Catalog),
}

/// `list` 的一行，也是 `get` 的基础
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SessionRow {
    pub session: SessionId,
    pub title: String,
    pub cwd: Option<String>,
    pub state: SessionState,
    pub last_outcome: Option<LastOutcome>,
    pub model: Option<String>,
    pub agent: Option<String>,
    pub effort: Option<String>,
    pub permission: Option<String>,
    pub parent: Option<SessionId>,
    pub children: usize,
    pub queued: usize,
    pub watchers: usize,
    pub updated_at_ms: TimestampMs,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SessionDetail {
    pub row: SessionRow,
    pub child_sessions: Vec<SessionId>,
    pub pending: Vec<PendingSummary>,
    pub queued: Vec<crate::QueuedFact>,
    pub watches: Vec<WatchRegistration>,
}

/// 待处理请求的摘要：不带正文，选项与字段描述足以决定怎么回应
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PendingSummary {
    pub request: RequestId,
    pub kind: RequestKind,
    pub title: String,
    pub options: Vec<UiOption>,
    pub fields: Vec<UiField>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct WatchRegistration {
    pub watch: WatchId,
    pub watcher: Caller,
    pub target: WatchTarget,
    pub events: Vec<WatchEvent>,
    pub mode: WatchMode,
    pub remaining: Option<u32>,
    pub auto: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Catalog {
    pub models: Vec<ModelSpec>,
    pub agents: Vec<AgentSpec>,
    pub permissions: Vec<PermissionMode>,
    /// 给出仓库目录时附带的分支目录
    pub branches: Option<BranchCatalog>,
}

/// 分支目录：当前分支、本地与远程引用、worktree 列表
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct BranchCatalog {
    pub current: Option<String>,
    pub local: Vec<String>,
    pub remote: Vec<RemoteBranch>,
    pub worktrees: Vec<WorktreeInfo>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RemoteBranch {
    pub remote: String,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct WorktreeInfo {
    pub path: PathBuf,
    /// 检出的本地分支短名；detached 或未出生时为空
    pub branch: Option<String>,
    /// 主 checkout
    pub main: bool,
}

/// 写动作下发给 app 的效果；执行结果走 [`EffectOutcome`]
#[derive(Debug, Clone, PartialEq)]
pub enum OrchEffect {
    Prompt {
        session: SessionId,
        text: String,
        delivery: PromptDelivery,
        attachments: Vec<BlobRef>,
    },
    Interrupt {
        session: SessionId,
        keep_queue: bool,
    },
    /// `value = None` 是放弃
    Respond {
        session: SessionId,
        request: RequestId,
        value: Option<Value>,
    },
    CreateSession {
        spawn: SpawnId,
        cwd: PathBuf,
        title: Option<String>,
        model: Option<String>,
        agent: Option<String>,
        effort: Option<String>,
    },
    ForkSession {
        spawn: SpawnId,
        source: SessionId,
        at: TurnId,
    },
    SetModel {
        spawn: SpawnId,
        session: SessionId,
        model: String,
    },
    SetAgent {
        spawn: SpawnId,
        session: SessionId,
        agent: String,
    },
    SetEffort {
        spawn: SpawnId,
        session: SessionId,
        effort: String,
    },
    SetPermission {
        spawn: SpawnId,
        session: SessionId,
        mode: String,
    },
    /// 补历史，供 `view` 或 fork 前的载入使用
    LoadSession {
        session: SessionId,
    },
    Worktree {
        spawn: SpawnId,
        spec: WorktreeSpec,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub enum EffectOutcome {
    Done,
    PromptAccepted { turn: TurnId },
    SessionCreated { meta: SessionMeta },
    SessionForked { meta: SessionMeta },
    WorktreeReady { cwd: PathBuf },
    Failed { failure: OrchFailure },
}

#[derive(Debug, Clone, PartialEq)]
pub enum OrchEvent {
    SpawnProgress {
        spawn: SpawnId,
        stage: SpawnStage,
        session: Option<SessionId>,
    },
    Spawned {
        spawn: SpawnId,
        session: SessionId,
        parent: SessionId,
    },
    SpawnFailed {
        spawn: SpawnId,
        failure: OrchFailure,
        session: Option<SessionId>,
    },
    StateChanged {
        session: SessionId,
        state: SessionState,
        last_outcome: Option<LastOutcome>,
    },
    TurnCompleted {
        session: SessionId,
        turn: TurnId,
        usage: Option<Usage>,
    },
    TurnFailed {
        session: SessionId,
        turn: TurnId,
        error: ErrorCode,
        cancelled: bool,
    },
    RequestPending {
        session: SessionId,
        request: RequestId,
        kind: RequestKind,
        title: String,
    },
    RequestResolved {
        session: SessionId,
        request: RequestId,
    },
    ViewReady {
        session: SessionId,
        complete: bool,
    },
    SessionRemoved {
        session: SessionId,
    },
    WatchFired {
        watch: WatchId,
        /// 谁登记的监听；命中后注册可能已删除，不能事后反查
        watcher: Caller,
        event: Box<OrchEvent>,
    },
    WatchResolved {
        watch: WatchId,
        watcher: Caller,
        event: Box<OrchEvent>,
    },
}

impl OrchEvent {
    pub fn session(&self) -> Option<&SessionId> {
        match self {
            Self::SpawnProgress { session, .. } => session.as_ref(),
            Self::Spawned { session, .. }
            | Self::StateChanged { session, .. }
            | Self::TurnCompleted { session, .. }
            | Self::TurnFailed { session, .. }
            | Self::RequestPending { session, .. }
            | Self::RequestResolved { session, .. }
            | Self::ViewReady { session, .. }
            | Self::SessionRemoved { session } => Some(session),
            Self::SpawnFailed { session, .. } => session.as_ref(),
            Self::WatchFired { event, .. } | Self::WatchResolved { event, .. } => event.session(),
        }
    }
}

/// 派遣管线当前所在的阶段
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpawnStage {
    Worktree,
    Load,
    Create,
    Fork,
    Override,
    Prompt,
}

impl SpawnStage {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Worktree => "worktree",
            Self::Load => "load",
            Self::Create => "create",
            Self::Fork => "fork",
            Self::Override => "override",
            Self::Prompt => "prompt",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct OrchFailure {
    pub code: FailureCode,
    pub detail: String,
}

impl OrchFailure {
    pub fn new(code: FailureCode, detail: impl Into<String>) -> Self {
        Self {
            code,
            detail: detail.into(),
        }
    }
}

impl fmt::Display for OrchFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code.as_str(), self.detail)
    }
}

/// 宿主接口的失败码；`as_str` 就是对外名称
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FailureCode {
    UnknownSession,
    NotVisible,
    UnknownItem,
    InvalidValue,
    QueueUnsupported,
    PromptFailed,
    ApprovalDenied,
    QuestionDenied,
    RequestUnknown,
    RequestBusy,
    RespondFailed,
    InterruptUnsupported,
    KeepQueueUnsupported,
    InterruptFailed,
    WatchLimit,
    UnknownWatch,
    NotRepo,
    /// 分支目录还没读出来；宿主已在后台读，稍后重试
    BranchesLoading,
    /// 分支目录读取失败：git 不可用、超时或命令报错
    CatalogFailed,
    DepthExceeded,
    ChildLimit,
    ResourceNotAllowed,
    InheritConflict,
    InheritUnsupported,
    MissingTarget,
    UnknownTurn,
    BranchMissing,
    BranchExists,
    WorktreeFailed,
    SessionCreateFailed,
    ForkFailed,
    LoadFailed,
    PermissionFailed,
    OverrideFailed,
    AdapterUnsupported,
    SpawnRequiresSession,
}

impl FailureCode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::UnknownSession => "unknown_session",
            Self::NotVisible => "not_visible",
            Self::UnknownItem => "unknown_item",
            Self::InvalidValue => "invalid_value",
            Self::QueueUnsupported => "queue_unsupported",
            Self::PromptFailed => "prompt_failed",
            Self::ApprovalDenied => "approval_denied",
            Self::QuestionDenied => "question_denied",
            Self::RequestUnknown => "request_unknown",
            Self::RequestBusy => "request_busy",
            Self::RespondFailed => "respond_failed",
            Self::InterruptUnsupported => "interrupt_unsupported",
            Self::KeepQueueUnsupported => "keep_queue_unsupported",
            Self::InterruptFailed => "interrupt_failed",
            Self::WatchLimit => "watch_limit",
            Self::UnknownWatch => "unknown_watch",
            Self::NotRepo => "not_repo",
            Self::BranchesLoading => "branches_loading",
            Self::CatalogFailed => "catalog_failed",
            Self::DepthExceeded => "depth_exceeded",
            Self::ChildLimit => "child_limit",
            Self::ResourceNotAllowed => "resource_not_allowed",
            Self::InheritConflict => "inherit_conflict",
            Self::InheritUnsupported => "inherit_unsupported",
            Self::MissingTarget => "missing_target",
            Self::UnknownTurn => "unknown_turn",
            Self::BranchMissing => "branch_missing",
            Self::BranchExists => "branch_exists",
            Self::WorktreeFailed => "worktree_failed",
            Self::SessionCreateFailed => "session_create_failed",
            Self::ForkFailed => "fork_failed",
            Self::LoadFailed => "load_failed",
            Self::PermissionFailed => "permission_failed",
            Self::OverrideFailed => "override_failed",
            Self::AdapterUnsupported => "adapter_unsupported",
            Self::SpawnRequiresSession => "spawn_requires_session",
        }
    }
}

/// 一次调用的产出：应答、要执行的效果与要投递的事件
#[derive(Debug, Clone, PartialEq)]
pub struct OrchOutput {
    pub response: Result<OrchResponse, OrchFailure>,
    pub effects: Vec<OrchEffect>,
    pub events: Vec<OrchEvent>,
}

impl OrchOutput {
    pub fn reply(response: OrchResponse) -> Self {
        Self {
            response: Ok(response),
            effects: Vec::new(),
            events: Vec::new(),
        }
    }

    pub fn failure(failure: OrchFailure) -> Self {
        Self {
            response: Err(failure),
            effects: Vec::new(),
            events: Vec::new(),
        }
    }

    pub fn acknowledged() -> Self {
        Self::reply(OrchResponse::Acknowledged)
    }
}
