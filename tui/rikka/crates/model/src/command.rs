//! 适配器命令、应答与其目录条目

use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::content::BlobRef;
use crate::error::AdapterError;
use crate::event::ReplayEvent;
use crate::ids::{CommandId, RequestId, SessionId, TurnId};
use crate::manage::{ManageSupport, ProviderProbeResult, ProviderSpec};
use crate::mcp::{McpServerSpec, McpState, SkillDraft, SkillScope};
use crate::session::{AgentSpec, ModelSpec, SessionMeta};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum PromptDelivery {
    Steer,
    FollowUp,
    Interrupt,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum AdapterCommand {
    CreateSession {
        cwd: Option<String>,
        model: Option<String>,
        agent: Option<String>,
        /// 只作用于这次新建；缺省表示跟随默认档
        #[serde(default, skip_serializing_if = "Option::is_none")]
        effort: Option<String>,
        /// 会话级 MCP 集合；只有声明了 `mcp.session` 的适配器才收，空表示跟随
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        mcp: Vec<McpServerSpec>,
    },
    ListSessions,
    ListModels,
    ListAgents,
    AttachSession {
        session: SessionId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cursor: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        limit: Option<u32>,
        /// 会话级 MCP 集合；恢复未载入的会话时按它重连。已载入的会话忽略
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        mcp: Vec<McpServerSpec>,
    },
    /// 分叉出新会话，历史截到 `at` 这一轮为止并包含该轮
    /// 应答是新会话的元数据；新会话的历史由适配器准备，前端随后照常 `attach`
    ForkSession {
        session: SessionId,
        at: TurnId,
    },
    /// 回退到 `at` 这一轮之前：删除该轮及之后的全部回合，保留更早的历史。
    /// 应答为 `null`；真正的删除结果由 `session_rewound` 事件确认
    RewindSession {
        session: SessionId,
        at: TurnId,
    },
    /// 打断当前回合：停止正在跑的执行，会话保留并回到空闲。
    /// `keep_queue` 为真时保留排队中的 `follow_up`，需要
    /// `sessions.interrupt_keep_queue`
    InterruptSession {
        session: SessionId,
        #[serde(default, skip_serializing_if = "is_false")]
        keep_queue: bool,
    },
    Prompt {
        session: SessionId,
        text: String,
        delivery: PromptDelivery,
        /// 随回合送出的附件；字节已由 `blob.put` 推到适配器，这里只带引用
        attachments: Vec<BlobRef>,
    },
    /// 压缩会话上下文。应答为 `null`；适配器随后发 `compaction` 事件推进状态
    CompactSession {
        session: SessionId,
        delivery: PromptDelivery,
    },
    CommandInvoke {
        session: SessionId,
        command: String,
        args: Vec<String>,
    },
    /// 设定或替换会话目标。应答为 `null`，生效结果由 `goal` 事件回传；
    /// `token_budget` 只有声明了 `goal.budget` 的适配器才收
    GoalSet {
        session: SessionId,
        objective: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        token_budget: Option<u64>,
    },
    GoalPause {
        session: SessionId,
    },
    GoalResume {
        session: SessionId,
    },
    GoalClear {
        session: SessionId,
    },
    ListCommands {
        session: SessionId,
    },
    /// 列出技能。`session` 有值时按会话，cwd 由会话状态给出；没有会话时按
    /// `cwd`，缺省表示适配器自己的 cwd。应答只是元数据，正文由模型侧自己加载
    ListSkills {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        session: Option<SessionId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cwd: Option<String>,
    },
    /// 触发一次技能。`text` 是附带的用户任务，允许为空串（只加载技能）；
    /// 应答是这次回合的标识，回合语义与 `prompt` 一致
    InvokeSkill {
        session: SessionId,
        skill: String,
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        delivery: Option<PromptDelivery>,
    },
    /// 注入面：列 agent 侧的 MCP 集合与状态，只覆盖前端注入过的那一份
    ListMcp,
    /// 把前端清单整份对齐到 agent：不在 `servers` 里的即从自己那一份撤掉。
    /// 差异基线是适配器自己的记账，不是 agent 侧列表
    ApplyMcp {
        servers: Vec<McpServerSpec>,
    },
    /// 新建或覆盖一个注入的技能；`name` 已存在时覆盖描述与正文
    SaveSkill {
        skill: SkillDraft,
    },
    /// 删掉前端注入过的技能；agent 自带的技能一律拒绝
    RemoveSkill {
        name: String,
    },
    SetSkillEnabled {
        name: String,
        enabled: bool,
    },
    /// 把技能根注册给 agent 或注销；同一路径重复挂载是幂等的
    MountSkill {
        path: String,
        mounted: bool,
    },
    SetModel {
        session: SessionId,
        model: String,
    },
    SetAgent {
        session: SessionId,
        agent: String,
    },
    /// 会话内切权限档位，取值来自 `SessionMeta.permission.modes` 的某一项；
    /// 应答为 `null`，生效结果由 `session_updated` 的 `permission` 确认
    SetPermission {
        session: SessionId,
        mode: String,
    },
    /// 会话内切思考等级，取值来自该模型 [`ModelSpec::efforts`] 的某一项；
    /// 应答为 `null`，生效结果由 `session_updated` 的 `effort` 确认
    SetEffort {
        session: SessionId,
        effort: String,
    },
    /// 管理面能力：供应商/模型各自哪些字段可改、能做哪些操作
    ManageSupport,
    ListProviders,
    /// 新建或修改一条供应商；`api_key` 只写不回读，缺省表示保持原密钥
    SaveProvider {
        provider: ProviderSpec,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        api_key: Option<String>,
    },
    RemoveProvider {
        id: String,
    },
    /// 用草稿参数探测端点并返回候选模型，不落配置
    ProbeProvider {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        provider: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        protocol: Option<String>,
        base_url: String,
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        headers: BTreeMap<String, String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        api_key: Option<String>,
    },
    /// 没有供应商概念的适配器编辑单条模型元数据
    SaveModel {
        model: ModelSpec,
    },
    CompleteFiles {
        session: SessionId,
        query: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        limit: Option<u32>,
    },
    GetBlob {
        session: SessionId,
        blob: String,
        offset: u64,
        max_bytes: u32,
    },
    /// 上传一块用户附件字节；全部到齐后 `prompt` 才能引用这个 blob
    PutBlob {
        session: SessionId,
        blob: String,
        mime: String,
        size: u64,
        sha256: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
        offset: u64,
        bytes: Vec<u8>,
    },
    RenameSession {
        session: SessionId,
        title: String,
    },
    DeleteSession {
        session: SessionId,
    },
    RespondRequest {
        session: SessionId,
        request: RequestId,
        value: Value,
    },
    /// 用户放弃这条请求：不带答案。拒绝或取消由适配器按自己的协议决定
    DismissRequest {
        session: SessionId,
        request: RequestId,
    },
    PauseSession {
        session: SessionId,
    },
    ResumeSession {
        session: SessionId,
    },
    Shutdown,
}

/// One command handed to the adapter transport, tagged with a shell-assigned
/// correlation id.
#[derive(Debug, Clone, PartialEq)]
pub struct AdapterRequest {
    pub id: CommandId,
    pub command: AdapterCommand,
}

/// Typed result of one [`AdapterRequest`]. Transport- and protocol-level
/// failures stay distinguishable from successful null results.
#[derive(Debug, Clone, PartialEq)]
pub enum AdapterReply {
    SessionList(Vec<SessionMeta>),
    ModelList(Vec<ModelSpec>),
    AgentList(Vec<AgentSpec>),
    ManageSupport(ManageSupport),
    ProviderList(Vec<ProviderSpec>),
    ProviderSaved(ProviderSpec),
    ProviderRemoved,
    ProviderProbe(ProviderProbeResult),
    ModelSaved(ModelSpec),
    SessionCreated(SessionMeta),
    History {
        session: SessionMeta,
        events: Vec<ReplayEvent>,
        next_cursor: Option<String>,
    },
    PromptAccepted(TurnId),
    CommandOutput(Option<String>),
    CommandList(Vec<CommandSpec>),
    SkillList(Vec<SkillSpec>),
    SkillInvoked(TurnId),
    /// `mcp.list` 的投影
    McpList(Vec<McpState>),
    /// `mcp.apply` 对齐后的投影：连不上的也在里面，状态为失败
    McpApplied(Vec<McpState>),
    /// `skill.save` 回写后的元数据；内容以 `skills.list` 为准
    SkillSaved(SkillSpec),
    FileCompletions(Vec<CompletionItem>),
    BlobChunk {
        bytes: Vec<u8>,
        next_offset: Option<u64>,
    },
    /// `blob.put` 的应答；`next_offset` 缺省表示整份收齐并核对通过
    BlobPut {
        next_offset: Option<u64>,
    },
    Done,
    Failed(AdapterError),
    TimedOut(String),
}

/// One blob chunk with the request context needed by the media layer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlobChunk {
    pub session: SessionId,
    pub blob: String,
    pub offset: u64,
    pub bytes: Vec<u8>,
    pub next_offset: Option<u64>,
}

/// One accepted `blob.put` chunk with the request context needed by the upload layer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlobPutAck {
    pub session: SessionId,
    pub blob: String,
    pub offset: u64,
    pub next_offset: Option<u64>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct AdapterReplyEnvelope {
    pub id: CommandId,
    pub reply: AdapterReply,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct CommandSpec {
    pub name: String,
    pub description: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub args_hint: Option<String>,
}

/// 一个可触发的技能。`name` 是用户输入 `/skill:<name>` 时写的那一段，
/// 正文与来源都在适配器手里，前端只拿来说明与补全
///
/// `scope`/`enabled`/`path`/`injected` 是注入管理面用的元数据，适配器报得出
/// 才填；只做补全的消费者不看它们
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SkillSpec {
    pub name: String,
    /// 补全与列举的说明行；空串合法
    pub description: String,
    /// 何时该用；有则追加在说明之后
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub when_to_use: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<SkillScope>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    /// 由 rikka-tui 注入的那一份；缺省省略表示 agent 自带，不归前端管
    #[serde(default, skip_serializing_if = "is_false")]
    pub injected: bool,
    /// 技能文件所在路径；排障用，适配器报得出才填
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
}

fn is_false(value: &bool) -> bool {
    !*value
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum CompletionKind {
    File,
    Directory,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct CompletionItem {
    pub value: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    pub kind: CompletionKind,
}
