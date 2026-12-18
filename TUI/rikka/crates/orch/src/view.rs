//! 上下文树与条目内容：视图请求的范围、过滤与截断

use serde::Serialize;
use tui_model::{BlobRef, TimestampMs, TurnId};

use crate::ItemId;

/// 回合范围：`offset` 从最新回合往回数，`limit` 是取的回合数
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TurnRange {
    pub offset: usize,
    pub limit: usize,
}

impl Default for TurnRange {
    fn default() -> Self {
        Self {
            offset: 0,
            limit: Self::DEFAULT_LIMIT,
        }
    }
}

impl TurnRange {
    pub const DEFAULT_LIMIT: usize = 20;
    pub const MAX_LIMIT: usize = 200;

    /// 视图与端口都按这个范围取：`limit` 收在 1..=200
    pub fn clamped(self) -> Self {
        Self {
            offset: self.offset,
            limit: self.limit.clamp(1, Self::MAX_LIMIT),
        }
    }
}

/// 每条内容的字节上限；预览与 `read` 共用
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Truncate {
    pub bytes: usize,
}

impl Default for Truncate {
    fn default() -> Self {
        Self {
            bytes: Self::DEFAULT_BYTES,
        }
    }
}

impl Truncate {
    pub const DEFAULT_BYTES: usize = 4 * 1024;
}

/// 投影条目的种类；只用于过滤与展示，核心不解释正文
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ItemKind {
    User,
    Text,
    Thinking,
    ToolCall,
    ToolResult,
    Diff,
    Image,
    FileRef,
    FileContent,
    Notice,
    Request,
    Compaction,
    Context,
    HostCall,
}

impl ItemKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::User => "user",
            Self::Text => "text",
            Self::Thinking => "thinking",
            Self::ToolCall => "tool_call",
            Self::ToolResult => "tool_result",
            Self::Diff => "diff",
            Self::Image => "image",
            Self::FileRef => "file_ref",
            Self::FileContent => "file_content",
            Self::Notice => "notice",
            Self::Request => "request",
            Self::Compaction => "compaction",
            Self::Context => "context",
            Self::HostCall => "host_call",
        }
    }
}

/// 条目种类过滤：空集合表示全要
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ItemKinds(Vec<ItemKind>);

impl ItemKinds {
    pub fn all() -> Self {
        Self::default()
    }

    pub fn only(kinds: impl IntoIterator<Item = ItemKind>) -> Self {
        let mut kinds: Vec<ItemKind> = kinds.into_iter().collect();
        kinds.sort();
        kinds.dedup();
        Self(kinds)
    }

    pub fn allows(&self, kind: ItemKind) -> bool {
        self.0.is_empty() || self.0.contains(&kind)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TurnStatus {
    Running,
    Completed,
    Failed,
}

/// 一个回合在上下文树里的样子：条目只带预览，全文用 `read` 取
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct TurnNode {
    pub turn: TurnId,
    pub status: TurnStatus,
    pub started_at_ms: Option<TimestampMs>,
    pub ended_at_ms: Option<TimestampMs>,
    pub items: Vec<ItemNode>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ItemNode {
    pub id: ItemId,
    pub kind: ItemKind,
    pub at_ms: Option<TimestampMs>,
    pub preview: String,
}

/// `view` 的完整返回：投影缺失或历史没补完时 `complete` 为假
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ContextTree {
    pub session: tui_model::SessionId,
    pub turns: Vec<TurnNode>,
    pub complete: bool,
    pub gaps: usize,
    pub loading: bool,
}

/// `read` 返回的条目全文；图片只回引用，不搬字节
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ItemContent {
    pub id: ItemId,
    pub kind: ItemKind,
    /// 文本类条目按 `Truncate` 截断后的正文
    pub text: Option<String>,
    /// 图片等媒体条目的引用
    pub blob: Option<BlobRef>,
    pub truncated: bool,
}
