//! 转录条目与回合的数据结构。

use std::collections::BTreeMap;

use tui_model::{
    AdapterError, BlobRef, CompactionState, DiffStatus, PromptDelivery, RequestCancelReason,
    SessionId, TimestampMs, TurnId, UiRequest, Usage,
};
use tui_rcip::{CallResult, Stream};

use super::usage::EstimateFold;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TurnStatus {
    Running,
    Completed,
    Failed,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ToolOutcome {
    pub output: String,
    pub is_error: bool,
}

/// 工具调用产出的一份文件变更；前端只按协议块收，不认具体后端工具
#[derive(Debug, Clone, PartialEq)]
pub struct DiffFile {
    pub path: String,
    pub patch: String,
    pub status: DiffStatus,
    pub additions: Option<u32>,
    pub deletions: Option<u32>,
    /// patch 被字节上限截断；统计仍是适配器给的完整值
    pub truncated: bool,
}

/// 工具产出的文件正文；与 diff 分开，正文不表达旧/新增删语义
#[derive(Debug, Clone, PartialEq)]
pub struct FileContent {
    pub path: String,
    pub text: String,
    /// 正文第一行在文件里的行号；write 恒为 1，read 从实际偏移来
    pub start_line: u32,
    /// 正文被字节上限截断，或适配器已标记结果分页
    pub truncated: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub enum RequestResolution {
    Answered(serde_json::Value),
    Cancelled(RequestCancelReason),
}

#[derive(Debug, Clone, PartialEq)]
pub enum TranscriptItem {
    User {
        text: String,
        delivery: PromptDelivery,
        /// 随这条消息上行的附件引用；正文里的 chip 文字与它一一对应
        attachments: Vec<BlobRef>,
        /// 技能触发回显的技能名；视图在正文前画 `@skill:<name>`，`text` 只留任务
        skills: Vec<String>,
    },
    Text {
        text: String,
    },
    Thinking {
        text: String,
        /// 推理段标识；展开键与耗时回填都认它，不随流式文本变化
        segment: String,
        /// 适配器给的实测耗时；`None` 表示适配器没提供，UI 不显示
        elapsed_ms: Option<u64>,
    },
    ToolCall {
        call_id: String,
        name: String,
        arguments: String,
        /// 适配器声明的关键字段名；有值时视图用它从参数里取摘要，不再铺整段 JSON
        key_field: Option<String>,
        result: Option<ToolOutcome>,
        /// 执行中的过程帧：终态到达前，折叠行显示它而不是结果
        progress: Option<String>,
        /// 这次调用产出的文件变更；视图在参数下面画摘要/正文
        diffs: Vec<DiffFile>,
        /// 这次调用产出的文件正文；视图用正文段取代原始参数
        file_contents: Vec<FileContent>,
        /// 这次调用产出的图片；视图在卡片展开后排在结果下面
        images: Vec<BlobRef>,
        /// 子代理的内部活动，按到达顺序；只有子代理卡的这张卡会长出子树
        children: Vec<TranscriptItem>,
        /// 因超出条目配额被丢掉的子条目数；视图在树的末尾画一行计数
        children_truncated: usize,
    },
    ToolResult {
        call_id: String,
        output: String,
        is_error: bool,
    },
    Diff {
        file: DiffFile,
    },
    Image {
        blob: BlobRef,
    },
    FileRef {
        path: String,
    },
    FileContent {
        file: FileContent,
    },
    Notice {
        code: String,
        params: BTreeMap<String, String>,
    },
    Request {
        request: UiRequest,
        resolution: Option<RequestResolution>,
    },
    /// 一次上下文压缩；同一 `id` 的后续帧原地更新，不另起条目
    Compaction {
        compaction: CompactionState,
    },
    /// 注入的上下文文本：适配器声明的注入，或协议自己发的提示词；轨迹屏按 `source` 区分来源
    Context {
        source: String,
        text: String,
    },
    /// 模型通过 RCIP 请求的宿主能力调用；`body` 原样保留，展示层按需折叠
    HostCall {
        /// 回合与回合内的调用序号：同一次事件序列重建出来不变，前面的条目被裁掉也不重号
        id: String,
        tool: String,
        body: String,
        /// 结局；`None` 表示还在等宿主执行
        outcome: Option<HostOutcome>,
    },
}

/// 宿主调用的结局
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostOutcome {
    /// 工具执行完；`summary` 是结果首行，`detail` 来自回灌信封的全文
    Ok {
        summary: String,
        detail: Option<String>,
    },
    /// 工具自己报的失败；`summary` 是失败码
    Error {
        summary: String,
        detail: Option<String>,
    },
    /// 回合失败或被取消：调用没有交付，本进程也不会再执行
    Undelivered,
    /// 历史回放重建，还没遇到结果信封；没有信封可补时展示不声称状态
    Replayed,
}

/// 一条待执行的宿主调用：前端在回合收尾时交给 app
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostCallRequest {
    pub session: SessionId,
    pub id: String,
    pub tool: String,
    pub body: String,
}

/// 一条执行完的宿主调用：`id` 定位卡片，`result` 先落结局，再由工具的回灌策略决定是否发给模型
#[derive(Debug, Clone, PartialEq)]
pub struct HostCallResult {
    pub id: String,
    pub result: CallResult,
}

impl TranscriptItem {
    /// 按 blob id 找图片。工具卡里的图、独立图片与用户附件都算，命中区的预览走这里
    pub fn image(&self, id: &str) -> Option<&BlobRef> {
        match self {
            Self::Image { blob } => (blob.id == id).then_some(blob),
            Self::ToolCall {
                images, children, ..
            } => images
                .iter()
                .find(|blob| blob.id == id)
                .or_else(|| children.iter().find_map(|child| child.image(id))),
            Self::User { attachments, .. } => attachments.iter().find(|blob| blob.id == id),
            _ => None,
        }
    }
}

/// 技能触发的展示标记：`@skill:<name>`
pub fn skill_mark(name: &str) -> String {
    format!("@skill:{name}")
}

/// 用户消息的展示正文：技能标记排在前，空任务只留标记
pub fn user_message_text(text: &str, skills: &[String]) -> String {
    let mut out = skills
        .iter()
        .map(|skill| skill_mark(skill))
        .collect::<Vec<_>>()
        .join(" ");
    if !text.is_empty() {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(text);
    }
    out
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ItemStamp {
    /// 条目首次出现的时刻
    pub at_ms: Option<TimestampMs>,
    /// 结算时刻：工具结果、请求应答与压缩收尾写它
    pub end_ms: Option<TimestampMs>,
}

/// 会话级系统提示词。只保留最近一次，超限时截断并置 `truncated`
#[derive(Debug, Clone, PartialEq)]
pub struct SystemRecord {
    pub text: String,
    pub at_ms: Option<TimestampMs>,
    pub truncated: bool,
}

#[derive(Debug, Clone)]
pub struct TurnEntry {
    pub turn: TurnId,
    pub status: TurnStatus,
    pub items: Vec<TranscriptItem>,
    pub usage: Option<Usage>,
    pub error: Option<AdapterError>,
    /// 回合开始的时刻；`None` 表示适配器没给
    pub started_at_ms: Option<TimestampMs>,
    /// 与 `items` 等长、下标对齐的时刻表
    pub stamps: Vec<ItemStamp>,
    /// 适配器记录的结束时刻；`None` 表示没提供，落款不显示时间
    pub ended_at_ms: Option<u64>,
    /// 由 RCIP 回灌开启的回合。展示层把它并进上一条消息，只在链末画一次落款
    pub rcip_continuation: bool,
    /// 本回合的宿主结果已作为回灌提示词送出，正在等下一回合。下一回合报出
    /// 用户消息、自己收尾，或提示词发送失败时清零；等待期间不画落款，
    /// 避免回合间闪现
    pub awaiting_continuation: bool,
    /// 本回合正文的 RCIP 解析状态；收尾结算一次就清空，回合被裁掉时随之丢弃
    pub(super) stream: Option<Stream>,
    /// 本回合已落下的宿主调用数；`HostCall.id` 的序号，不随前面的条目被裁掉而后退
    pub(super) host_calls: usize,
    /// 本回合的调用是否已交给 app；重复的收尾帧不再交付
    pub(super) delivered: bool,
    /// 估算模式把这回合折进来的量；回放与实时收尾可能重复，以它为准只折一次
    pub(super) estimated: Option<EstimateFold>,
    /// 回合内容版本：条目或状态原地变化时递增，视图据此只重建被改写的回合
    pub revision: u64,
}

impl TurnEntry {
    /// 空回合：没有条目，也没有解析状态
    pub fn new(turn: TurnId) -> Self {
        Self {
            turn,
            status: TurnStatus::Running,
            items: Vec::new(),
            usage: None,
            error: None,
            started_at_ms: None,
            stamps: Vec::new(),
            ended_at_ms: None,
            rcip_continuation: false,
            awaiting_continuation: false,
            stream: None,
            host_calls: 0,
            delivered: false,
            estimated: None,
            revision: 0,
        }
    }

    /// 第 `index` 条的时刻；条目没有记录时给默认值
    pub fn stamp(&self, index: usize) -> ItemStamp {
        self.stamps.get(index).copied().unwrap_or_default()
    }
}
