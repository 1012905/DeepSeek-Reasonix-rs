use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Deserialize)]
pub struct RuntimeView {
    pub id: String,
    pub root: String,
    pub name: String,
    #[serde(rename = "sessionPath", default)]
    pub session_path: Option<String>,
    /// 没拿到写 lease 时 host 会标出来：接管后不该把会话恢复成只读
    #[serde(rename = "readOnly", default)]
    pub read_only: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub struct RuntimeStatus {
    #[serde(default)]
    pub label: String,
    pub running: bool,
    #[serde(default)]
    pub effort: Option<String>,
    #[serde(rename = "modelRef", default)]
    pub model_ref: Option<String>,
    /// 真工作区根。status 的 `cwd` 字段是会话存储目录，不是工作区
    #[serde(rename = "workspaceRoot", default)]
    pub workspace_root: String,
    #[serde(default)]
    pub cwd: String,
    #[serde(rename = "sessionPath", default)]
    pub session_path: Option<String>,
    #[serde(default)]
    pub preset: String,
    #[serde(rename = "toolApprovalMode", default)]
    pub tool_approval_mode: String,
    #[serde(default)]
    pub goal: String,
    /// running / blocked / complete / stopped；老宿主不给时按 running 理解
    #[serde(rename = "goalStatus", default)]
    pub goal_status: String,
    /// 与目标同生共死：`goal` 为空时宿主不返回它
    #[serde(rename = "goalRuntime", default)]
    pub goal_runtime: Option<GoalRuntime>,
    #[serde(default)]
    pub used: u64,
    #[serde(default)]
    pub window: u64,
    #[serde(rename = "cacheHit", default)]
    pub cache_hit: u64,
    #[serde(rename = "cacheMiss", default)]
    pub cache_miss: u64,
}

/// `status.goalRuntime`：宿主为当前目标记的账。只在目标非空时出现，完成时
/// 正文和它一起消失，所以完成态只能靠上一份快照补全
#[derive(Debug, Clone, Deserialize)]
pub struct GoalRuntime {
    #[serde(rename = "tokensUsed", default)]
    pub tokens_used: u64,
    #[serde(rename = "workDurationMs", default)]
    pub work_duration_ms: u64,
    /// manual / budget_spend / goal_stuck / evaluator_unavailable / await_user
    #[serde(rename = "stopCause", default)]
    pub stop_cause: Option<String>,
    /// 最近一次续跑或评审给出的自然语言理由
    #[serde(rename = "lastReason", default)]
    pub last_reason: Option<String>,
}

/// `POST /goal/pause|/goal/resume` 的应答：changed 是“宿主真的动了目标”
#[derive(Debug, Clone, Deserialize)]
pub struct GoalControl {
    pub changed: bool,
}

/// `GET /tree`：持久会话树，每个工作区一组。字段只取壳列表需要的
#[derive(Debug, Clone, Deserialize)]
pub struct TreeWorkspace {
    #[serde(default)]
    pub root: String,
    #[serde(default)]
    pub sessions: Vec<TreeSession>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct TreeSession {
    /// 会话文件绝对路径；壳看到的持久会话 id 就是它
    #[serde(default)]
    pub path: String,
    #[serde(rename = "workspaceRoot", default)]
    pub workspace_root: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub title: String,
    /// 已有 pane 开着这个会话时的 runtime id；缺席表示只有持久文件
    #[serde(rename = "runtimeId", default)]
    pub runtime_id: Option<String>,
    #[serde(default)]
    pub archived: bool,
    /// 最近一次写入的 unix 毫秒；列表按它排新
    #[serde(rename = "lastActiveAt", default)]
    pub last_active_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OpenRequest {
    pub root: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(
        rename = "sessionPath",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub session_path: Option<String>,
    #[serde(
        rename = "agentComposition",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub agent_composition: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct HistoryToolCall {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub arguments: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct HistoryMessage {
    pub role: String,
    #[serde(default)]
    pub content: String,
    #[serde(rename = "msgIndex", default)]
    pub msg_index: i64,
    #[serde(default)]
    pub reasoning: Option<String>,
    #[serde(rename = "thoughtMs", default)]
    pub thought_ms: Option<i64>,
    #[serde(rename = "workDurationMs", default)]
    pub work_duration_ms: Option<i64>,
    #[serde(rename = "createdAt", default)]
    pub created_at: Option<i64>,
    #[serde(default)]
    pub steer: bool,
    /// 宿主自己写进对话的 user 消息：目标续跑、readiness 重试、宿主 steer。
    /// 它们没有自己的回合，也不该被当成人说的话
    #[serde(rename = "hostAuthored", default)]
    pub host_authored: bool,
    #[serde(rename = "toolCalls", default)]
    pub tool_calls: Vec<HistoryToolCall>,
    #[serde(rename = "toolCallId", default)]
    pub tool_call_id: Option<String>,
    #[serde(rename = "toolFailed", default)]
    pub tool_failed: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub struct HistoryPage {
    pub messages: Vec<HistoryMessage>,
    #[serde(rename = "nextCursor", default)]
    pub next_cursor: Option<String>,
    #[serde(rename = "turnStartedAt", default)]
    pub turn_started_at: Option<i64>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ReplayResponse {
    pub watermark: u64,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ModelEntry {
    #[serde(rename = "ref")]
    pub reference: String,
    #[serde(default)]
    pub provider: String,
    #[serde(rename = "displayName", default)]
    pub display_name: Option<String>,
    pub model: String,
    #[serde(rename = "modelShort", default)]
    pub model_short: Option<String>,
    #[serde(default)]
    pub default: bool,
    #[serde(default)]
    pub efforts: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ModelsResponse {
    pub models: Vec<ModelEntry>,
}

/// `GET /providers` 的一项。宿主把一条配置叫 entry；显示名可以跨多条 entry
/// 相同，v1 仍按 entry 逐条暴露
#[derive(Debug, Clone, Deserialize)]
pub struct ProviderEntry {
    pub name: String,
    #[serde(rename = "displayName", default)]
    pub display_name: String,
    #[serde(default)]
    pub kind: String,
    #[serde(rename = "baseUrl", default)]
    pub base_url: String,
    #[serde(default)]
    pub models: Vec<String>,
    #[serde(rename = "modelAliases", default)]
    pub model_aliases: BTreeMap<String, String>,
    #[serde(rename = "visionModels", default)]
    pub vision_models: Vec<String>,
    #[serde(rename = "modelLimits", default)]
    pub model_limits: BTreeMap<String, ModelLimits>,
    #[serde(rename = "inheritedLimits", default)]
    pub inherited_limits: BTreeMap<String, ModelLimits>,
    #[serde(rename = "modelEfforts", default)]
    pub model_efforts: BTreeMap<String, ModelEfforts>,
    #[serde(rename = "inheritedEfforts", default)]
    pub inherited_efforts: BTreeMap<String, ModelEfforts>,
    #[serde(rename = "supportedEfforts", default)]
    pub supported_efforts: Vec<String>,
    #[serde(default)]
    pub default: String,
    #[serde(rename = "hasKey", default)]
    pub has_key: bool,
    #[serde(default)]
    pub headers: BTreeMap<String, String>,
    #[serde(rename = "contextWindow", default)]
    pub context_window: u64,
    /// 宿主的负值是“不设上限”的存储写法，所以不能按无符号读
    #[serde(rename = "maxOutputTokens", default)]
    pub max_output_tokens: i64,
}

#[derive(Debug, Clone, Copy, Default, Deserialize, Serialize)]
pub struct ModelLimits {
    #[serde(rename = "contextWindow", default)]
    pub context_window: u64,
    #[serde(rename = "maxOutputTokens", default)]
    pub max_output_tokens: i64,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct ModelEfforts {
    #[serde(rename = "supportedEfforts", default)]
    pub supported_efforts: Vec<String>,
    #[serde(rename = "defaultEffort", default)]
    pub default_effort: String,
}

/// `GET /providers/protocols` 的一项；只取面板要显示的 id
#[derive(Debug, Clone, Deserialize)]
pub struct ProtocolEntry {
    pub kind: String,
}

/// `POST /providers/probe` 的应答
#[derive(Debug, Clone, Deserialize)]
pub struct ProviderProbe {
    #[serde(default)]
    pub kind: String,
    #[serde(rename = "baseUrl", default)]
    pub base_url: String,
    #[serde(default)]
    pub kinds: Vec<String>,
    #[serde(default)]
    pub models: Vec<String>,
    #[serde(default)]
    pub default: String,
    #[serde(default)]
    pub efforts: Vec<String>,
    #[serde(default)]
    pub vision: Vec<String>,
    #[serde(default)]
    pub ambiguous: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Approval {
    pub id: String,
    pub tool: String,
    pub subject: String,
    #[serde(default)]
    pub reason: Option<String>,
    #[serde(rename = "reasonCode", default)]
    pub reason_code: Option<String>,
    #[serde(rename = "allowsSession", default)]
    pub allows_session: bool,
    #[serde(rename = "allowsPersist", default)]
    pub allows_persist: bool,
    #[serde(default)]
    pub kind: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct AskOption {
    pub label: String,
    #[serde(default)]
    pub description: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct AskQuestion {
    pub id: String,
    #[serde(default)]
    pub header: Option<String>,
    pub prompt: String,
    #[serde(default)]
    pub options: Vec<AskOption>,
    #[serde(default)]
    pub multi: bool,
    #[serde(default)]
    pub default: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Ask {
    pub id: String,
    pub questions: Vec<AskQuestion>,
    #[serde(rename = "skipInMs", default)]
    pub skip_in_ms: Option<u64>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct CompactionWire {
    #[serde(default)]
    pub trigger: String,
    #[serde(default)]
    pub summary: String,
    #[serde(rename = "sourceTokens", default)]
    pub source_tokens: u64,
    #[serde(rename = "projectionTokens", default)]
    pub projection_tokens: u64,
    #[serde(default)]
    pub code: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct TodoWire {
    pub content: String,
    pub status: String,
    #[serde(rename = "activeForm", default)]
    pub active_form: Option<String>,
}

/// `GET /rt/<id>/checkpoints`：每个用户回合一条，`msgIndex` 是该回合首条
/// 用户消息在会话消息数组里的下标，正好是适配器侧 `turn:<msgIndex>` 的数字
#[derive(Debug, Clone, Deserialize)]
pub struct CheckpointEntry {
    #[serde(default)]
    pub turn: i64,
    #[serde(rename = "msgIndex", default)]
    pub msg_index: i64,
}

/// `POST /rt/<id>/rewind/prepare`：只取判断需要的字段
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RewindPlanWire {
    #[serde(default)]
    pub plan_id: String,
    #[serde(default)]
    pub turn: i64,
    #[serde(default)]
    pub can_conversation: bool,
    #[serde(default)]
    pub requires_confirmation: bool,
    #[serde(default)]
    pub disabled_reason: String,
}

/// `POST /rt/<id>/rewind/commit`
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RewindResultWire {
    #[serde(default)]
    pub ok: bool,
    #[serde(default)]
    pub conversation_ok: bool,
    #[serde(default)]
    pub error: String,
}

/// `POST /rt/<id>/branch/at`：分叉成功后只回新会话文件路径
#[derive(Debug, Clone, Deserialize)]
pub struct BranchAtWire {
    #[serde(default)]
    pub path: String,
}

/// `POST /attachments`：宿主把字节落盘，回一个能在正文里引用的 `@` 路径
#[derive(Debug, Clone, Deserialize)]
pub struct AttachmentWire {
    #[serde(rename = "Ref", default)]
    pub reference: String,
}

/// 分叉拒绝是 `Reason` JSON：`code` 给前端分类，`error` 是英文原文
#[derive(Debug, Clone, Deserialize)]
pub struct BranchReasonWire {
    #[serde(rename = "error", default)]
    pub message: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct SubagentRun {
    #[serde(rename = "ref")]
    pub reference: String,
    pub name: String,
    pub state: String,
    #[serde(rename = "parentCall", default)]
    pub parent_call: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct GraphNode {
    pub id: String,
    #[serde(rename = "parentId", default)]
    pub parent_id: Option<String>,
    #[serde(default)]
    pub kind: Option<String>,
    #[serde(default)]
    pub state: Option<String>,
    #[serde(default)]
    pub label: Option<String>,
    #[serde(rename = "ref", default)]
    pub reference: Option<String>,
    #[serde(default)]
    pub err: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct GraphDelta {
    #[serde(default)]
    pub nodes: Vec<GraphNode>,
}

/// 宿主 inbox 快照：只取打断清队列需要的字段
#[derive(Debug, Clone, Deserialize)]
pub struct InboxSnapshot {
    #[serde(default)]
    pub items: Vec<InboxItemMeta>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct InboxItemMeta {
    pub id: String,
    #[serde(default)]
    pub state: String,
}
