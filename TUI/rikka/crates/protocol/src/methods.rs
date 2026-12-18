//! Typed params and results for the L0 method set, plus the schema catalog.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tui_model::{
    AdapterCommand, AdapterEvent, AdapterInfo, AgentSpec, BlobRef, CapabilitySet, CommandSpec,
    CompletionItem, ManageSupport, McpServerSpec, McpState, McpStatus, McpTransport, ModelSpec,
    PromptDelivery, ProviderProbeResult, ProviderSpec, RequestId, SessionId, SessionMeta,
    SkillDraft, SkillScope, SkillSpec, TurnId,
};

use crate::events::{EventNotification, ReplayEvent};
use crate::message::ResponseError;
use crate::{ClientInfo, Limits, ProtocolVersion};

pub mod method {
    pub const INITIALIZE: &str = "initialize";
    pub const SHUTDOWN: &str = "shutdown";
    pub const SESSION_CREATE: &str = "session.create";
    pub const SESSION_LIST: &str = "session.list";
    pub const MODELS_LIST: &str = "models.list";
    pub const MODEL_SET: &str = "model.set";
    pub const EFFORT_SET: &str = "effort.set";
    pub const MANAGE_SUPPORT: &str = "manage.support";
    pub const PROVIDERS_LIST: &str = "providers.list";
    pub const PROVIDER_SAVE: &str = "provider.save";
    pub const PROVIDER_REMOVE: &str = "provider.remove";
    pub const PROVIDER_PROBE: &str = "provider.probe";
    pub const MODEL_SAVE: &str = "model.save";
    pub const AGENTS_LIST: &str = "agents.list";
    pub const AGENT_SET: &str = "agent.set";
    pub const PERMISSION_SET: &str = "permission.set";
    pub const SESSION_ATTACH: &str = "session.attach";
    pub const SESSION_FORK: &str = "session.fork";
    pub const SESSION_REWIND: &str = "session.rewind";
    pub const SESSION_INTERRUPT: &str = "session.interrupt";
    pub const SESSION_RENAME: &str = "session.rename";
    pub const SESSION_DELETE: &str = "session.delete";
    pub const PROMPT: &str = "prompt";
    pub const SESSION_COMPACT: &str = "session.compact";
    pub const COMMAND_INVOKE: &str = "command.invoke";
    pub const COMMANDS_LIST: &str = "commands.list";
    pub const SKILL_INVOKE: &str = "skill.invoke";
    pub const SKILLS_LIST: &str = "skills.list";
    pub const SKILL_SAVE: &str = "skill.save";
    pub const SKILL_REMOVE: &str = "skill.remove";
    pub const SKILL_ENABLED: &str = "skill.enabled";
    pub const SKILL_MOUNT: &str = "skill.mount";
    pub const MCP_LIST: &str = "mcp.list";
    pub const MCP_APPLY: &str = "mcp.apply";
    pub const GOAL_SET: &str = "goal.set";
    pub const GOAL_PAUSE: &str = "goal.pause";
    pub const GOAL_RESUME: &str = "goal.resume";
    pub const GOAL_CLEAR: &str = "goal.clear";
    pub const FILES_COMPLETE: &str = "files.complete";
    pub const BLOB_GET: &str = "blob.get";
    pub const BLOB_PUT: &str = "blob.put";
    pub const UI_RESPONSE: &str = "ui.response";
    pub const UI_DISMISS: &str = "ui.dismiss";
    pub const FLOW_PAUSE: &str = "flow.pause";
    pub const FLOW_RESUME: &str = "flow.resume";
    pub const EVENT: &str = "event";
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct InitializeParams {
    pub protocol: ProtocolVersion,
    pub client: ClientInfo,
    pub limits: Limits,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct InitializeResult {
    pub protocol: ProtocolVersion,
    pub adapter: AdapterInfo,
    pub capabilities: CapabilitySet,
    pub limits: Limits,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SessionCreateParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    /// 只作用于这次新建；缺省表示跟随默认档
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// 会话级 MCP 集合，只作用于这个新会话；需要 `mcp.session`。缺省表示
    /// 跟随适配器已有的集合
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mcp: Vec<McpServerSpec>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SessionCreateResult {
    pub session: SessionMeta,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SessionListParams {}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SessionListResult {
    pub sessions: Vec<SessionMeta>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ModelsListParams {}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ModelsListResult {
    pub models: Vec<ModelSpec>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ModelSetParams {
    pub session: SessionId,
    pub model: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct EffortSetParams {
    pub session: SessionId,
    pub effort: String,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ManageSupportParams {}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ProvidersListParams {}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ProvidersListResult {
    pub providers: Vec<ProviderSpec>,
}

/// `provider.save`：`id` 已存在时修改，否则新建。`api_key` 只写不回读
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ProviderSaveParams {
    pub provider: ProviderSpec,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_key: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ProviderSaveResult {
    pub provider: ProviderSpec,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ProviderRemoveParams {
    pub id: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ProviderProbeParams {
    /// 已保存的供应商 id；适配器可据此复用凭据，读不到时按本次参数探测
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub protocol: Option<String>,
    pub base_url: String,
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub headers: std::collections::BTreeMap<String, String>,
    /// 探测用的草稿密钥；缺省时由适配器决定复用已保存密钥或无密钥探测
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_key: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ModelSaveParams {
    pub model: ModelSpec,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ModelSaveResult {
    pub model: ModelSpec,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct AgentsListParams {}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct AgentsListResult {
    pub agents: Vec<AgentSpec>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct AgentSetParams {
    pub session: SessionId,
    pub agent: String,
}

/// 切换会话权限档位；`mode` 来自该会话 `SessionMeta.permission.modes` 的 id
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct PermissionSetParams {
    pub session: SessionId,
    pub mode: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SessionAttachParams {
    pub session: SessionId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
    /// 恢复未载入会话时带下去的 MCP 集合；已载入的会话忽略
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mcp: Vec<McpServerSpec>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct AttachHistory {
    pub session: SessionMeta,
    pub events: Vec<ReplayEvent>,
    pub next_cursor: Option<String>,
}

/// `session.fork` 请求。`at` 是分叉边界：新会话的历史停在该回合，含该回合的
/// 用户消息与回复；应答为新建会话的元数据
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SessionForkParams {
    pub session: SessionId,
    pub at: TurnId,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SessionForkResult {
    pub session: SessionMeta,
}

/// `session.rewind` 请求。`at` 是回退边界：该回合及其之后的回合全部删除；
/// 应答为 `null`，适配器删除历史后发 `session_rewound`，前端据此截断投影
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SessionRewindParams {
    pub session: SessionId,
    pub at: TurnId,
}

/// `session.interrupt` 请求。`keep_queue` 为真时保留排队中的 `follow_up`；
/// 缺省清空，与旧语义一致
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SessionInterruptParams {
    pub session: SessionId,
    #[serde(default, skip_serializing_if = "is_false")]
    pub keep_queue: bool,
}

const fn is_false(value: &bool) -> bool {
    !*value
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SessionRenameParams {
    pub session: SessionId,
    pub title: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SessionDeleteParams {
    pub session: SessionId,
}

/// `prompt` 请求。`attachments` 里的字节必须先经 `blob.put` 推完：引用读不回来
/// 就整条拒绝，不做「先收下再补字节」
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct PromptParams {
    pub session: SessionId,
    pub text: String,
    pub delivery: PromptDelivery,
    /// 随这次回合一起送出的附件。`text` 里保留 chip 文字（如 `[图片 #1]`），
    /// 附件与文字靠适配器自行配对
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<BlobRef>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct PromptResult {
    pub turn: TurnId,
}

/// `session.compact` 请求。`delivery` 只在回合运行中有意义：适配器据此决定
/// 插队、排队还是先打断当前回合。应答为 `null`，进度由 `compaction` 事件推进
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SessionCompactParams {
    pub session: SessionId,
    pub delivery: PromptDelivery,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct CommandInvokeParams {
    pub session: SessionId,
    pub command: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct CommandInvokeResult {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct CommandsListParams {
    pub session: SessionId,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct CommandsListResult {
    pub commands: Vec<CommandSpec>,
}

/// `skills.list` 参数：会话与目录二选一。有会话时按会话的 cwd，
/// 没有会话（落地页）时按 `cwd`；两者都缺时适配器用自己的 cwd
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SkillsListParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<SessionId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SkillsListResult {
    pub skills: Vec<SkillSpec>,
}

/// `skill.invoke` 请求。触发一次技能：`text` 是附带的用户任务，允许为空串
/// （只加载技能、不给任务）；`delivery` 缺省表示直接发送，与 `prompt` 同规则
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SkillInvokeParams {
    pub session: SessionId,
    pub skill: String,
    /// 空的 `text` 表示只加载技能
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivery: Option<PromptDelivery>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SkillInvokeResult {
    pub turn: TurnId,
}

/// `skill.save`：`name` 不存在则新建、已注入过的则覆盖描述与正文；同名的是
/// agent 自带技能时按业务错误拒绝。`scope` 由适配器决定落在哪个根，不支持该
/// 作用域的后端同样按业务错误拒绝
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SkillSaveParams {
    pub skill: SkillDraft,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SkillSaveResult {
    pub skill: SkillSpec,
}

/// `skill.remove` 只删前端注入过的那一份，碰到 agent 自带技能按业务错误拒绝
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SkillRemoveParams {
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SkillEnabledParams {
    pub name: String,
    pub enabled: bool,
}

/// `skill.mount`：把一个技能根注册给 agent，`mounted = false` 表示注销。
/// 同一路径重复挂载是幂等的
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SkillMountParams {
    pub path: String,
    pub mounted: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct McpListParams {}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct McpListResult {
    pub servers: Vec<McpState>,
}

/// `mcp.apply`：传的是适配器自己管理的那一份的整份快照，缺的即删除。
/// 差异基线是适配器自己的记账，不是 agent 侧列表——后者常常没有来源标记
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct McpApplyParams {
    pub servers: Vec<McpServerSpec>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct McpApplyResult {
    pub servers: Vec<McpState>,
}

/// `goal.set` 设置或替换目标。应答为 `null`，生效以 `goal` 事件为准；带
/// `token_budget` 时适配器还必须声明 `goal.budget`
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct GoalSetParams {
    pub session: SessionId,
    pub objective: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token_budget: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct GoalPauseParams {
    pub session: SessionId,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct GoalResumeParams {
    pub session: SessionId,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct GoalClearParams {
    pub session: SessionId,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct FilesCompleteParams {
    pub session: SessionId,
    pub query: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct FilesCompleteResult {
    pub items: Vec<CompletionItem>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct BlobGetParams {
    pub session: SessionId,
    pub blob: String,
    pub offset: u64,
    pub max_bytes: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct BlobGetResult {
    pub bytes_b64: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_offset: Option<u64>,
}

/// `blob.put` 请求：前端把一份字节分块推给适配器，好让后续引用一定可读。
/// `blob` 由前端分配，会话内唯一，同一 id 只能对应同一份字节
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct BlobPutParams {
    pub session: SessionId,
    pub blob: String,
    pub mime: String,
    /// 整份字节的总长与 sha256，首块即声明，末块由适配器核对
    pub size: u64,
    pub sha256: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// 本块在整份字节里的起点；首块为 0，之后必须等于上一块的 `next_offset`
    pub offset: u64,
    pub bytes_b64: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct BlobPutResult {
    /// 整份已收齐并核对通过时为 `null`，否则是下一块的起点
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_offset: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct UiResponseParams {
    pub session: SessionId,
    pub request: RequestId,
    /// For `form` requests this is an object keyed by field id, with each value
    /// typed by its field kind. Other request kinds are adapter-defined and pass
    /// through untouched.
    pub value: Value,
}

/// The user dismisses a pending request without an answer; form field
/// validation does not apply.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct UiDismissParams {
    pub session: SessionId,
    pub request: RequestId,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct FlowPauseParams {
    pub session: SessionId,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct FlowResumeParams {
    pub session: SessionId,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ShutdownParams {}

/// Root schema object that pulls every method, event and model type into one
/// generated document. It is not itself sent on the wire.
#[derive(Debug, JsonSchema)]
pub struct ProtocolCatalog {
    pub protocol_version: ProtocolVersion,
    pub limits: Limits,
    pub client_info: ClientInfo,
    pub initialize_params: InitializeParams,
    pub initialize_result: InitializeResult,
    pub session_create_params: SessionCreateParams,
    pub session_create_result: SessionCreateResult,
    pub session_list_params: SessionListParams,
    pub session_list_result: SessionListResult,
    pub models_list_params: ModelsListParams,
    pub models_list_result: ModelsListResult,
    pub model_set_params: ModelSetParams,
    pub effort_set_params: EffortSetParams,
    pub manage_support_params: ManageSupportParams,
    pub manage_support: ManageSupport,
    pub providers_list_params: ProvidersListParams,
    pub providers_list_result: ProvidersListResult,
    pub provider_save_params: ProviderSaveParams,
    pub provider_save_result: ProviderSaveResult,
    pub provider_remove_params: ProviderRemoveParams,
    pub provider_probe_params: ProviderProbeParams,
    pub provider_probe_result: ProviderProbeResult,
    pub model_save_params: ModelSaveParams,
    pub model_save_result: ModelSaveResult,
    pub provider_spec: ProviderSpec,
    pub agents_list_params: AgentsListParams,
    pub agents_list_result: AgentsListResult,
    pub agent_set_params: AgentSetParams,
    pub permission_set_params: PermissionSetParams,
    pub session_attach_params: SessionAttachParams,
    pub attach_history: AttachHistory,
    pub session_fork_params: SessionForkParams,
    pub session_fork_result: SessionForkResult,
    pub session_rewind_params: SessionRewindParams,
    pub session_interrupt_params: SessionInterruptParams,
    pub session_rename_params: SessionRenameParams,
    pub session_delete_params: SessionDeleteParams,
    pub prompt_params: PromptParams,
    pub prompt_result: PromptResult,
    pub session_compact_params: SessionCompactParams,
    pub command_invoke_params: CommandInvokeParams,
    pub command_invoke_result: CommandInvokeResult,
    pub commands_list_params: CommandsListParams,
    pub commands_list_result: CommandsListResult,
    pub skills_list_params: SkillsListParams,
    pub skills_list_result: SkillsListResult,
    pub skill_invoke_params: SkillInvokeParams,
    pub skill_invoke_result: SkillInvokeResult,
    pub skill_save_params: SkillSaveParams,
    pub skill_save_result: SkillSaveResult,
    pub skill_remove_params: SkillRemoveParams,
    pub skill_enabled_params: SkillEnabledParams,
    pub skill_mount_params: SkillMountParams,
    pub skill_spec: SkillSpec,
    pub skill_draft: SkillDraft,
    pub skill_scope: SkillScope,
    pub mcp_list_params: McpListParams,
    pub mcp_list_result: McpListResult,
    pub mcp_apply_params: McpApplyParams,
    pub mcp_apply_result: McpApplyResult,
    pub mcp_server_spec: McpServerSpec,
    pub mcp_state: McpState,
    pub mcp_transport: McpTransport,
    pub mcp_status: McpStatus,
    pub goal_set_params: GoalSetParams,
    pub goal_pause_params: GoalPauseParams,
    pub goal_resume_params: GoalResumeParams,
    pub goal_clear_params: GoalClearParams,
    pub files_complete_params: FilesCompleteParams,
    pub files_complete_result: FilesCompleteResult,
    pub blob_get_params: BlobGetParams,
    pub blob_get_result: BlobGetResult,
    pub blob_put_params: BlobPutParams,
    pub blob_put_result: BlobPutResult,
    pub ui_response_params: UiResponseParams,
    pub ui_dismiss_params: UiDismissParams,
    pub flow_pause_params: FlowPauseParams,
    pub flow_resume_params: FlowResumeParams,
    pub shutdown_params: ShutdownParams,
    pub event_notification: EventNotification,
    pub replay_event: ReplayEvent,
    pub adapter_event: AdapterEvent,
    pub adapter_command: AdapterCommand,
    pub capability_set: CapabilitySet,
    pub response_error: ResponseError,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use tui_model::{SessionStatus, caps};

    #[test]
    fn initialize_result_round_trips_capability_array() {
        let result = InitializeResult {
            protocol: ProtocolVersion::CURRENT,
            adapter: AdapterInfo {
                id: "mock".to_owned(),
                name: "Mock".to_owned(),
                version: "0.1.0".to_owned(),
            },
            capabilities: CapabilitySet::new()
                .with(caps::CHAT_STREAM)
                .with(caps::CHAT_TOOLS),
            limits: Limits::default(),
        };
        let value = serde_json::to_value(&result).unwrap();
        assert_eq!(value["capabilities"], json!(["chat.stream", "chat.tools"]));
        let decoded: InitializeResult = serde_json::from_value(value).unwrap();
        assert_eq!(decoded, result);
    }

    #[test]
    fn prompt_attachments_default_to_absent() {
        let params = PromptParams {
            session: SessionId::new("s-1"),
            text: "看图".to_owned(),
            delivery: PromptDelivery::Steer,
            attachments: Vec::new(),
        };
        let value = serde_json::to_value(&params).unwrap();
        assert_eq!(value.get("attachments"), None, "空附件不进帧");
        let decoded: PromptParams = serde_json::from_value(value).unwrap();
        assert!(decoded.attachments.is_empty());

        let attachment = BlobRef {
            id: "up-0123456789abcdef".to_owned(),
            mime: "image/png".to_owned(),
            size: 1024,
            sha256: "0".repeat(64),
            name: Some("shot.png".to_owned()),
        };
        let with = PromptParams {
            attachments: vec![attachment.clone()],
            ..params
        };
        let value = serde_json::to_value(&with).unwrap();
        assert_eq!(value["attachments"], json!([attachment]));
        let decoded: PromptParams = serde_json::from_value(value).unwrap();
        assert_eq!(decoded, with);
    }

    #[test]
    fn blob_put_chunks_round_trip() {
        let params = BlobPutParams {
            session: SessionId::new("s-1"),
            blob: "up-0123456789abcdef".to_owned(),
            mime: "image/png".to_owned(),
            size: 512 * 1024,
            sha256: "a".repeat(64),
            name: None,
            offset: 256 * 1024,
            bytes_b64: "AAAA".to_owned(),
        };
        let value = serde_json::to_value(&params).unwrap();
        assert_eq!(value.get("name"), None);
        let decoded: BlobPutParams = serde_json::from_value(value).unwrap();
        assert_eq!(decoded, params);

        let last = BlobPutResult { next_offset: None };
        assert_eq!(
            serde_json::to_value(&last).unwrap(),
            json!({}),
            "末块的应答不带 next_offset"
        );
        let more = BlobPutResult {
            next_offset: Some(512 * 1024),
        };
        assert_eq!(
            serde_json::to_value(&more).unwrap(),
            json!({ "next_offset": 524288 })
        );
    }

    #[test]
    fn provider_save_carries_the_key_only_on_the_request() {
        let provider = ProviderSpec {
            id: "local".to_owned(),
            label: "Local".to_owned(),
            protocol: Some("openai".to_owned()),
            base_url: Some("http://127.0.0.1:8080/v1".to_owned()),
            headers: std::collections::BTreeMap::new(),
            has_key: true,
            editable: true,
            removable: true,
            models: Vec::new(),
        };
        let params = ProviderSaveParams {
            provider: provider.clone(),
            api_key: Some("secret".to_owned()),
        };
        let value = serde_json::to_value(&params).unwrap();
        assert_eq!(value["api_key"], "secret");
        assert!(value["provider"].get("api_key").is_none());
        let decoded: ProviderSaveParams = serde_json::from_value(value).unwrap();
        assert_eq!(decoded, params);
    }

    #[test]
    fn provider_probe_defaults_to_no_key() {
        let params: ProviderProbeParams = serde_json::from_value(serde_json::json!({
            "base_url": "http://127.0.0.1:8080/v1"
        }))
        .unwrap();
        assert!(params.api_key.is_none());
        assert!(params.provider.is_none());
        assert!(params.headers.is_empty());
    }

    #[test]
    fn context_blocks_and_system_prompts_decode() {
        let context: tui_model::AdapterEvent = serde_json::from_value(json!({
            "kind": "content_delta",
            "session": "s-1",
            "turn": "t-1",
            "seq": 7,
            "block": {
                "kind": "context",
                "source": "system_reminder",
                "text": "<system-reminder>先读投影</system-reminder>"
            }
        }))
        .unwrap();
        match &context {
            tui_model::AdapterEvent::ContentDelta {
                block: tui_model::ContentBlock::Context { source, text },
                ..
            } => {
                assert_eq!(source, "system_reminder");
                assert!(text.contains("先读投影"));
            }
            other => panic!("期望上下文块，得到 {other:?}"),
        }

        // 来源可以缺席：适配器只报未分类的注入
        let bare: tui_model::AdapterEvent = serde_json::from_value(json!({
            "kind": "content_delta",
            "session": "s-1",
            "turn": "t-1",
            "seq": 8,
            "block": { "kind": "context", "text": "未分类" }
        }))
        .unwrap();
        assert!(matches!(
            bare,
            tui_model::AdapterEvent::ContentDelta {
                block: tui_model::ContentBlock::Context { ref source, .. },
                ..
            } if source.is_empty()
        ));

        let prompt: tui_model::AdapterEvent = serde_json::from_value(json!({
            "kind": "system_prompt",
            "session": "s-1",
            "text": "You are a coding agent"
        }))
        .unwrap();
        assert!(matches!(
            prompt,
            tui_model::AdapterEvent::SystemPrompt { .. }
        ));
        assert_eq!(
            prompt.required_capability(),
            Some(tui_model::caps::CONTEXT_INJECT)
        );
    }

    #[test]
    fn event_envelopes_carry_an_optional_timestamp() {
        let value = json!({
            "seq": 12,
            "at_ms": 1_732_500_000_123u64,
            "event": { "kind": "turn_started", "session": "s-1", "turn": "t-1" }
        });
        let decoded: EventNotification = serde_json::from_value(value.clone()).unwrap();
        assert_eq!(decoded.at_ms, Some(1_732_500_000_123));
        assert_eq!(serde_json::to_value(&decoded).unwrap(), value);

        // 没有时刻也合法：老适配器与历史回放都不必补
        let bare = json!({
            "seq": 12,
            "event": { "kind": "turn_started", "session": "s-1", "turn": "t-1" }
        });
        assert_eq!(
            serde_json::from_value::<EventNotification>(bare.clone())
                .unwrap()
                .at_ms,
            None
        );
        assert_eq!(
            serde_json::to_value(EventNotification::session(
                tui_model::Seq(12),
                serde_json::from_value(bare["event"].clone()).unwrap()
            ))
            .unwrap(),
            bare
        );

        let replay: ReplayEvent = serde_json::from_value(json!({
            "seq": 3,
            "at_ms": 5,
            "event": { "kind": "turn_started", "session": "s-1", "turn": "t-1" }
        }))
        .unwrap();
        assert_eq!(replay.at_ms, Some(5));
    }

    #[test]
    fn session_create_carries_a_session_scoped_mcp_set_only_when_given() {
        let bare: SessionCreateParams =
            serde_json::from_value(json!({ "cwd": "D:/work" })).unwrap();
        assert!(bare.mcp.is_empty());
        assert_eq!(
            serde_json::to_value(&bare).unwrap(),
            json!({ "cwd": "D:/work" }),
            "空集合不进帧"
        );

        let carried = SessionCreateParams {
            cwd: Some("D:/work".to_owned()),
            mcp: vec![tui_model::McpServerSpec {
                id: "probe".to_owned(),
                transport: tui_model::McpTransport::Stdio,
                command: Some("node".to_owned()),
                args: vec!["echo.mjs".to_owned()],
                env: std::collections::BTreeMap::new(),
                url: None,
                headers: std::collections::BTreeMap::new(),
                enabled: true,
            }],
            ..SessionCreateParams::default()
        };
        let value = serde_json::to_value(&carried).unwrap();
        assert_eq!(value["mcp"][0]["id"], "probe");
        assert_eq!(
            serde_json::from_value::<SessionCreateParams>(value).unwrap(),
            carried,
            "带集合时要能整帧回读"
        );
    }

    #[test]
    fn attach_history_serializes_cursor_and_events() {
        let history = AttachHistory {
            session: SessionMeta {
                id: SessionId::new("s-1"),
                title: "one".to_owned(),
                cwd: None,
                status: SessionStatus::Idle,
                updated_at_ms: 0,
                model: None,
                agent: None,
                effort: None,
                permission: None,
            },
            events: Vec::new(),
            next_cursor: Some("42".to_owned()),
        };
        let value = serde_json::to_value(&history).unwrap();
        assert_eq!(value["next_cursor"], "42");
        assert_eq!(value["session"]["id"], "s-1");
        assert_eq!(value["events"], json!([]));
    }
}
