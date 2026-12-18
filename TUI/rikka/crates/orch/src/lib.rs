//! 多智能体协作的宿主接口：策略、拓扑、监听、派遣状态机与视图构造
//!
//! 核心不碰 IO，也不依赖 shell：读会话状态走 [`SessionRead`] 端口，写动作只产出
//! [`OrchEffect`]，由 app 执行后把 [`EffectOutcome`] 送回来。事件只承载状态与摘要，
//! 正文用 `view` / `read` 取

mod contract;
mod core;
mod policy;
mod read;
mod spawn;
mod topology;
mod view;
mod watches;

pub use contract::{
    BranchCatalog, Caller, Catalog, EffectOutcome, FailureCode, InheritSpec, ItemId, ItemRef,
    OrchEffect, OrchEvent, OrchFailure, OrchOutput, OrchRequest, OrchResponse, PendingSummary,
    RemoteBranch, RespondAction, Scope, SendMode, SessionDetail, SessionRow, SpawnId, SpawnSpec,
    SpawnStage, SpawnTarget, WatchEvent, WatchId, WatchMode, WatchRegistration, WatchSpec,
    WatchTarget, WorktreeInfo, WorktreeMode, WorktreeSpec,
};
pub use core::OrchCore;
pub use policy::OrchPolicy;
pub use read::{
    BranchCatalogState, LastOutcome, PendingFact, QueuedFact, RetentionKind, SessionFacts,
    SessionRead, SessionState,
};
pub use view::{
    ContextTree, ItemContent, ItemKind, ItemKinds, ItemNode, Truncate, TurnNode, TurnRange,
    TurnStatus,
};
