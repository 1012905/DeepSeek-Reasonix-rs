//! 编排宿主：把 `tui-orch` 的核心接到 shell、adapter 与传统 UI 循环之间
//!
//! 读会话状态走 [`ShellRead`] 端口；写动作从 [`OrchEffect`] 变成 shell 命令，
//! 应答与事件再送回核心。worktree 与分支目录走外部执行器，避免在 UI 线程里起 git。
//! 效果一律由宿主就地执行，返回的 [`OrchOutput`] 只剩应答与事件

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::{Path, PathBuf};

use serde_json::json;
use tui_model::{
    AdapterEvent, AdapterReply, AdapterReplyEnvelope, AdapterRequest, CommandId, CompactionStatus,
    SessionId, SessionMeta, SessionStatus,
};
use tui_orch::{
    BranchCatalog, BranchCatalogState, Caller, EffectOutcome, FailureCode, ItemContent, ItemId,
    ItemKind, ItemNode, LastOutcome, OrchCore, OrchEffect, OrchEvent, OrchFailure, OrchOutput,
    OrchPolicy, OrchRequest, OrchResponse, PendingFact, QueuedFact, RetentionKind, SessionFacts,
    SessionRead, SessionState, SpawnId, Truncate, TurnNode, TurnRange, WorktreeMode,
};
use tui_rcip::{CallResult, Status};
use tui_shell::{
    HostCallResult, Retention, Shell, ShellChange, ShellError, TranscriptItem, TurnOutcome,
    TurnStatus, user_message_text,
};

use crate::orch::blocking::{Blocking, Closed};

/// worktree 副作用的外部执行器；真实实现放在 `orch/worktree`，测试可注入假实现
pub trait WorktreeExecutor {
    /// 提交一次准备作业；队列满或已关闭要立刻回错，不能静默丢弃
    fn submit(
        &mut self,
        request: u64,
        dir: PathBuf,
        spec: tui_orch::WorktreeSpec,
    ) -> Result<(), OrchFailure>;
    fn try_result(&mut self) -> Option<(u64, Result<PathBuf, OrchFailure>)>;
}

/// 分支目录的后台读取；真实实现放在 `orch/catalog`，测试可注入假实现
pub trait BranchReader {
    /// 排一次读取；队列满或已关闭返回 false，调用方下次重试
    fn submit(&mut self, dir: &Path) -> bool;
    /// 收回读取结果；只会是落地状态，不会是 `Loading`
    fn try_result(&mut self) -> Option<(PathBuf, BranchCatalogState)>;
}

/// 已提交给执行器的 worktree 作业：仓库目录 + 原来的效果
struct WorktreeJob {
    dir: PathBuf,
    effect: OrchEffect,
}

/// 一条待投递的编排通知：收件人固定是会话，UI 调用者不投递
#[derive(Debug, Clone)]
pub enum OrchNotice {
    /// 内核事件：收件人已按路由表解析出来
    Event {
        recipient: SessionId,
        event: OrchEvent,
    },
    /// 阻塞派遣的最终结果：回填发起它的宿主调用，窗口收齐后一起交付
    BlockingResult {
        recipient: SessionId,
        spawn: SpawnId,
        result: HostCallResult,
    },
    /// 写效果异步失败；`tool` 是发起它的 RCIP 工具名
    EffectFailed {
        recipient: SessionId,
        tool: &'static str,
        session: SessionId,
        failure: OrchFailure,
    },
}

impl OrchNotice {
    pub fn recipient(&self) -> &SessionId {
        match self {
            Self::Event { recipient, .. }
            | Self::BlockingResult { recipient, .. }
            | Self::EffectFailed { recipient, .. } => recipient,
        }
    }
}

/// 派遣发起方与对应的宿主调用；没有调用 id 的派遣结果仍按事件注入
#[derive(Debug, Clone)]
struct SpawnCaller {
    recipient: SessionId,
    call: Option<String>,
}

/// 已发出、等应答的 shell 命令 → 效果与发起它的直接工具
struct PendingEffect {
    effect: OrchEffect,
    /// `send` / `interrupt` / `respond`：异步失败要发通知
    direct: Option<DirectCall>,
}

/// 由 RCIP 直接发起的写效果；同步失败折回工具结果，异步失败通知发起会话
#[derive(Debug, Clone)]
struct DirectCall {
    /// 发起这次调用的会话：通知的收件人
    caller: SessionId,
    /// 被操作的会话：只出现在通知正文里
    session: SessionId,
    tool: &'static str,
}

pub struct OrchHost {
    core: OrchCore,
    /// 已发出、等应答的 shell 命令 → 原来的效果
    pending: BTreeMap<CommandId, PendingEffect>,
    /// 补历史在途：会话 → 等这个结果的 LoadSession 效果数
    loads: BTreeMap<SessionId, usize>,
    /// 已提交给执行器的 worktree 请求 → 仓库目录与原效果
    worktrees: BTreeMap<u64, WorktreeJob>,
    next_worktree: u64,
    executor: Box<dyn WorktreeExecutor>,
    /// 分支目录快照，按读过的仓库目录存；没读过的目录不在表里
    branches: BTreeMap<PathBuf, BranchCatalogState>,
    /// 已排给读取器的目录，同一目录只排一次
    branch_reads: BTreeSet<PathBuf>,
    branch_reader: Box<dyn BranchReader>,
    /// 派遣发起方：`spawned` / `spawn_failed` 按它路由
    spawn_callers: BTreeMap<SpawnId, SpawnCaller>,
    /// 本次 `handle` 是 RCIP 的 `agent_spawn`：宿主调用 id 在受理时消费
    pending_spawn_call: Option<String>,
    /// 阻塞窗口：结果未定期间发起会话的注入先扣住
    blocking: Blocking,
    /// 等上下文就绪的调用者：目标会话 → 发起 `view` 的会话
    view_callers: BTreeMap<SessionId, BTreeSet<SessionId>>,
    /// 这一轮攒下的通知，由投递端取走
    notices: Vec<OrchNotice>,
    /// 直接写效果的同步失败，由 RCIP 执行器取走
    effect_failures: Vec<OrchFailure>,
}

impl OrchHost {
    pub fn new(
        policy: OrchPolicy,
        executor: Box<dyn WorktreeExecutor>,
        branch_reader: Box<dyn BranchReader>,
    ) -> Self {
        Self {
            core: OrchCore::new(policy),
            pending: BTreeMap::new(),
            loads: BTreeMap::new(),
            worktrees: BTreeMap::new(),
            next_worktree: 0,
            executor,
            branches: BTreeMap::new(),
            branch_reads: BTreeSet::new(),
            branch_reader,
            spawn_callers: BTreeMap::new(),
            pending_spawn_call: None,
            blocking: Blocking::default(),
            view_callers: BTreeMap::new(),
            notices: Vec::new(),
            effect_failures: Vec::new(),
        }
    }

    /// 记一份分支目录；`catalog` 由 app 用 `tui_fs::git::catalog` 读出来
    pub fn remember_branches(&mut self, dir: &Path, catalog: BranchCatalog) {
        self.branches
            .insert(dir.to_path_buf(), BranchCatalogState::Ready(catalog));
    }

    /// 收读取器的结果；失败也留一份，让下一次 `catalog` 能把原因报出去
    pub fn drain_branches(&mut self) {
        while let Some((dir, state)) = self.branch_reader.try_result() {
            self.branch_reads.remove(&dir);
            // 已有可用快照时，一次读失败不该把它降级成 `catalog_failed`
            let stale = matches!(state, BranchCatalogState::Failed(_))
                && matches!(
                    self.cached_branches(&dir),
                    Some(BranchCatalogState::Ready(_) | BranchCatalogState::NotRepo)
                );
            if !stale {
                self.branches.insert(dir, state);
            }
        }
    }

    /// 目录还没有稳定快照就排一次后台读取；读失败只回报一次，之后重新读
    fn ensure_branches(&mut self, repo: &Path) {
        match self.cached_branches(repo) {
            Some(BranchCatalogState::Ready(_) | BranchCatalogState::NotRepo) => return,
            Some(BranchCatalogState::Failed(_)) => {
                self.branches.retain(|dir, state| {
                    !(repo.starts_with(dir) && matches!(state, BranchCatalogState::Failed(_)))
                });
            }
            Some(BranchCatalogState::Loading) | None => {}
        }
        if !self.branch_reads.insert(repo.to_path_buf()) {
            return;
        }
        if !self.branch_reader.submit(repo) {
            // 队列满：不记在途，下一次请求再排
            self.branch_reads.remove(repo);
        }
    }

    fn cached_branches(&self, repo: &Path) -> Option<BranchCatalogState> {
        self.branches
            .iter()
            .filter(|(dir, _)| repo.starts_with(dir))
            .max_by_key(|(dir, _)| dir.components().count())
            .map(|(_, state)| state.clone())
    }

    /// 新建 worktree 会多一条本地分支：有快照就补上，别让下一次 `catalog` 看旧集合
    fn remember_created_branch(&mut self, job: &WorktreeJob) {
        let OrchEffect::Worktree { spec, .. } = &job.effect else {
            return;
        };
        if spec.mode != WorktreeMode::New {
            return;
        }
        let Some((_, state)) = self
            .branches
            .iter_mut()
            .filter(|(dir, _)| job.dir.starts_with(dir))
            .max_by_key(|(dir, _)| dir.components().count())
        else {
            return;
        };
        let BranchCatalogState::Ready(catalog) = state else {
            return;
        };
        if !catalog.local.iter().any(|local| local == &spec.branch) {
            catalog.local.push(spec.branch.clone());
            catalog.local.sort_unstable();
        }
    }

    /// RCIP 工具调用入口：`agent_spawn` 带上宿主调用 id，派遣收尾时回填成结果
    pub fn handle_tool_call(
        &mut self,
        caller: &Caller,
        request: OrchRequest,
        call: &str,
        shell: &mut Shell,
        send: &mut dyn FnMut(AdapterRequest),
    ) -> OrchOutput {
        self.pending_spawn_call = Some(call.to_owned());
        let output = self.handle(caller, request, shell, send);
        self.pending_spawn_call = None;
        output
    }

    /// 阻塞窗口；投递端在结果未定时把事件与后续结果扣进窗口
    pub fn blocking_open(
        &mut self,
        session: &SessionId,
        spawns: Vec<SpawnId>,
        results: Vec<HostCallResult>,
    ) {
        self.blocking.open(session, spawns, results);
    }

    pub fn blocking_is_open(&self, session: &SessionId) -> bool {
        self.blocking.is_open(session)
    }

    /// 这条派遣是否属于当前窗口；打断后的迟到结果不算
    pub fn blocking_owns(&self, session: &SessionId, spawn: SpawnId) -> bool {
        self.blocking.owns(session, spawn)
    }

    pub fn blocking_push_results(&mut self, session: &SessionId, results: Vec<HostCallResult>) {
        self.blocking.push_results(session, results);
    }

    pub fn blocking_enqueue(&mut self, session: &SessionId, notice: OrchNotice) {
        self.blocking.enqueue(session, notice);
    }

    pub fn blocking_complete(
        &mut self,
        session: &SessionId,
        spawn: SpawnId,
        result: HostCallResult,
    ) -> Option<Closed> {
        self.blocking.complete(session, spawn, result)
    }

    pub fn blocking_forget(&mut self, session: &SessionId) {
        self.blocking.forget(session);
    }

    /// 用户打断阻塞：关闭窗口，扣住的注入交还调用方放行
    pub fn blocking_interrupt(&mut self, session: &SessionId) -> Option<Vec<OrchNotice>> {
        self.blocking.interrupt(session)
    }

    /// 会话正跑着一回合：注入先扣住，等本回合回灌一起交付
    pub fn hold_notice(&mut self, session: &SessionId, notice: OrchNotice) {
        self.blocking.hold(session, notice);
    }

    /// 取走扣住的注入；本回合没有结果要回灌时由投递端单独放行
    pub fn take_held_notices(&mut self, session: &SessionId) -> Vec<OrchNotice> {
        self.blocking.take_held(session)
    }

    /// 还扣着注入的会话
    pub fn held_sessions(&self) -> Vec<SessionId> {
        self.blocking.held_sessions()
    }

    /// 处理一次宿主接口调用，并就地执行它产出的效果
    pub fn handle(
        &mut self,
        caller: &Caller,
        request: OrchRequest,
        shell: &mut Shell,
        send: &mut dyn FnMut(AdapterRequest),
    ) -> OrchOutput {
        let catalog_repo = match &request {
            OrchRequest::Catalog {
                repo: Some(repo), ..
            } => Some(repo.clone()),
            _ => None,
        };
        let spawn_request = matches!(request, OrchRequest::Spawn(_));
        let view_target = match &request {
            OrchRequest::View { session, .. } => Some(session.clone()),
            _ => None,
        };
        // 直接写效果只在会话调用时打标：UI 的失败由 UI 自己提示，不发通知
        let direct = caller
            .session()
            .and_then(|caller| direct_call(caller, &request));
        let mut output = {
            let read = ShellRead {
                shell,
                branches: &self.branches,
            };
            self.core.handle(caller, request, &read)
        };
        // 收件人要在效果执行前登记：首回合事件可能紧跟着应答回来
        if let Some(caller) = caller.session() {
            match &output.response {
                Ok(OrchResponse::Spawned { spawn }) if spawn_request => {
                    self.spawn_callers.insert(
                        *spawn,
                        SpawnCaller {
                            recipient: caller.clone(),
                            call: self.pending_spawn_call.take(),
                        },
                    );
                }
                Ok(OrchResponse::View(tree)) if tree.loading => {
                    if let Some(target) = &view_target
                        && self.awaits_view_ready(target, &output.effects)
                    {
                        self.view_callers
                            .entry(target.clone())
                            .or_default()
                            .insert(caller.clone());
                    }
                }
                _ => {}
            }
        }
        // 分支目录没读过：这次先回 `branches_loading`，随后排后台读取
        if let Some(repo) = &catalog_repo {
            self.ensure_branches(repo);
        }
        let effects = std::mem::take(&mut output.effects);
        let events = self.execute_effects(effects, shell, send, direct.as_ref());
        output.events.extend(events);
        self.collect_events(&output.events);
        output
    }

    /// 这个会话会不会在补历史收尾时收到 `ViewReady`：本次 `view` 排了补历史，
    /// 或者别的 `view` 已经排着。UI 自己的 attach 只让 `loading` 为真，不发事件
    fn awaits_view_ready(&self, target: &SessionId, effects: &[OrchEffect]) -> bool {
        self.loads.contains_key(target)
            || effects.iter().any(
                |effect| matches!(effect, OrchEffect::LoadSession { session } if session == target),
            )
    }

    /// 已应用到 shell 的事件喂给核心；事件只留在宿主，不投递 UI
    pub fn observe_applied(&mut self, event: &AdapterEvent, shell: &Shell) -> OrchOutput {
        let read = ShellRead {
            shell,
            branches: &self.branches,
        };
        let output = self.core.observe(event, &read);
        self.collect_events(&output.events);
        output
    }

    /// 把一条适配器应答交给 shell，并推进它对应的效果
    pub fn settle_reply(
        &mut self,
        reply: AdapterReplyEnvelope,
        shell: &mut Shell,
        send: &mut dyn FnMut(AdapterRequest),
    ) -> (ShellChange, Option<OrchOutput>) {
        let pending = self.pending.remove(&reply.id);
        let effect = pending.as_ref().map(|entry| entry.effect.clone());
        let outcome = effect
            .as_ref()
            .map(|effect| reply_outcome(effect, &reply.reply));
        // 直接写效果的异步失败：同步已经受理过，最终结果只能靠通知告知
        if let (Some(entry), Some(EffectOutcome::Failed { failure })) = (&pending, &outcome)
            && let Some(direct) = &entry.direct
        {
            self.notices.push(OrchNotice::EffectFailed {
                recipient: direct.caller.clone(),
                tool: direct.tool,
                session: direct.session.clone(),
                failure: failure.clone(),
            });
        }
        // 标题搭不上 `session.create`（线协议没有这个字段）：会话建出来后补一次
        // 改名；改名失败只留提示，不拦派遣
        let titled = match (&effect, &reply.reply) {
            (
                Some(OrchEffect::CreateSession {
                    title: Some(title), ..
                }),
                AdapterReply::SessionCreated(meta),
            ) => Some((meta.id.clone(), title.clone())),
            _ => None,
        };
        let change = shell.apply_reply(reply);
        if let Some((session, title)) = titled
            && let Ok(request) = shell.rename(&session, title)
        {
            send(request);
        }
        let orch = match (effect, outcome) {
            (Some(effect), Some(outcome)) => {
                let mut out = {
                    let read = ShellRead {
                        shell,
                        branches: &self.branches,
                    };
                    self.core.on_effect_result(&effect, outcome, &read)
                };
                let events =
                    self.execute_effects(std::mem::take(&mut out.effects), shell, send, None);
                out.events.extend(events);
                self.collect_events(&out.events);
                Some(out)
            }
            _ => None,
        };
        (change, orch)
    }

    /// 补历史收尾：`loading` 落下的会话逐个交给核心
    pub fn settle_loads(
        &mut self,
        shell: &mut Shell,
        send: &mut dyn FnMut(AdapterRequest),
    ) -> Vec<OrchOutput> {
        let finished: Vec<(SessionId, usize)> = self
            .loads
            .iter()
            .filter(|(session, _)| {
                shell
                    .state
                    .sessions
                    .get(session)
                    .is_none_or(|entry| !entry.loading)
            })
            .map(|(session, count)| (session.clone(), *count))
            .collect();
        let mut outputs = Vec::new();
        for (session, count) in finished {
            self.loads.remove(&session);
            let outcome = match shell.state.sessions.get(&session) {
                None => EffectOutcome::Failed {
                    failure: OrchFailure::new(
                        FailureCode::LoadFailed,
                        format!("session `{session}` disappeared while loading"),
                    ),
                },
                Some(entry) if history_complete(entry) => EffectOutcome::Done,
                Some(_) => EffectOutcome::Failed {
                    failure: OrchFailure::new(
                        FailureCode::LoadFailed,
                        format!("history for `{session}` did not load"),
                    ),
                },
            };
            shell.release_load(&session);
            for _ in 0..count.max(1) {
                let mut out = {
                    let read = ShellRead {
                        shell,
                        branches: &self.branches,
                    };
                    self.core.on_effect_result(
                        &OrchEffect::LoadSession {
                            session: session.clone(),
                        },
                        outcome.clone(),
                        &read,
                    )
                };
                let events =
                    self.execute_effects(std::mem::take(&mut out.effects), shell, send, None);
                out.events.extend(events);
                self.collect_events(&out.events);
                outputs.push(out);
            }
        }
        outputs
    }

    /// 收回已完成的 worktree 副作用
    pub fn drain_worktrees(
        &mut self,
        shell: &mut Shell,
        send: &mut dyn FnMut(AdapterRequest),
    ) -> Vec<OrchOutput> {
        let mut outputs = Vec::new();
        while let Some((request, result)) = self.executor.try_result() {
            let Some(job) = self.worktrees.remove(&request) else {
                continue;
            };
            if result.is_ok() {
                self.remember_created_branch(&job);
            }
            let outcome = match result {
                Ok(cwd) => EffectOutcome::WorktreeReady { cwd },
                Err(failure) => EffectOutcome::Failed { failure },
            };
            let mut out = {
                let read = ShellRead {
                    shell,
                    branches: &self.branches,
                };
                self.core.on_effect_result(&job.effect, outcome, &read)
            };
            let events = self.execute_effects(std::mem::take(&mut out.effects), shell, send, None);
            out.events.extend(events);
            self.collect_events(&out.events);
            outputs.push(out);
        }
        outputs
    }

    /// 取走这一轮攒下的通知；投递端负责渲染与发送
    pub fn take_notices(&mut self) -> Vec<OrchNotice> {
        std::mem::take(&mut self.notices)
    }

    /// 取走直接写效果的同步失败；RCIP 执行器每条调用取一次
    pub fn take_effect_failures(&mut self) -> Vec<OrchFailure> {
        std::mem::take(&mut self.effect_failures)
    }

    /// 把内核事件按路由表折成通知：只有发起过的会话才收
    fn collect_events(&mut self, events: &[OrchEvent]) {
        for event in events {
            match event {
                // 派遣收尾：RCIP 发起的回填成宿主结果，交给阻塞窗口；UI 发起的仍按事件注入
                OrchEvent::Spawned { spawn, session, .. } => {
                    let Some(caller) = self.spawn_callers.remove(spawn) else {
                        continue;
                    };
                    match caller.call {
                        Some(id) => {
                            let result = CallResult {
                                tool: "agent_spawn".to_owned(),
                                status: Status::Ok,
                                text: json!({ "spawn": spawn, "session": session }).to_string(),
                            };
                            self.notices.push(OrchNotice::BlockingResult {
                                recipient: caller.recipient,
                                spawn: *spawn,
                                result: HostCallResult { id, result },
                            });
                        }
                        None => self.notices.push(OrchNotice::Event {
                            recipient: caller.recipient,
                            event: event.clone(),
                        }),
                    }
                }
                OrchEvent::SpawnFailed {
                    spawn,
                    failure,
                    session,
                } => {
                    let Some(caller) = self.spawn_callers.remove(spawn) else {
                        continue;
                    };
                    match caller.call {
                        Some(id) => {
                            let detail = match session {
                                Some(session) => {
                                    format!("{}（会话 `{session}` 已保留）", failure.detail)
                                }
                                None => failure.detail.clone(),
                            };
                            let result = CallResult {
                                tool: "agent_spawn".to_owned(),
                                status: Status::Error(failure.code.as_str()),
                                text: detail,
                            };
                            self.notices.push(OrchNotice::BlockingResult {
                                recipient: caller.recipient,
                                spawn: *spawn,
                                result: HostCallResult { id, result },
                            });
                        }
                        None => self.notices.push(OrchNotice::Event {
                            recipient: caller.recipient,
                            event: event.clone(),
                        }),
                    }
                }
                OrchEvent::WatchFired {
                    watcher,
                    event: inner,
                    ..
                }
                | OrchEvent::WatchResolved {
                    watcher,
                    event: inner,
                    ..
                } => {
                    // 自己身上的事件不注入自己：注入会开新回合，新回合完成又命中同一条监听
                    if let Caller::Session(recipient) = watcher
                        && inner.session() != Some(recipient)
                    {
                        self.notices.push(OrchNotice::Event {
                            recipient: recipient.clone(),
                            event: event.clone(),
                        });
                    }
                }
                OrchEvent::ViewReady { session, .. } => {
                    let Some(callers) = self.view_callers.remove(session) else {
                        continue;
                    };
                    for recipient in callers {
                        self.notices.push(OrchNotice::Event {
                            recipient,
                            event: event.clone(),
                        });
                    }
                }
                OrchEvent::SessionRemoved { session } => {
                    // 会话没了：它等的东西与寄给它的通知都投不出去
                    self.view_callers.remove(session);
                    self.spawn_callers
                        .retain(|_, caller| &caller.recipient != session);
                    self.notices.retain(|notice| notice.recipient() != session);
                    self.blocking.forget(session);
                }
                _ => {}
            }
        }
    }

    /// 按顺序执行效果；立即定性的失败会继续推进核心，直到没有新效果
    fn execute_effects(
        &mut self,
        effects: Vec<OrchEffect>,
        shell: &mut Shell,
        send: &mut dyn FnMut(AdapterRequest),
        direct: Option<&DirectCall>,
    ) -> Vec<OrchEvent> {
        let mut queue: VecDeque<OrchEffect> = effects.into();
        let mut events = Vec::new();
        while let Some(effect) = queue.pop_front() {
            let Some(outcome) = self.execute(&effect, shell, send, direct) else {
                continue;
            };
            let mut out = {
                let read = ShellRead {
                    shell,
                    branches: &self.branches,
                };
                self.core.on_effect_result(&effect, outcome, &read)
            };
            events.append(&mut out.events);
            queue.extend(out.effects);
        }
        events
    }

    /// 执行一条效果；返回 `Some` 表示不用等应答，结果已经确定
    fn execute(
        &mut self,
        effect: &OrchEffect,
        shell: &mut Shell,
        send: &mut dyn FnMut(AdapterRequest),
        direct: Option<&DirectCall>,
    ) -> Option<EffectOutcome> {
        match effect {
            OrchEffect::Prompt {
                session,
                text,
                delivery,
                attachments,
            } => self.wait(
                shell.prompt(session, text.clone(), *delivery, attachments.clone()),
                effect,
                send,
                direct,
            ),
            OrchEffect::Interrupt {
                session,
                keep_queue,
            } => self.wait(shell.interrupt(session, *keep_queue), effect, send, direct),
            OrchEffect::Respond {
                session,
                request,
                value,
            } => {
                let result = match value {
                    Some(value) => shell.respond(session, request, value.clone()),
                    None => shell.dismiss(session, request),
                };
                self.wait(result, effect, send, direct)
            }
            OrchEffect::CreateSession {
                cwd,
                model,
                agent,
                effort,
                ..
            } => {
                if !cwd.is_dir() {
                    return Some(EffectOutcome::Failed {
                        failure: OrchFailure::new(
                            FailureCode::SessionCreateFailed,
                            format!("directory `{}` does not exist", cwd.display()),
                        ),
                    });
                }
                let cwd = cwd.to_string_lossy().into_owned();
                self.wait(
                    shell.create_session(Some(cwd), model.clone(), agent.clone(), effort.clone()),
                    effect,
                    send,
                    direct,
                )
            }
            OrchEffect::ForkSession { source, at, .. } => {
                self.wait(shell.fork(source, at), effect, send, direct)
            }
            OrchEffect::SetModel { session, model, .. } => self.wait(
                shell.set_model(session, model.clone()),
                effect,
                send,
                direct,
            ),
            OrchEffect::SetAgent { session, agent, .. } => self.wait(
                shell.set_agent(session, agent.clone()),
                effect,
                send,
                direct,
            ),
            OrchEffect::SetEffort {
                session, effort, ..
            } => self.wait(
                shell.set_effort(session, effort.clone()),
                effect,
                send,
                direct,
            ),
            OrchEffect::SetPermission { session, mode, .. } => self.wait(
                shell.set_permission(session, mode.clone()),
                effect,
                send,
                direct,
            ),
            OrchEffect::LoadSession { session } => self.load(session, effect, shell, send),
            OrchEffect::Worktree { spawn, spec } => {
                let dir = spec.repo.clone().or_else(|| {
                    self.core.spawn_parent(*spawn).and_then(|parent| {
                        shell
                            .state
                            .sessions
                            .get(&parent)
                            .and_then(|entry| entry.meta.cwd.clone())
                            .map(PathBuf::from)
                    })
                });
                let Some(dir) = dir else {
                    return Some(EffectOutcome::Failed {
                        failure: OrchFailure::new(
                            FailureCode::WorktreeFailed,
                            "worktree spawn needs a repository directory",
                        ),
                    });
                };
                let request = self.next_worktree;
                self.next_worktree = self.next_worktree.saturating_add(1);
                self.worktrees.insert(
                    request,
                    WorktreeJob {
                        dir: dir.clone(),
                        effect: effect.clone(),
                    },
                );
                if let Err(failure) = self.executor.submit(request, dir, spec.clone()) {
                    self.worktrees.remove(&request);
                    return Some(EffectOutcome::Failed { failure });
                }
                None
            }
        }
    }

    fn wait(
        &mut self,
        result: Result<AdapterRequest, ShellError>,
        effect: &OrchEffect,
        send: &mut dyn FnMut(AdapterRequest),
        direct: Option<&DirectCall>,
    ) -> Option<EffectOutcome> {
        match result {
            Ok(request) => {
                self.pending.insert(
                    request.id,
                    PendingEffect {
                        effect: effect.clone(),
                        direct: direct.cloned(),
                    },
                );
                send(request);
                None
            }
            Err(error) => {
                let outcome = failed(effect, &error);
                // 直接写效果同步被拒：折回工具结果，不再发通知
                if let (Some(_), EffectOutcome::Failed { failure }) = (direct, &outcome) {
                    self.effect_failures.push(failure.clone());
                }
                Some(outcome)
            }
        }
    }

    fn load(
        &mut self,
        session: &SessionId,
        effect: &OrchEffect,
        shell: &mut Shell,
        send: &mut dyn FnMut(AdapterRequest),
    ) -> Option<EffectOutcome> {
        let pending = self.loads.get(session).copied().unwrap_or(0);
        let loading = shell
            .state
            .sessions
            .get(session)
            .is_some_and(|entry| entry.loading);
        if pending > 0 || loading {
            if pending == 0 {
                // 别人的 attach 在跑：只登记看护，别让查看者关列把这段历史丢掉
                shell.hold_load(session);
            }
            self.loads
                .insert(session.clone(), pending.saturating_add(1).max(1));
            return None;
        }
        match shell.load(session) {
            Ok(commands) if commands.is_empty() => {
                if shell
                    .state
                    .sessions
                    .get(session)
                    .is_some_and(history_complete)
                {
                    Some(EffectOutcome::Done)
                } else {
                    Some(EffectOutcome::Failed {
                        failure: OrchFailure::new(
                            FailureCode::LoadFailed,
                            format!("history for `{session}` is not available"),
                        ),
                    })
                }
            }
            Ok(commands) => {
                self.loads.insert(session.clone(), 1);
                for command in commands {
                    send(command);
                }
                None
            }
            Err(error) => Some(failed(effect, &error)),
        }
    }
}

/// 只读端口：shell 的会话表、投影与能力快照
struct ShellRead<'a> {
    shell: &'a Shell,
    branches: &'a BTreeMap<PathBuf, BranchCatalogState>,
}

impl SessionRead for ShellRead<'_> {
    fn has(&self, capability: &str) -> bool {
        self.shell.state.has(capability)
    }

    fn sessions(&self) -> Vec<SessionId> {
        self.shell.state.sessions.sessions().cloned().collect()
    }

    fn meta(&self, session: &SessionId) -> Option<&SessionMeta> {
        self.shell
            .state
            .sessions
            .get(session)
            .map(|entry| &entry.meta)
    }

    fn facts(&self, session: &SessionId) -> Option<SessionFacts> {
        let entry = self.shell.state.sessions.get(session)?;
        Some(SessionFacts {
            state: session_state(entry),
            last_outcome: entry.last_outcome.map(|outcome| match outcome {
                TurnOutcome::Completed => LastOutcome::Completed,
                TurnOutcome::Cancelled => LastOutcome::Cancelled,
                TurnOutcome::Failed(code) => LastOutcome::Failed(code),
            }),
            queued: entry
                .queued
                .iter()
                .map(|queued| QueuedFact {
                    turn: queued.turn.clone(),
                    text: queued.text.clone(),
                    delivery: queued.delivery,
                })
                .collect(),
            pending: entry
                .pending_requests
                .values()
                .map(|pending| PendingFact {
                    request: pending.request.clone(),
                    responding: pending.responding,
                })
                .collect(),
            retention: match entry.retention {
                Retention::Full => RetentionKind::Full,
                Retention::Summary => RetentionKind::Summary,
            },
            incomplete: entry.incomplete,
            loading: entry.loading,
            gaps: entry.gaps,
        })
    }

    fn turns(&self, session: &SessionId, range: TurnRange) -> Vec<TurnNode> {
        let Some(entry) = self.shell.state.sessions.get(session) else {
            return Vec::new();
        };
        let Some(projection) = entry.projection.as_ref() else {
            return Vec::new();
        };
        let end = projection.turns.len().saturating_sub(range.offset);
        let start = end.saturating_sub(range.limit);
        projection.turns[start..end].iter().map(turn_node).collect()
    }

    fn item(&self, session: &SessionId, id: &ItemId, truncate: Truncate) -> Option<ItemContent> {
        let entry = self.shell.state.sessions.get(session)?;
        let projection = entry.projection.as_ref()?;
        let item = find_item(projection, id)?;
        Some(item_content(id.clone(), item, truncate))
    }

    fn branches(&self, repo: &Path) -> BranchCatalogState {
        // 快照按 UI 或宿主读过的目录存：仓库里的子目录也认这份快照；
        // 没读过就是还在读，宿主会在 `handle` 之后排上后台读取
        self.branches
            .iter()
            .filter(|(dir, _)| repo.starts_with(dir))
            .max_by_key(|(dir, _)| dir.components().count())
            .map(|(_, state)| state.clone())
            .unwrap_or(BranchCatalogState::Loading)
    }

    fn models(&self) -> &[tui_model::ModelSpec] {
        &self.shell.state.models
    }

    fn agents(&self) -> &[tui_model::AgentSpec] {
        &self.shell.state.agents
    }
}

fn session_state(entry: &tui_shell::SessionEntry) -> SessionState {
    if !entry.pending_requests.is_empty() {
        return SessionState::Waiting;
    }
    match entry.meta.status {
        SessionStatus::Working => SessionState::Running,
        SessionStatus::Waiting => SessionState::Waiting,
        SessionStatus::Idle => SessionState::Idle,
        SessionStatus::Error => SessionState::Error,
    }
}

fn history_complete(entry: &tui_shell::SessionEntry) -> bool {
    entry.retention == Retention::Full && !entry.incomplete && !entry.loading && entry.gaps == 0
}

fn turn_node(turn: &tui_shell::TurnEntry) -> TurnNode {
    TurnNode {
        turn: turn.turn.clone(),
        status: match turn.status {
            TurnStatus::Running => tui_orch::TurnStatus::Running,
            TurnStatus::Completed => tui_orch::TurnStatus::Completed,
            TurnStatus::Failed => tui_orch::TurnStatus::Failed,
        },
        started_at_ms: turn.started_at_ms,
        ended_at_ms: turn.ended_at_ms,
        items: turn
            .items
            .iter()
            .enumerate()
            .map(|(index, item)| {
                let id = ItemId::new(format!("{}:{index}", turn.turn));
                let (kind, preview) = item_summary(item);
                ItemNode {
                    id,
                    kind,
                    at_ms: turn.stamp(index).at_ms,
                    preview,
                }
            })
            .collect(),
    }
}

fn item_summary(item: &TranscriptItem) -> (ItemKind, String) {
    match item {
        TranscriptItem::User { text, skills, .. } => {
            (ItemKind::User, first_line(&user_message_text(text, skills)))
        }
        TranscriptItem::Text { text } => (ItemKind::Text, first_line(text)),
        TranscriptItem::Thinking { text, .. } => (ItemKind::Thinking, first_line(text)),
        TranscriptItem::ToolCall {
            name,
            arguments,
            key_field,
            ..
        } => (
            ItemKind::ToolCall,
            tool_preview(name, arguments, key_field.as_deref()),
        ),
        TranscriptItem::ToolResult { output, .. } => (ItemKind::ToolResult, first_line(output)),
        TranscriptItem::Diff { file } => (ItemKind::Diff, file.path.clone()),
        TranscriptItem::Image { blob } => (ItemKind::Image, blob.display_name().to_owned()),
        TranscriptItem::FileRef { path } => (ItemKind::FileRef, path.clone()),
        TranscriptItem::FileContent { file } => (ItemKind::FileContent, file.path.clone()),
        TranscriptItem::Notice { code, .. } => (ItemKind::Notice, code.clone()),
        TranscriptItem::Request { request, .. } => (ItemKind::Request, request.title.clone()),
        TranscriptItem::Compaction { compaction } => (
            ItemKind::Compaction,
            match compaction.status {
                CompactionStatus::Running => "running".to_owned(),
                CompactionStatus::Completed => "completed".to_owned(),
                CompactionStatus::Failed => "failed".to_owned(),
            },
        ),
        TranscriptItem::Context { source, .. } => (ItemKind::Context, source.clone()),
        TranscriptItem::HostCall { tool, .. } => (ItemKind::HostCall, tool.clone()),
    }
}

fn item_content(id: ItemId, item: &TranscriptItem, truncate: Truncate) -> ItemContent {
    let (kind, text, blob) = match item {
        TranscriptItem::User { text, skills, .. } => {
            (ItemKind::User, Some(user_message_text(text, skills)), None)
        }
        TranscriptItem::Text { text } => (ItemKind::Text, Some(text.clone()), None),
        TranscriptItem::Thinking { text, .. } => (ItemKind::Thinking, Some(text.clone()), None),
        TranscriptItem::ToolCall { arguments, .. } => {
            (ItemKind::ToolCall, Some(arguments.clone()), None)
        }
        TranscriptItem::ToolResult { output, .. } => {
            (ItemKind::ToolResult, Some(output.clone()), None)
        }
        TranscriptItem::Diff { file } => (ItemKind::Diff, Some(file.patch.clone()), None),
        TranscriptItem::Image { blob } => (ItemKind::Image, None, Some(blob.clone())),
        TranscriptItem::FileRef { path } => (ItemKind::FileRef, Some(path.clone()), None),
        TranscriptItem::FileContent { file } => {
            (ItemKind::FileContent, Some(file.text.clone()), None)
        }
        TranscriptItem::Notice { code, params } => {
            let detail = params
                .iter()
                .map(|(key, value)| format!("{key}={value}"))
                .collect::<Vec<_>>()
                .join(",");
            (
                ItemKind::Notice,
                Some(if detail.is_empty() {
                    code.clone()
                } else {
                    format!("{code}: {detail}")
                }),
                None,
            )
        }
        TranscriptItem::Request { request, .. } => {
            (ItemKind::Request, Some(request.body.clone()), None)
        }
        TranscriptItem::Compaction { compaction } => {
            (ItemKind::Compaction, compaction.summary.clone(), None)
        }
        TranscriptItem::Context { text, .. } => (ItemKind::Context, Some(text.clone()), None),
        TranscriptItem::HostCall { body, .. } => (ItemKind::HostCall, Some(body.clone()), None),
    };
    let (text, truncated) = match text {
        Some(text) => {
            let (text, truncated) = truncate_text(&text, truncate.bytes);
            (Some(text), truncated)
        }
        None => (None, false),
    };
    ItemContent {
        id,
        kind,
        text,
        blob,
        truncated,
    }
}

/// 按 `<turn>:<index>(.<n>)*` 取条目；嵌套只沿工具卡的子条目走
fn find_item<'a>(
    projection: &'a tui_shell::SessionProjection,
    id: &ItemId,
) -> Option<&'a TranscriptItem> {
    let (turn, rest) = id.as_str().rsplit_once(':')?;
    let mut parts = rest.split('.');
    let index: usize = parts.next()?.parse().ok()?;
    let path: Vec<usize> = parts.map(str::parse).collect::<Result<Vec<_>, _>>().ok()?;
    let turn = projection
        .turns
        .iter()
        .find(|entry| entry.turn.as_str() == turn)?;
    let mut item = turn.items.get(index)?;
    for step in path {
        let TranscriptItem::ToolCall { children, .. } = item else {
            return None;
        };
        item = children.get(step)?;
    }
    Some(item)
}

fn tool_preview(name: &str, arguments: &str, key_field: Option<&str>) -> String {
    let Some(field) = key_field else {
        return name.to_owned();
    };
    let Ok(serde_json::Value::Object(map)) = serde_json::from_str(arguments) else {
        return name.to_owned();
    };
    let Some(value) = map.get(field) else {
        return name.to_owned();
    };
    let value = match value {
        serde_json::Value::String(text) => text.clone(),
        other => other.to_string(),
    };
    format!("{name} {value}")
}

fn first_line(text: &str) -> String {
    text.lines()
        .next()
        .unwrap_or_default()
        .trim_end()
        .to_owned()
}

fn truncate_text(text: &str, bytes: usize) -> (String, bool) {
    let bytes = bytes.max(1);
    if text.len() <= bytes {
        return (text.to_owned(), false);
    }
    let mut end = bytes;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    let mut out = text[..end].to_owned();
    out.push('…');
    (out, true)
}

fn failed(effect: &OrchEffect, error: &ShellError) -> EffectOutcome {
    EffectOutcome::Failed {
        failure: OrchFailure::new(failure_code(effect), error.to_string()),
    }
}

fn failure_code(effect: &OrchEffect) -> FailureCode {
    match effect {
        OrchEffect::Prompt { .. } => FailureCode::PromptFailed,
        OrchEffect::Interrupt { .. } => FailureCode::InterruptFailed,
        OrchEffect::Respond { .. } => FailureCode::RespondFailed,
        OrchEffect::CreateSession { .. } => FailureCode::SessionCreateFailed,
        OrchEffect::ForkSession { .. } => FailureCode::ForkFailed,
        OrchEffect::LoadSession { .. } => FailureCode::LoadFailed,
        OrchEffect::SetPermission { .. } => FailureCode::PermissionFailed,
        OrchEffect::SetModel { .. }
        | OrchEffect::SetAgent { .. }
        | OrchEffect::SetEffort { .. } => FailureCode::OverrideFailed,
        OrchEffect::Worktree { .. } => FailureCode::WorktreeFailed,
    }
}

fn reply_outcome(effect: &OrchEffect, reply: &AdapterReply) -> EffectOutcome {
    match reply {
        AdapterReply::Failed(error) => EffectOutcome::Failed {
            failure: OrchFailure::new(failure_code(effect), error.message.clone()),
        },
        AdapterReply::TimedOut(method) => EffectOutcome::Failed {
            failure: OrchFailure::new(
                failure_code(effect),
                format!("adapter request `{method}` timed out"),
            ),
        },
        AdapterReply::PromptAccepted(turn) if matches!(effect, OrchEffect::Prompt { .. }) => {
            EffectOutcome::PromptAccepted { turn: turn.clone() }
        }
        AdapterReply::SessionCreated(meta) => match effect {
            OrchEffect::CreateSession { .. } => {
                EffectOutcome::SessionCreated { meta: meta.clone() }
            }
            OrchEffect::ForkSession { .. } => EffectOutcome::SessionForked { meta: meta.clone() },
            _ => unexpected(effect),
        },
        AdapterReply::Done => EffectOutcome::Done,
        _ => unexpected(effect),
    }
}

fn unexpected(effect: &OrchEffect) -> EffectOutcome {
    EffectOutcome::Failed {
        failure: OrchFailure::new(
            failure_code(effect),
            "adapter reply did not match the effect",
        ),
    }
}

/// 直接写效果的工具名：只有这三种请求即时下发并等适配器应答
fn direct_call(caller: &SessionId, request: &OrchRequest) -> Option<DirectCall> {
    let (session, tool) = match request {
        OrchRequest::Send { session, .. } => (session, "agent_send"),
        OrchRequest::Interrupt { session, .. } => (session, "agent_interrupt"),
        OrchRequest::Respond { session, .. } => (session, "agent_respond"),
        _ => return None,
    };
    Some(DirectCall {
        caller: caller.clone(),
        session: session.clone(),
        tool,
    })
}
