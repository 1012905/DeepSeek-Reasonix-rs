//! 只读端口：编排核心只看这份事实，不直接依赖 shell

use std::path::Path;

use serde::Serialize;
use tui_model::{
    AgentSpec, ErrorCode, ModelSpec, PromptDelivery, SessionId, SessionMeta, TurnId, UiRequest,
};

use crate::{BranchCatalog, ItemContent, ItemId, Truncate, TurnNode, TurnRange};

/// 会话在编排层看到的状态
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionState {
    Running,
    Waiting,
    Idle,
    Error,
}

/// 最近一次回合的结局；本进程还没见过该会话收尾时为空
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LastOutcome {
    Completed,
    Cancelled,
    Failed(ErrorCode),
}

/// 投影保留档位；`Summary` 表示没有完整投影
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RetentionKind {
    Full,
    Summary,
}

/// 分支目录的读取状态：读不到要分清「还没读」与「不是仓库」
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BranchCatalogState {
    /// 已经读到的目录
    Ready(BranchCatalog),
    /// 还没读过；宿主已在后台读取，调用方稍后重试
    Loading,
    /// 不是可读的仓库
    NotRepo,
    /// 读失败：git 不可用、超时或命令报错
    Failed(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct QueuedFact {
    pub turn: TurnId,
    pub text: String,
    pub delivery: PromptDelivery,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PendingFact {
    pub request: UiRequest,
    /// 已经有一条应答在途，不能再接第二条
    pub responding: bool,
}

/// 一个会话的编排事实：状态、终态、排队、待处理请求与投影完整度
#[derive(Debug, Clone, PartialEq)]
pub struct SessionFacts {
    pub state: SessionState,
    pub last_outcome: Option<LastOutcome>,
    pub queued: Vec<QueuedFact>,
    pub pending: Vec<PendingFact>,
    pub retention: RetentionKind,
    /// 投影缺了历史，或历史没补完
    pub incomplete: bool,
    pub loading: bool,
    pub gaps: usize,
}

impl SessionFacts {
    /// 上下文树可以当完整历史用
    pub fn complete(&self) -> bool {
        self.retention == RetentionKind::Full && !self.incomplete && !self.loading && self.gaps == 0
    }
}

/// 编排核心的只读端口，由 app 对 `&Shell` 实现
pub trait SessionRead {
    fn has(&self, capability: &str) -> bool;

    /// 全部已知会话；`scope = all` 与可见范围的解析都用它
    fn sessions(&self) -> Vec<SessionId>;

    fn meta(&self, session: &SessionId) -> Option<&SessionMeta>;

    fn facts(&self, session: &SessionId) -> Option<SessionFacts>;

    /// 按范围取回回合；返回顺序是最旧到最新。`offset` 从最新的回合往回数
    fn turns(&self, session: &SessionId, range: TurnRange) -> Vec<TurnNode>;

    /// 完整投影里是否存在这个回合；`None` 表示无法判断，交给适配器拒绝
    fn has_turn(&self, session: &SessionId, turn: &TurnId) -> Option<bool> {
        self.facts(session).filter(SessionFacts::complete).map(|_| {
            self.turns(
                session,
                TurnRange {
                    offset: 0,
                    limit: usize::MAX,
                },
            )
            .iter()
            .any(|node| &node.turn == turn)
        })
    }

    fn item(&self, session: &SessionId, id: &ItemId, truncate: Truncate) -> Option<ItemContent>;

    /// 仓库的分支目录状态；宿主在后台读，没读到时返回 `Loading`
    fn branches(&self, repo: &Path) -> BranchCatalogState;

    fn models(&self) -> &[ModelSpec];

    fn agents(&self) -> &[AgentSpec];
}
