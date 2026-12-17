//! One session's logical transcript projection.

mod budget;
mod content;
mod event;
mod host;
mod item;
mod tree;
mod turn;
mod usage;

use std::collections::BTreeMap;

use tui_model::{TimestampMs, TurnId};
use tui_rcip::Piece;

pub(super) use budget::{clip, compaction_bytes, diff_cost, item_cost};
pub use item::{
    DiffFile, FileContent, HostCallRequest, HostCallResult, HostOutcome, ItemStamp,
    RequestResolution, SystemRecord, ToolOutcome, TranscriptItem, TurnEntry, TurnStatus,
    skill_mark, user_message_text,
};

use usage::{UsageEstimate, UsageTotals};

const MAX_ITEMS: usize = 10_000;
const MAX_BYTES: usize = 8 * 1024 * 1024;
const ITEM_OVERHEAD: usize = 64;
/// 解析暂存区回收容量的上限：一次回放整段长文后，不把大块容量常年挂在投影上
const MAX_SCRATCH_PIECES: usize = 256;
/// 系统提示词单独封顶，不参与条目预算：一段超长提示词不该把所有回合挤掉
const MAX_SYSTEM_BYTES: usize = 64 * 1024;
/// 卡片折叠只放结果首行摘要，超长单行在这里收住
const MAX_SUMMARY_BYTES: usize = 200;
/// 一次工具调用的文件变更封顶：条数、单文件字节、整次调用字节
const MAX_DIFF_FILES_PER_CALL: usize = 16;
const MAX_DIFF_BYTES_PER_FILE: usize = 256 * 1024;
const MAX_DIFF_BYTES_PER_CALL: usize = 1024 * 1024;
/// 单个文件正文的字节上限；正文不是 patch，按同一档位截断，避免事件把前端内存撑爆
const MAX_FILE_CONTENT_BYTES: usize = 256 * 1024;
/// 单张卡下的子条目封顶：条数与整棵子树的字节。只拦新增子调用，超出的在卡片末尾画「还有 N 步」
const MAX_CHILDREN_PER_CALL: usize = 200;
const MAX_CHILD_BYTES_PER_CALL: usize = 64 * 1024;
/// 子条目里单块结果的字节上限：一个子调用不该独自把整棵树吃掉；截断处补省略号
const MAX_CHILD_RESULT_BYTES: usize = 16 * 1024;
/// 归属块能落到第几层子树：子代理再套子代理就这么多层，更深的块按顶层落地
const CHILD_DEPTH: usize = 4;

/// 转录里的保留来源：`/rikkatui` 的说明、宿主回灌与时间上下文
///
/// 都是协议自己发的用户提示词；落成上下文条目后不再算用户消息，对话屏只给
/// 说明留一行入口，回灌完全交给上一回合的宿主卡
pub const SOURCE_RCIP_BRIEF: &str = "rcip.brief";
pub const SOURCE_RCIP_RESULT: &str = "rcip.result";
pub const SOURCE_TIME_CONTEXT: &str = "time.context";
/// 多智能体事件：宿主注入的会话状态变化，不是用户消息
pub const SOURCE_ORCH_EVENT: &str = "orch.event";
/// 目标续跑的注入来源是线协议约定，定义在 model 里，前端只转出去
pub use tui_model::SOURCE_GOAL;

#[derive(Debug, Clone, Default)]
pub struct SessionProjection {
    pub turns: Vec<TurnEntry>,
    pub open_turn: Option<TurnId>,
    pub items: usize,
    pub bytes: usize,
    pub truncated_turns: usize,
    pub dropped_items: usize,
    /// 内容版本号。条数与字节数不变的状态变化（例如思考块补上耗时）也要让
    /// 视图重建行，所以单靠它们做缓存键不够
    pub revision: u64,
    /// 系统提示词；只有声明了 `context.inject` 的适配器会发
    pub system: Option<SystemRecord>,
    /// 解析产出的暂存区：每次喂完增量就摊平进条目，只复用容量
    pieces: Vec<Piece>,
    /// 正在折叠的事件的时刻；`add_item` 与结算函数共用它
    current_at_ms: Option<TimestampMs>,
    /// 估算模式的会话累计；只有 `status_usage` 选 `estimate` 时才展示
    estimate: UsageEstimate,
    /// 已被条目预算裁掉的回合用量；`accumulate` 的会话累计不能因此缩水
    trimmed_usage: UsageTotals,
    /// 子代理归属表：`subagent` 声明块登记的子代理 id → 父卡 call_id。
    /// 带 `delegated` 的块按它挂进那张卡的子树；父卡已被裁掉时查不到，块按顶层落地
    delegates: BTreeMap<String, String>,
}

impl SessionProjection {
    pub fn new() -> Self {
        Self::default()
    }
}
