//! Shell-owned state: adapter identity, session table and attention queue.

use std::collections::{BTreeMap, BTreeSet};

use tui_model::{
    AdapterError, AdapterInfo, AgentSpec, CapabilitySet, CommandId, CommandSpec, CompletionItem,
    ErrorCode, GoalState, McpServerSpec, McpState, ModelSpec, PromptDelivery, RequestId,
    ResolvedCapabilities, SessionId, SessionMeta, SessionStatus, SkillSpec, StatusField,
    SubagentState, TodoItem, TurnId, UiRequest, Usage, UsageMode,
};

use crate::attention::AttentionQueue;
use crate::projection::SessionProjection;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Retention {
    Full,
    Summary,
}

/// 适配器发起的全局生命周期提示：挂起或退出请求的文案与配对 id
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LifecycleNotice {
    pub id: String,
    pub title: Option<String>,
    pub text: String,
}

#[derive(Debug, Clone)]
pub struct PendingRequest {
    pub request: UiRequest,
    pub responding: bool,
}

/// 宿主已发出、适配器还没开回合的 `follow_up` 提示词
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueuedPrompt {
    /// 适配器分配的回合 id；回合开始或失败时按它出队
    pub turn: TurnId,
    pub text: String,
    pub delivery: PromptDelivery,
}

/// 最近一次回合的结局；本进程还没见过该会话收尾时为空
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TurnOutcome {
    Completed,
    /// `Cancelled` 单列：打断与正常失败在编排层是两回事
    Cancelled,
    Failed(ErrorCode),
}

/// 状态行 token 浮层的数据。`partial` 只对 `accumulate` 有意义：有已结算
/// 回合没报 usage 时，累计值只覆盖报了的那些回合。
#[derive(Debug, Clone, PartialEq)]
pub struct UsageSummary {
    pub usage: Usage,
    pub partial: bool,
}

#[derive(Debug, Clone)]
pub struct SessionEntry {
    pub meta: SessionMeta,
    pub retention: Retention,
    pub projection: Option<SessionProjection>,
    pub last_seq: tui_model::Seq,
    pub unread: usize,
    pub pending_requests: BTreeMap<RequestId, PendingRequest>,
    pub last_viewed: u64,
    pub gaps: usize,
    pub incomplete: bool,
    /// 历史回放还在路上：投影暂时是空的，不能当成「没有内容」
    pub loading: bool,
    pub todos: Vec<TodoItem>,
    pub subagents: Vec<SubagentState>,
    pub status_fields: Vec<StatusField>,
    /// 适配器声明的 token 统计口径；`None` 时上下文字段保持纯文本
    pub usage_mode: Option<UsageMode>,
    /// `reported` 模式下适配器给的会话累计总量
    pub usage_total: Option<Usage>,
    /// 会话目标整份快照；`None` 表示没有目标。前端只按快照显示，不做推断
    pub goal: Option<GoalState>,
    /// 本回合已经因目标停下发过提醒；回合收尾时不再补 Completion
    pub(crate) goal_stop_notified: bool,
    pub commands: Vec<CommandSpec>,
    /// 本会话可触发的技能元数据；正文在适配器或模型侧，前端不读
    pub skills: Vec<SkillSpec>,
    /// 目录只拉一次：失败或能力被挡住后归零，下次附着再试
    pub(crate) commands_loaded: bool,
    pub(crate) skills_loaded: bool,
    pub completions: Vec<CompletionItem>,
    /// Query that produced `completions`.
    pub completion_query: Option<String>,
    /// Latest completion command; replies to older requests are dropped.
    pub(crate) completion_request: Option<CommandId>,
    /// 连续自动回灌的轮次；用户自己发一条提示词即清零
    pub(crate) rcip_rounds: u8,
    /// 宿主已发出、适配器还没开回合的 `follow_up`，按接受顺序排列
    pub queued: Vec<QueuedPrompt>,
    /// 最近一次回合的结局，由 `turn_completed` / `turn_failed` 维护
    pub last_outcome: Option<TurnOutcome>,
}

impl SessionEntry {
    fn new(meta: SessionMeta, retention: Retention) -> Self {
        Self {
            meta,
            retention,
            projection: None,
            last_seq: tui_model::Seq::ZERO,
            unread: 0,
            pending_requests: BTreeMap::new(),
            last_viewed: 0,
            gaps: 0,
            incomplete: false,
            loading: false,
            todos: Vec::new(),
            subagents: Vec::new(),
            status_fields: Vec::new(),
            usage_mode: None,
            usage_total: None,
            goal: None,
            goal_stop_notified: false,
            commands: Vec::new(),
            skills: Vec::new(),
            commands_loaded: false,
            skills_loaded: false,
            completions: Vec::new(),
            completion_query: None,
            completion_request: None,
            rcip_rounds: 0,
            queued: Vec::new(),
            last_outcome: None,
        }
    }

    /// 按适配器声明的口径给出浮层数据。口径已声明但数据还没到时返回 `None`，
    /// 由 UI 显示破折号；没有口径时连按钮都不画。
    pub fn usage_summary(&self) -> Option<UsageSummary> {
        match self.usage_mode? {
            UsageMode::Reported => self.usage_total.clone().map(|usage| UsageSummary {
                usage,
                partial: false,
            }),
            UsageMode::Accumulate => {
                let projection = self.projection.as_ref()?;
                projection
                    .accumulated_usage()
                    .map(|(usage, partial)| UsageSummary { usage, partial })
            }
            UsageMode::Estimate => {
                let projection = self.projection.as_ref()?;
                projection.estimated_usage().map(|usage| UsageSummary {
                    usage,
                    partial: false,
                })
            }
        }
    }
}

#[derive(Debug, Default)]
pub struct SessionTable {
    entries: BTreeMap<SessionId, SessionEntry>,
    /// 当前可见的对话会话：开对话列即入集合，关列即移出
    attached: BTreeSet<SessionId>,
    view_epoch: u64,
}

impl SessionTable {
    pub fn upsert(&mut self, meta: SessionMeta) {
        self.upsert_with(meta, Retention::Summary);
    }

    pub fn upsert_with(&mut self, meta: SessionMeta, retention: Retention) -> &mut SessionEntry {
        use std::collections::btree_map::Entry;

        let id = meta.id.clone();
        let retention = self
            .entries
            .get(&id)
            .map(|entry| entry.retention)
            .unwrap_or(retention);
        match self.entries.entry(id) {
            Entry::Occupied(mut occupied) => {
                occupied.get_mut().meta = meta;
                occupied.into_mut()
            }
            Entry::Vacant(vacant) => vacant.insert(SessionEntry::new(meta, retention)),
        }
    }

    pub fn ensure(&mut self, id: &SessionId, retention: Retention) -> &mut SessionEntry {
        self.entries.entry(id.clone()).or_insert_with(|| {
            SessionEntry::new(
                SessionMeta {
                    id: id.clone(),
                    title: id.as_str().to_owned(),
                    cwd: None,
                    status: SessionStatus::Idle,
                    updated_at_ms: 0,
                    model: None,
                    agent: None,
                    effort: None,
                    permission: None,
                },
                retention,
            )
        })
    }

    pub fn set_retention(&mut self, id: &SessionId, retention: Retention) -> bool {
        let Some(entry) = self.entries.get_mut(id) else {
            return false;
        };
        entry.retention = retention;
        if retention == Retention::Summary {
            entry.projection = None;
        }
        true
    }

    pub fn mark_viewed(&mut self, id: &SessionId) -> u64 {
        self.view_epoch = self.view_epoch.saturating_add(1);
        if let Some(entry) = self.entries.get_mut(id) {
            entry.last_viewed = self.view_epoch;
        }
        self.view_epoch
    }

    pub fn attach(&mut self, id: &SessionId) -> bool {
        let Some(entry) = self.entries.get_mut(id) else {
            return false;
        };
        entry.retention = Retention::Full;
        entry.unread = 0;
        self.attached.insert(id.clone());
        true
    }

    /// 关掉一列对话：会话移出可见集合，保留策略由调用方按剩下的列重算
    pub fn detach(&mut self, id: &SessionId) -> bool {
        self.attached.remove(id)
    }

    /// 只读视图看着这个会话：投影升到完整档，但不进可见集合
    pub fn watch(&mut self, id: &SessionId) -> bool {
        let Some(entry) = self.entries.get_mut(id) else {
            return false;
        };
        entry.retention = Retention::Full;
        true
    }

    pub fn stop(&mut self, id: &SessionId) {
        self.entries.remove(id);
        self.attached.remove(id);
    }

    pub fn remove(&mut self, id: &SessionId) -> Option<SessionEntry> {
        let removed = self.entries.remove(id);
        self.attached.remove(id);
        removed
    }

    pub fn attached(&self) -> &BTreeSet<SessionId> {
        &self.attached
    }

    pub fn is_attached(&self, id: &SessionId) -> bool {
        self.attached.contains(id)
    }

    pub fn get(&self, id: &SessionId) -> Option<&SessionEntry> {
        self.entries.get(id)
    }

    pub fn get_mut(&mut self, id: &SessionId) -> Option<&mut SessionEntry> {
        self.entries.get_mut(id)
    }

    pub fn iter(&self) -> impl Iterator<Item = &SessionEntry> {
        self.entries.values()
    }

    pub fn iter_mut(&mut self) -> impl Iterator<Item = &mut SessionEntry> {
        self.entries.values_mut()
    }

    pub fn sessions(&self) -> impl Iterator<Item = &SessionId> {
        self.entries.keys()
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Drops projections beyond the retained full-session limit. Every attached
    /// session always stays full; without replay every projection stays full
    /// because a summary could never be rebuilt (PR-4).
    pub fn enforce_retention(
        &mut self,
        keep_full: usize,
        replay_available: bool,
        attached: &BTreeSet<SessionId>,
    ) {
        if !replay_available {
            return;
        }
        let mut full: Vec<(SessionId, u64)> = self
            .entries
            .values()
            .filter(|entry| entry.retention == Retention::Full)
            .filter(|entry| !attached.contains(&entry.meta.id))
            .map(|entry| (entry.meta.id.clone(), entry.last_viewed))
            .collect();
        let full_count = full.len() + attached.len();
        if full_count <= keep_full {
            return;
        }
        full.sort_by_key(|(_, viewed)| *viewed);
        let drop_count = full_count - keep_full;
        for (id, _) in full.into_iter().take(drop_count) {
            if let Some(entry) = self.entries.get_mut(&id) {
                entry.retention = Retention::Summary;
                entry.projection = None;
            }
        }
    }

    pub fn resolve_request(&mut self, session: &SessionId, request: &RequestId) -> bool {
        let Some(entry) = self.entries.get_mut(session) else {
            return false;
        };
        entry.pending_requests.remove(request).is_some()
    }

    pub fn clear_attention_for(&mut self, session: &SessionId) {
        for entry in self.entries.values_mut() {
            if &entry.meta.id == session {
                entry.unread = 0;
            }
        }
    }

    pub fn statuses(&self) -> BTreeSet<SessionStatus> {
        self.entries
            .values()
            .map(|entry| entry.meta.status)
            .collect()
    }
}

#[derive(Debug)]
pub struct AppState {
    pub adapter: AdapterInfo,
    /// 本次连接累计声明过的能力：只用于事件载荷校验，不参与门控（门控见 [`AppState::has`]）
    pub ever_declared: CapabilitySet,
    /// 当前快照的解析结果：所有门控只看有效集
    pub resolved: ResolvedCapabilities,
    pub sessions: SessionTable,
    pub attention: AttentionQueue,
    pub last_error: Option<AdapterError>,
    pub last_notice: Option<String>,
    pub last_command_output: Option<String>,
    /// 当前挂起；全屏加载圈与适配器文案由 UI 呈现
    pub suspend: Option<LifecycleNotice>,
    /// 当前退出确认；确认后走正常退出路径
    pub exit_request: Option<LifecycleNotice>,
    pub adapter_exited: Option<Option<i32>>,
    /// Global model catalog published by `models.list`.
    pub models: Vec<ModelSpec>,
    pub models_loading: bool,
    pub models_loaded: bool,
    /// Global agent catalog published by `agents.list`.
    pub agents: Vec<AgentSpec>,
    pub agents_loading: bool,
    pub agents_loaded: bool,
    /// 目录级技能目录：落地页与没有会话的屏按目录取，会话里仍按会话取
    pub dir_skills: SkillCatalog,
    /// MCP 与技能注入：前端清单与 agent 侧投影
    pub inject: InjectState,
}

/// MCP 与技能注入
///
/// 清单（`mcp`、`roots`）是前端意图，由 app 从配置装载后下发，shell 只在内存里
/// 持有；`mcp_state` 是适配器报回来的投射，只覆盖注入过的那一份。命令在途时
/// `inflight` 记数，失败落在 `error` 供 UI 就地显示
#[derive(Debug, Default, Clone)]
pub struct InjectState {
    /// 要注入的 MCP 集合，按 `id` 升序；不在里面的即从适配器那一份撤掉
    pub mcp: Vec<McpServerSpec>,
    /// 要挂载的技能根，按路径升序
    pub roots: Vec<String>,
    /// 适配器报回来的连接状态，按 `id` 升序
    pub mcp_state: Vec<McpState>,
    /// 最近一次注入失败；成功后清空
    pub error: Option<AdapterError>,
    pub(crate) inflight: u32,
    /// 这一份能力快照下已经发过一轮对齐；清单或能力变了就归零
    pub(crate) applied: bool,
}

impl InjectState {
    /// 有注入命令在途
    pub fn awaiting(&self) -> bool {
        self.inflight > 0
    }

    /// 清单整体换掉：排一遍让对齐结果稳定可比。返回是否真的变了，
    /// 同一份清单重放不算变化；变了就要重新对齐
    pub fn set_catalog(&mut self, mut mcp: Vec<McpServerSpec>, mut roots: Vec<String>) -> bool {
        mcp.sort_by(|left, right| left.id.cmp(&right.id));
        roots.sort();
        if self.mcp == mcp && self.roots == roots {
            return false;
        }
        self.mcp = mcp;
        self.roots = roots;
        self.applied = false;
        true
    }
}

/// 目录级技能目录的内容与请求状态
///
/// `skills` 只属于最近一次请求的那个目录：换目录时先清空，旧目录的列表不会
/// 被当成新目录的内容。`attempted` 记住这个目录，失败后不再自动重试，要等
/// 一次强制刷新
#[derive(Debug, Default, Clone)]
pub struct SkillCatalog {
    pub skills: Vec<SkillSpec>,
    /// 最近一次请求的目录；外层空表示还没发过请求，内层 `None` 表示程序 cwd
    attempted: Option<Option<String>>,
    pub(crate) request: Option<CommandId>,
}

impl SkillCatalog {
    /// 还没为 `cwd` 发过请求（含换过目录）：该补一次。失败后不再自动重试，
    /// 只有强制刷新才发
    pub fn stale(&self, cwd: Option<&str>) -> bool {
        !self.targets(cwd)
    }

    /// 最近一次请求是否就是 `cwd`
    fn targets(&self, cwd: Option<&str>) -> bool {
        self.attempted
            .as_ref()
            .is_some_and(|dir| dir.as_deref() == cwd)
    }

    /// 请求换到别的目录：旧目录的列表留着只会被误认成新目录的
    pub(crate) fn retarget(&mut self, cwd: Option<&str>) {
        if !self.targets(cwd) {
            self.skills.clear();
        }
        self.attempted = Some(cwd.map(str::to_owned));
    }
}

impl AppState {
    pub fn new(adapter: AdapterInfo, capabilities: CapabilitySet) -> Self {
        Self {
            adapter,
            ever_declared: capabilities.clone(),
            resolved: ResolvedCapabilities::resolve(&capabilities),
            sessions: SessionTable::default(),
            attention: AttentionQueue::default(),
            last_error: None,
            last_notice: None,
            last_command_output: None,
            suspend: None,
            exit_request: None,
            adapter_exited: None,
            models: Vec::new(),
            models_loading: false,
            models_loaded: false,
            agents: Vec::new(),
            agents_loading: false,
            agents_loaded: false,
            dir_skills: SkillCatalog::default(),
            inject: InjectState::default(),
        }
    }

    /// 有效集查询：UI 与前端的所有能力门控都走这里
    pub fn has(&self, capability: &str) -> bool {
        self.resolved.has(capability)
    }

    /// 能力快照变化：累计声明，重算有效集与诊断。注入面按新快照重放一轮
    pub fn replace_capabilities(&mut self, capabilities: CapabilitySet) {
        for id in capabilities.iter() {
            self.ever_declared.insert(id);
        }
        self.resolved = ResolvedCapabilities::resolve(&capabilities);
        self.inject.applied = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn meta(id: &str) -> SessionMeta {
        SessionMeta {
            id: SessionId::new(id),
            title: id.to_owned(),
            cwd: None,
            status: SessionStatus::Idle,
            updated_at_ms: 0,
            model: None,
            agent: None,
            effort: None,
            permission: None,
        }
    }

    #[test]
    fn sessions_attach_and_stop() {
        let mut table = SessionTable::default();
        let session = SessionId::new("s-1");
        table.upsert(meta("s-1"));
        assert!(table.attach(&session));
        assert!(table.is_attached(&session));
        assert!(matches!(
            table.get(&session).unwrap().retention,
            Retention::Full
        ));
        table.stop(&session);
        assert!(table.attached().is_empty());
        assert!(table.is_empty());
    }

    #[test]
    fn detaching_one_session_leaves_the_others_visible() {
        let mut table = SessionTable::default();
        for id in ["s-1", "s-2"] {
            table.upsert(meta(id));
            table.attach(&SessionId::new(id));
        }
        assert_eq!(table.attached().len(), 2);
        assert!(table.detach(&SessionId::new("s-1")));
        assert_eq!(
            table
                .attached()
                .iter()
                .map(SessionId::as_str)
                .collect::<Vec<_>>(),
            ["s-2"]
        );
        assert!(!table.detach(&SessionId::new("s-1")), "已经不在集合里");
    }

    #[test]
    fn retention_keeps_every_attached_and_drops_lru() {
        let mut table = SessionTable::default();
        for id in ["s-1", "s-2", "s-3", "s-4", "s-5", "s-6"] {
            let session = SessionId::new(id);
            table.upsert(meta(id));
            table.set_retention(&session, Retention::Full);
            table.mark_viewed(&session);
        }
        // 两个可见会话都恒 Full，超额的从头掉
        let attached: BTreeSet<SessionId> =
            ["s-5", "s-6"].into_iter().map(SessionId::new).collect();
        for session in &attached {
            table.attach(session);
        }
        table.enforce_retention(5, true, &attached);
        assert_eq!(
            table
                .iter()
                .filter(|entry| entry.retention == Retention::Full)
                .count(),
            5
        );
        assert!(table.get(&SessionId::new("s-1")).unwrap().retention == Retention::Summary);
        assert!(table.get(&SessionId::new("s-2")).unwrap().retention == Retention::Full);
        for session in &attached {
            assert_eq!(
                table.get(session).unwrap().retention,
                Retention::Full,
                "可见会话不许降档"
            );
        }
    }
}
