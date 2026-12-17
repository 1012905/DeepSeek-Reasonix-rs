//! L0 方法的参数与结果
//!
//! 与主仓库 `crates/protocol/src/methods.rs` 同名同形；桥只实现其中一部分

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::model::{
    AgentSpec, CommandSpec, McpServerSpec, ModelSpec, ReplayEvent, RequestId, SessionId,
    SessionMeta, TurnId,
};
use super::rpc::{ClientInfo, Limits, ProtocolVersion};

pub mod method {
    pub const INITIALIZE: &str = "initialize";
    pub const SHUTDOWN: &str = "shutdown";
    pub const SESSION_CREATE: &str = "session.create";
    pub const SESSION_LIST: &str = "session.list";
    pub const MODELS_LIST: &str = "models.list";
    pub const MODEL_SET: &str = "model.set";
    pub const EFFORT_SET: &str = "effort.set";
    pub const AGENTS_LIST: &str = "agents.list";
    pub const AGENT_SET: &str = "agent.set";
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
    pub const FILES_COMPLETE: &str = "files.complete";
    pub const BLOB_GET: &str = "blob.get";
    pub const BLOB_PUT: &str = "blob.put";
    pub const UI_RESPONSE: &str = "ui.response";
    pub const UI_DISMISS: &str = "ui.dismiss";
    pub const FLOW_PAUSE: &str = "flow.pause";
    pub const FLOW_RESUME: &str = "flow.resume";
    pub const EVENT: &str = "event";
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InitializeParams {
    pub protocol: ProtocolVersion,
    pub client: ClientInfo,
    pub limits: Limits,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InitializeResult {
    pub protocol: ProtocolVersion,
    pub adapter: super::model::AdapterInfo,
    pub capabilities: super::model::CapabilitySet,
    pub limits: Limits,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SessionCreateParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// 会话级 MCP 集合；需要 `mcp.session`，缺省表示跟随 agent 已有集合
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mcp: Vec<McpServerSpec>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionCreateResult {
    pub session: SessionMeta,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionListParams {}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionListResult {
    pub sessions: Vec<SessionMeta>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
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

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AttachHistory {
    pub session: SessionMeta,
    pub events: Vec<ReplayEvent>,
    pub next_cursor: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionInterruptParams {
    pub session: SessionId,
    /// 为真时保留排队回合；缺省清空
    #[serde(default)]
    pub keep_queue: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionRenameParams {
    pub session: SessionId,
    pub title: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionDeleteParams {
    pub session: SessionId,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PromptParams {
    pub session: SessionId,
    pub text: String,
    pub delivery: super::model::PromptDelivery,
    /// 上行附件引用；字节已经由 `blob.put` 推到适配器
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<super::model::BlobRef>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PromptResult {
    pub turn: TurnId,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ModelsListResult {
    pub models: Vec<ModelSpec>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ModelSetParams {
    pub session: SessionId,
    pub model: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EffortSetParams {
    pub session: SessionId,
    pub effort: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AgentsListResult {
    pub agents: Vec<AgentSpec>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AgentSetParams {
    pub session: SessionId,
    pub agent: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CommandsListParams {
    pub session: SessionId,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CommandsListResult {
    pub commands: Vec<CommandSpec>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CommandInvokeParams {
    pub session: SessionId,
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CommandInvokeResult {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BlobGetParams {
    pub session: SessionId,
    pub blob: String,
    pub offset: u64,
    pub max_bytes: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BlobGetResult {
    pub bytes_b64: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_offset: Option<u64>,
}

/// 前端把整份字节按块推上来；末块到齐后适配器核对总长与 sha256
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BlobPutParams {
    pub session: SessionId,
    pub blob: String,
    pub mime: String,
    pub size: u64,
    pub sha256: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub offset: u64,
    pub bytes_b64: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlobPutResult {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_offset: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UiResponseParams {
    pub session: SessionId,
    pub request: RequestId,
    pub value: Value,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UiDismissParams {
    pub session: SessionId,
    pub request: RequestId,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FlowPauseParams {
    pub session: SessionId,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FlowResumeParams {
    pub session: SessionId,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShutdownParams {}
