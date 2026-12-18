//! 回合内容块与 blob 引用

use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Upper bound for one `blob.get` chunk: the shell never requests more, and
/// adapters never return more.
pub const BLOB_CHUNK_BYTES: u32 = 256 * 1024;

/// 目标续跑注入的 `Context.source`：适配器按目标补提示词时填这个值，前端据此画入口行
pub const SOURCE_GOAL: &str = "goal";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct BlobRef {
    pub id: String,
    pub mime: String,
    pub size: u64,
    /// Lowercase SHA-256 of the blob bytes; the app's blob client verifies it while reassembling chunks.
    pub sha256: String,
    /// Display name; consumers fall back to `id` when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

impl BlobRef {
    pub fn display_name(&self) -> &str {
        self.name.as_deref().unwrap_or(&self.id)
    }
}

/// 文件变更的类型
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum DiffStatus {
    Added,
    Deleted,
    Modified,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ContentBlock {
    Text {
        text: String,
    },
    Thinking {
        /// 推理段标识。同一段的 delta 与收尾帧共用，前端按它归并，展开键也认它
        segment: String,
        /// `elapsed_ms` 缺省时是本段增量；携带时是本段完整文本
        /// （可为空，表示沿用已收到的增量）
        text: String,
        /// 适配器实测的推理耗时。缺省即适配器未提供，UI 不显示耗时
        #[serde(default, skip_serializing_if = "Option::is_none")]
        elapsed_ms: Option<u64>,
    },
    ToolCall {
        call_id: String,
        name: String,
        /// 工具参数的原始串，惯例是 JSON；协议不解析
        arguments: String,
        /// 适配器声明的关键字段名。`arguments` 是 JSON 对象时，视图取该字段的值
        /// 代替整段参数展示，字符串按 JSON 转义后加双引号；缺省即没有声明，展示原始串
        #[serde(default, skip_serializing_if = "Option::is_none")]
        key_field: Option<String>,
    },
    ToolResult {
        call_id: String,
        output: String,
        is_error: bool,
    },
    /// 工具执行中的过程帧：只改写折叠行的结果预览，终态由 `tool_result` 给
    ToolProgress {
        call_id: String,
        text: String,
    },
    Diff {
        /// 产出该变更的工具调用。缺省表示独立变更，没有对应的工具卡
        #[serde(default, skip_serializing_if = "Option::is_none")]
        call_id: Option<String>,
        path: String,
        /// unified diff 文本
        patch: String,
        status: DiffStatus,
        /// 适配器给出的增删行数；缺省时前端按 patch 自行数
        #[serde(default, skip_serializing_if = "Option::is_none")]
        additions: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        deletions: Option<u32>,
    },
    Image {
        blob: BlobRef,
        /// 产出该图的工具调用。缺省表示独立图片（例如用户附件），
        /// 带上时视图把它排进对应的工具卡片
        #[serde(default, skip_serializing_if = "Option::is_none")]
        call_id: Option<String>,
    },
    FileRef {
        path: String,
    },
    /// 工具产出的文件正文。与 diff 分开：write/read 都不表达旧/新增删语义
    FileContent {
        /// 产出该正文的工具调用。缺省表示独立正文，没有对应的工具卡
        #[serde(default, skip_serializing_if = "Option::is_none")]
        call_id: Option<String>,
        path: String,
        text: String,
        /// 正文第一行在文件里的行号；缺省为 1
        #[serde(default, skip_serializing_if = "Option::is_none")]
        start_line: Option<u32>,
        /// 结果本身已被分页/截断；与前端按字节截断分开，由适配器标记
        #[serde(default, skip_serializing_if = "Option::is_none")]
        truncated: Option<bool>,
    },
    Notice {
        code: String,
        params: BTreeMap<String, String>,
    },
    /// 适配器注入给模型的上下文文本（system-reminder、工作区说明之类）。
    /// 落在回合内的位置由所在 `ContentDelta` 的 `seq` 决定；只有轨迹屏画它
    Context {
        /// 注入来源，例如 `system_reminder` / `workspace`；空串表示未分类
        #[serde(default)]
        source: String,
        text: String,
    },
    /// 子代理声明：登记"这个子代理的活动挂在哪个调用下"，本身不产生可见行
    Subagent {
        /// 子代理 id，会话内唯一；`delegated.delegate` 认它
        id: String,
        /// 发起它的工具调用；缺省表示没有父卡，活动按顶层落地
        #[serde(default, skip_serializing_if = "Option::is_none")]
        parent_call_id: Option<String>,
    },
    /// 归属包装：里面的块发生在某个子代理内部
    Delegated {
        /// `subagent.id`
        delegate: String,
        block: Box<ContentBlock>,
    },
}
