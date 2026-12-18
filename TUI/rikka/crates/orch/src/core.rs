//! 编排核心：读端口进，效果与事件出

use std::collections::{BTreeMap, BTreeSet};

use tui_model::{AdapterEvent, ErrorCode, PromptDelivery, RequestKind, SessionId, caps};

use crate::contract::*;
use crate::policy::OrchPolicy;
use crate::read::{BranchCatalogState, LastOutcome, SessionRead, SessionState};
use crate::spawn::SpawnRun;
use crate::topology::Topology;
use crate::view::{ContextTree, ItemKinds, Truncate, TurnRange};
use crate::watches::{WatchEntry, WatchRegistry};

/// 用户监听注册上限；派遣自动登记的父 → 子监听不占这个名额
const MAX_WATCHES: usize = 64;

#[derive(Debug)]
pub struct OrchCore {
    pub(crate) policy: OrchPolicy,
    pub(crate) topology: Topology,
    pub(crate) watches: WatchRegistry,
    pub(crate) spawns: BTreeMap<SpawnId, SpawnRun>,
    /// 本进程启动后观察到 `session_created` 的会话
    known: BTreeSet<SessionId>,
    /// 每个会话上一次对外报过的状态与终态
    states: BTreeMap<SessionId, (SessionState, Option<LastOutcome>)>,
    /// `view` 触发过补历史、还在等 `view_ready` 的会话
    pending_views: BTreeSet<SessionId>,
    pub(crate) next_spawn: u64,
}

impl Default for OrchCore {
    fn default() -> Self {
        Self::new(OrchPolicy::default())
    }
}

impl OrchCore {
    pub fn new(policy: OrchPolicy) -> Self {
        Self {
            policy,
            topology: Topology::default(),
            watches: WatchRegistry::default(),
            spawns: BTreeMap::new(),
            known: BTreeSet::new(),
            states: BTreeMap::new(),
            pending_views: BTreeSet::new(),
            next_spawn: 0,
        }
    }

    pub fn policy(&self) -> &OrchPolicy {
        &self.policy
    }

    /// 派遣的父会话；执行 worktree 效果时用来推缺省的仓库目录
    pub fn spawn_parent(&self, spawn: SpawnId) -> Option<SessionId> {
        self.spawns.get(&spawn).map(|run| run.parent.clone())
    }

    pub(crate) fn next_spawn_id(&mut self) -> u64 {
        let id = self.next_spawn;
        self.next_spawn = self.next_spawn.saturating_add(1);
        id
    }

    /// 自己建出来的会话直接进 frontend 范围，不必等 `session_created` 事件
    pub(crate) fn remember_session(&mut self, session: &SessionId) {
        self.known.insert(session.clone());
    }

    pub fn handle(
        &mut self,
        caller: &Caller,
        request: OrchRequest,
        read: &dyn SessionRead,
    ) -> OrchOutput {
        match request {
            OrchRequest::List { scope } => self.list(caller, scope, read),
            OrchRequest::Get { session } => self.get(caller, &session, read),
            OrchRequest::View {
                session,
                range,
                kinds,
                truncate,
            } => self.view(caller, &session, range, &kinds, truncate, read),
            OrchRequest::Read {
                session,
                items,
                truncate,
            } => self.read(caller, &session, items, truncate, read),
            OrchRequest::Send {
                session,
                text,
                mode,
                attachments,
            } => self.send(caller, &session, text, mode, attachments, read),
            OrchRequest::Respond {
                session,
                request,
                action,
            } => self.respond(caller, &session, &request, action, read),
            OrchRequest::Interrupt {
                session,
                keep_queue,
                with_children,
            } => self.interrupt(caller, &session, keep_queue, with_children, read),
            OrchRequest::Spawn(spec) => self.spawn(caller, spec, read),
            OrchRequest::Watch(spec) => self.watch(caller, spec, read),
            OrchRequest::Unwatch { id } => self.unwatch(caller, id),
            OrchRequest::Catalog { session, repo } => {
                self.catalog(caller, session.as_ref(), repo.as_ref(), read)
            }
        }
    }

    fn list(&mut self, caller: &Caller, scope: Scope, read: &dyn SessionRead) -> OrchOutput {
        let mut ids: BTreeSet<SessionId> = BTreeSet::new();
        match caller {
            Caller::User => match scope {
                Scope::Children => {}
                Scope::Frontend => ids.extend(self.known.iter().cloned()),
                Scope::All => ids.extend(read.sessions()),
            },
            Caller::Session(owner) => {
                ids.insert(owner.clone());
                match scope {
                    Scope::Children => {
                        ids.extend(self.topology.children_of(owner).iter().cloned());
                    }
                    Scope::Frontend => ids.extend(self.known.iter().cloned()),
                    Scope::All => ids.extend(read.sessions()),
                }
            }
        }
        if let Caller::Session(owner) = caller {
            ids.retain(|session| self.in_scope(self.policy.visibility, owner, session, read));
        }
        let mut rows: Vec<SessionRow> = ids
            .iter()
            .filter_map(|session| self.row(session, read).ok())
            .collect();
        rows.sort_by(|left, right| {
            right
                .updated_at_ms
                .cmp(&left.updated_at_ms)
                .then_with(|| left.session.cmp(&right.session))
        });
        OrchOutput::reply(OrchResponse::Sessions(rows))
    }

    fn get(&mut self, caller: &Caller, session: &SessionId, read: &dyn SessionRead) -> OrchOutput {
        if let Err(failure) = self.require_visible(caller, session, read) {
            return OrchOutput::failure(failure);
        }
        let Ok(row) = self.row(session, read) else {
            return OrchOutput::failure(unknown_session(session));
        };
        let Some(facts) = read.facts(session) else {
            return OrchOutput::failure(unknown_session(session));
        };
        let pending = facts
            .pending
            .into_iter()
            .map(|pending| PendingSummary {
                request: pending.request.id,
                kind: pending.request.kind,
                title: pending.request.title,
                options: pending.request.options,
                fields: pending.request.fields,
            })
            .collect();
        let watches = self
            .watches
            .iter()
            .filter(|entry| self.target_matches(entry, session, read))
            .map(registration)
            .collect();
        OrchOutput::reply(OrchResponse::Session(Box::new(SessionDetail {
            row,
            child_sessions: self.topology.children_of(session).to_vec(),
            pending,
            queued: facts.queued,
            watches,
        })))
    }

    fn view(
        &mut self,
        caller: &Caller,
        session: &SessionId,
        range: TurnRange,
        kinds: &ItemKinds,
        truncate: Truncate,
        read: &dyn SessionRead,
    ) -> OrchOutput {
        if let Err(failure) = self.require_visible(caller, session, read) {
            return OrchOutput::failure(failure);
        }
        let Some(facts) = read.facts(session) else {
            return OrchOutput::failure(unknown_session(session));
        };
        let complete = facts.complete();
        let mut loading = facts.loading || self.pending_views.contains(session);
        let mut effects = Vec::new();
        if !complete && !loading && read.has(caps::SESSIONS_REPLAY) {
            self.pending_views.insert(session.clone());
            effects.push(OrchEffect::LoadSession {
                session: session.clone(),
            });
            loading = true;
        }
        let mut turns = read.turns(session, range.clamped());
        for turn in &mut turns {
            turn.items.retain(|item| kinds.allows(item.kind));
            for item in &mut turn.items {
                item.preview = truncate_text(&item.preview, truncate.bytes);
            }
        }
        OrchOutput {
            response: Ok(OrchResponse::View(ContextTree {
                session: session.clone(),
                turns,
                complete,
                gaps: facts.gaps,
                loading,
            })),
            effects,
            events: Vec::new(),
        }
    }

    fn read(
        &mut self,
        caller: &Caller,
        session: &SessionId,
        items: ItemRef,
        truncate: Truncate,
        read: &dyn SessionRead,
    ) -> OrchOutput {
        if let Err(failure) = self.require_visible(caller, session, read) {
            return OrchOutput::failure(failure);
        }
        let contents = match items {
            ItemRef::One(id) => match read.item(session, &id, truncate) {
                Some(content) => vec![content],
                None => return OrchOutput::failure(unknown_item(&id)),
            },
            ItemRef::Range { from, to } => {
                let turns = read.turns(
                    session,
                    TurnRange {
                        offset: 0,
                        limit: usize::MAX,
                    },
                );
                let ids: Vec<ItemId> = turns
                    .into_iter()
                    .flat_map(|turn| turn.items.into_iter().map(|item| item.id))
                    .collect();
                let Some(start) = ids.iter().position(|id| *id == from) else {
                    return OrchOutput::failure(unknown_item(&from));
                };
                let Some(end) = ids.iter().position(|id| *id == to) else {
                    return OrchOutput::failure(unknown_item(&to));
                };
                if start > end {
                    return OrchOutput::failure(unknown_item(&from));
                }
                let mut contents = Vec::with_capacity(end - start + 1);
                for id in &ids[start..=end] {
                    match read.item(session, id, truncate) {
                        Some(content) => contents.push(content),
                        None => return OrchOutput::failure(unknown_item(id)),
                    }
                }
                contents
            }
        };
        OrchOutput::reply(OrchResponse::Items(contents))
    }

    fn send(
        &mut self,
        caller: &Caller,
        session: &SessionId,
        text: String,
        mode: SendMode,
        attachments: Vec<tui_model::BlobRef>,
        read: &dyn SessionRead,
    ) -> OrchOutput {
        if let Err(failure) = self.require_operable(caller, session, read) {
            return OrchOutput::failure(failure);
        }
        for capability in [caps::PROMPT_SEND, caps::CHAT_STREAM] {
            if let Err(failure) = require_cap(read, capability, FailureCode::AdapterUnsupported) {
                return OrchOutput::failure(failure);
            }
        }
        if !attachments.is_empty()
            && let Err(failure) = require_cap(
                read,
                caps::PROMPT_ATTACHMENTS,
                FailureCode::AdapterUnsupported,
            )
        {
            return OrchOutput::failure(failure);
        }
        let Some(facts) = read.facts(session) else {
            return OrchOutput::failure(unknown_session(session));
        };
        let running = matches!(facts.state, SessionState::Running | SessionState::Waiting);
        let delivery = match mode {
            SendMode::Auto if running => PromptDelivery::FollowUp,
            SendMode::Auto => PromptDelivery::Steer,
            SendMode::Queue => PromptDelivery::FollowUp,
            SendMode::Steer => PromptDelivery::Steer,
            SendMode::Restart => PromptDelivery::Interrupt,
        };
        if delivery != PromptDelivery::Steer
            && let Err(failure) =
                require_cap(read, caps::PROMPT_DELIVERY, FailureCode::QueueUnsupported)
        {
            return OrchOutput::failure(failure);
        }
        OrchOutput {
            response: Ok(OrchResponse::Accepted),
            effects: vec![OrchEffect::Prompt {
                session: session.clone(),
                text,
                delivery,
                attachments,
            }],
            events: Vec::new(),
        }
    }

    fn respond(
        &mut self,
        caller: &Caller,
        session: &SessionId,
        request: &tui_model::RequestId,
        action: RespondAction,
        read: &dyn SessionRead,
    ) -> OrchOutput {
        if let Err(failure) = self.require_operable(caller, session, read) {
            return OrchOutput::failure(failure);
        }
        let Some(facts) = read.facts(session) else {
            return OrchOutput::failure(unknown_session(session));
        };
        let Some(pending) = facts
            .pending
            .iter()
            .find(|entry| &entry.request.id == request)
        else {
            return OrchOutput::failure(OrchFailure::new(
                FailureCode::RequestUnknown,
                format!("request `{request}` is not pending on `{session}`"),
            ));
        };
        if pending.responding {
            return OrchOutput::failure(OrchFailure::new(
                FailureCode::RequestBusy,
                format!("request `{request}` is already being answered"),
            ));
        }
        let approval = matches!(
            pending.request.kind,
            RequestKind::Approval | RequestKind::PlanReview
        );
        if approval && !self.policy.respond_approvals {
            return OrchOutput::failure(OrchFailure::new(
                FailureCode::ApprovalDenied,
                "responding to approvals is disabled",
            ));
        }
        if !approval && !self.policy.respond_questions {
            return OrchOutput::failure(OrchFailure::new(
                FailureCode::QuestionDenied,
                "responding to questions is disabled",
            ));
        }
        let capability = match pending.request.kind {
            RequestKind::Approval => caps::INTERACTION_APPROVALS,
            RequestKind::PlanReview => caps::INTERACTION_PLAN_REVIEW,
            RequestKind::Question
            | RequestKind::Select
            | RequestKind::Confirm
            | RequestKind::Form => caps::INTERACTION_QUESTIONS,
        };
        if let Err(failure) = require_cap(read, capability, FailureCode::AdapterUnsupported) {
            return OrchOutput::failure(failure);
        }
        let value = match action {
            RespondAction::Answer(value) => {
                if let Err(error) = pending.request.validate_value(&value) {
                    return OrchOutput::failure(OrchFailure::new(
                        FailureCode::InvalidValue,
                        error.to_string(),
                    ));
                }
                Some(value)
            }
            RespondAction::Dismiss => None,
        };
        OrchOutput {
            response: Ok(OrchResponse::Accepted),
            effects: vec![OrchEffect::Respond {
                session: session.clone(),
                request: request.clone(),
                value,
            }],
            events: Vec::new(),
        }
    }

    fn interrupt(
        &mut self,
        caller: &Caller,
        session: &SessionId,
        keep_queue: bool,
        with_children: bool,
        read: &dyn SessionRead,
    ) -> OrchOutput {
        if let Err(failure) = self.require_operable(caller, session, read) {
            return OrchOutput::failure(failure);
        }
        if let Err(failure) = require_cap(
            read,
            caps::SESSIONS_INTERRUPT,
            FailureCode::InterruptUnsupported,
        ) {
            return OrchOutput::failure(failure);
        }
        if keep_queue
            && let Err(failure) = require_cap(
                read,
                caps::SESSIONS_INTERRUPT_KEEP_QUEUE,
                FailureCode::KeepQueueUnsupported,
            )
        {
            return OrchOutput::failure(failure);
        }
        let mut effects: Vec<OrchEffect> = if with_children {
            self.topology
                .children_of(session)
                .iter()
                .map(|child| OrchEffect::Interrupt {
                    session: child.clone(),
                    keep_queue,
                })
                .collect()
        } else {
            Vec::new()
        };
        effects.push(OrchEffect::Interrupt {
            session: session.clone(),
            keep_queue,
        });
        OrchOutput {
            response: Ok(OrchResponse::Accepted),
            effects,
            events: Vec::new(),
        }
    }

    fn watch(&mut self, caller: &Caller, spec: WatchSpec, read: &dyn SessionRead) -> OrchOutput {
        if spec.count == Some(0) {
            self.watches.remove_target(caller, &spec.target);
            return OrchOutput::reply(OrchResponse::Unwatched);
        }
        if let WatchTarget::Session(target) = &spec.target {
            if read.meta(target).is_none() {
                return OrchOutput::failure(unknown_session(target));
            }
            if !self.visible(caller, target, read) {
                return OrchOutput::failure(OrchFailure::new(
                    FailureCode::NotVisible,
                    format!("session `{target}` is not visible to the caller"),
                ));
            }
        }
        if self.watches.user_len() >= MAX_WATCHES {
            return OrchOutput::failure(OrchFailure::new(
                FailureCode::WatchLimit,
                format!("at most {MAX_WATCHES} watches can be registered"),
            ));
        }
        let mut events = spec.events;
        if events.is_empty() {
            events = WatchEvent::ALL.to_vec();
        }
        events.sort();
        events.dedup();
        let id = self.watches.register(
            caller.clone(),
            spec.target,
            events,
            spec.mode,
            spec.count,
            false,
        );
        OrchOutput::reply(OrchResponse::Watching { watch: id })
    }

    fn unwatch(&mut self, caller: &Caller, id: WatchId) -> OrchOutput {
        match self.watches.get(id) {
            Some(entry) if &entry.watcher == caller => {
                self.watches.remove(id);
                OrchOutput::reply(OrchResponse::Unwatched)
            }
            _ => OrchOutput::failure(OrchFailure::new(
                FailureCode::UnknownWatch,
                format!("watch `{id}` does not belong to the caller"),
            )),
        }
    }

    fn catalog(
        &mut self,
        caller: &Caller,
        session: Option<&SessionId>,
        repo: Option<&std::path::PathBuf>,
        read: &dyn SessionRead,
    ) -> OrchOutput {
        let permissions = match session {
            Some(session) => {
                if let Err(failure) = self.require_visible(caller, session, read) {
                    return OrchOutput::failure(failure);
                }
                read.meta(session)
                    .and_then(|meta| meta.permission.clone())
                    .map(|permission| permission.modes)
                    .unwrap_or_default()
            }
            None => Vec::new(),
        };
        // 分支目录由 app 用 fs 读出来交给端口；没读过是暂时的，读失败另算
        let branches = match repo {
            Some(repo) => match read.branches(repo) {
                BranchCatalogState::Ready(branches) => Some(branches),
                BranchCatalogState::Loading => {
                    return OrchOutput::failure(OrchFailure::new(
                        FailureCode::BranchesLoading,
                        format!("branch catalog for `{}` is loading; retry", repo.display()),
                    ));
                }
                BranchCatalogState::NotRepo => {
                    return OrchOutput::failure(OrchFailure::new(
                        FailureCode::NotRepo,
                        format!("`{}` is not a readable repository", repo.display()),
                    ));
                }
                BranchCatalogState::Failed(detail) => {
                    return OrchOutput::failure(OrchFailure::new(
                        FailureCode::CatalogFailed,
                        format!("cannot read branch catalog: {detail}"),
                    ));
                }
            },
            None => None,
        };
        let models = if read.has(caps::MODELS_LIST) {
            read.models().to_vec()
        } else {
            Vec::new()
        };
        let agents = if read.has(caps::AGENTS_LIST) {
            read.agents().to_vec()
        } else {
            Vec::new()
        };
        OrchOutput::reply(OrchResponse::Catalog(Catalog {
            models,
            agents,
            permissions,
            branches,
        }))
    }

    /// 已应用到 shell 的事件：更新状态镜像、发关键事件并触发监听
    pub fn observe(&mut self, event: &AdapterEvent, read: &dyn SessionRead) -> OrchOutput {
        let mut out = OrchOutput::acknowledged();
        let Some(session) = event.session_id().cloned() else {
            return out;
        };
        match event {
            AdapterEvent::SessionCreated { .. } => {
                self.known.insert(session.clone());
            }
            AdapterEvent::SessionRemoved { .. } => {
                let key = OrchEvent::SessionRemoved {
                    session: session.clone(),
                };
                out.events.push(key.clone());
                self.fire_watches(&key, &session, read, &mut out.events);
                self.topology.remove(&session);
                self.known.remove(&session);
                self.states.remove(&session);
                self.pending_views.remove(&session);
                self.watches.remove_session(&session);
                self.fail_spawns_for(&session, &mut out.events);
                return out;
            }
            AdapterEvent::TurnCompleted { turn, usage, .. } => {
                let key = OrchEvent::TurnCompleted {
                    session: session.clone(),
                    turn: turn.clone(),
                    usage: usage.clone(),
                };
                out.events.push(key.clone());
                self.fire_watches(&key, &session, read, &mut out.events);
            }
            AdapterEvent::TurnFailed { turn, error, .. } => {
                let key = OrchEvent::TurnFailed {
                    session: session.clone(),
                    turn: turn.clone(),
                    error: error.code,
                    cancelled: error.code == ErrorCode::Cancelled,
                };
                out.events.push(key.clone());
                self.fire_watches(&key, &session, read, &mut out.events);
            }
            AdapterEvent::Request { request, .. } => {
                let key = OrchEvent::RequestPending {
                    session: session.clone(),
                    request: request.id.clone(),
                    kind: request.kind,
                    title: request.title.clone(),
                };
                out.events.push(key.clone());
                self.fire_watches(&key, &session, read, &mut out.events);
            }
            AdapterEvent::RequestResolved { request, .. }
            | AdapterEvent::RequestCancelled { request, .. } => {
                let key = OrchEvent::RequestResolved {
                    session: session.clone(),
                    request: request.clone(),
                };
                out.events.push(key.clone());
                self.fire_watches(&key, &session, read, &mut out.events);
            }
            _ => {}
        }
        self.refresh_state(&session, read, &mut out.events);
        out
    }

    pub fn on_effect_result(
        &mut self,
        effect: &OrchEffect,
        outcome: EffectOutcome,
        read: &dyn SessionRead,
    ) -> OrchOutput {
        match effect {
            OrchEffect::Prompt { session, .. } => self.prompt_result(session, outcome),
            OrchEffect::Interrupt { session, .. } => match outcome {
                EffectOutcome::Done => OrchOutput::reply(OrchResponse::Interrupted),
                EffectOutcome::Failed { failure } => OrchOutput::failure(failure),
                _ => OrchOutput::failure(OrchFailure::new(
                    FailureCode::InterruptFailed,
                    format!("interrupt of `{session}` returned an unexpected outcome"),
                )),
            },
            OrchEffect::Respond { session, .. } => match outcome {
                EffectOutcome::Done => OrchOutput::reply(OrchResponse::Responded),
                EffectOutcome::Failed { failure } => OrchOutput::failure(failure),
                _ => OrchOutput::failure(OrchFailure::new(
                    FailureCode::RespondFailed,
                    format!("response on `{session}` returned an unexpected outcome"),
                )),
            },
            OrchEffect::LoadSession { session } => {
                let mut out = OrchOutput::acknowledged();
                if self.pending_views.remove(session) {
                    let complete = read.facts(session).is_some_and(|facts| facts.complete());
                    out.events.push(OrchEvent::ViewReady {
                        session: session.clone(),
                        complete,
                    });
                }
                self.load_result(session, outcome, &mut out);
                out
            }
            OrchEffect::Worktree { spawn, .. }
            | OrchEffect::CreateSession { spawn, .. }
            | OrchEffect::ForkSession { spawn, .. }
            | OrchEffect::SetModel { spawn, .. }
            | OrchEffect::SetAgent { spawn, .. }
            | OrchEffect::SetEffort { spawn, .. }
            | OrchEffect::SetPermission { spawn, .. } => {
                let mut out = OrchOutput::acknowledged();
                self.spawn_effect_result(*spawn, outcome, &mut out);
                out
            }
        }
    }

    fn require_visible(
        &self,
        caller: &Caller,
        session: &SessionId,
        read: &dyn SessionRead,
    ) -> Result<(), OrchFailure> {
        if read.meta(session).is_none() {
            return Err(unknown_session(session));
        }
        if !self.visible(caller, session, read) {
            return Err(OrchFailure::new(
                FailureCode::NotVisible,
                format!("session `{session}` is not visible to the caller"),
            ));
        }
        Ok(())
    }

    fn require_operable(
        &self,
        caller: &Caller,
        session: &SessionId,
        read: &dyn SessionRead,
    ) -> Result<(), OrchFailure> {
        if read.meta(session).is_none() {
            return Err(unknown_session(session));
        }
        if !self.operable(caller, session, read) {
            return Err(OrchFailure::new(
                FailureCode::NotVisible,
                format!("session `{session}` is not operable by the caller"),
            ));
        }
        Ok(())
    }

    fn visible(&self, caller: &Caller, session: &SessionId, read: &dyn SessionRead) -> bool {
        match caller {
            Caller::User => true,
            Caller::Session(owner) => self.in_scope(self.policy.visibility, owner, session, read),
        }
    }

    fn operable(&self, caller: &Caller, session: &SessionId, read: &dyn SessionRead) -> bool {
        match caller {
            Caller::User => true,
            Caller::Session(owner) => self.in_scope(self.policy.operability, owner, session, read),
        }
    }

    fn in_scope(
        &self,
        scope: Scope,
        owner: &SessionId,
        target: &SessionId,
        read: &dyn SessionRead,
    ) -> bool {
        if target == owner {
            return true;
        }
        match scope {
            Scope::Children => self.topology.parent_of(target) == Some(owner),
            Scope::Frontend => self.known.contains(target),
            Scope::All => self.known.contains(target) || read.meta(target).is_some(),
        }
    }

    fn row(&self, session: &SessionId, read: &dyn SessionRead) -> Result<SessionRow, OrchFailure> {
        let Some(meta) = read.meta(session) else {
            return Err(unknown_session(session));
        };
        let Some(facts) = read.facts(session) else {
            return Err(unknown_session(session));
        };
        Ok(SessionRow {
            session: session.clone(),
            title: meta.title.clone(),
            cwd: meta.cwd.clone(),
            state: facts.state,
            last_outcome: facts.last_outcome,
            model: meta.model.clone(),
            agent: meta.agent.clone(),
            effort: meta.effort.clone(),
            permission: meta.permission.as_ref().map(|state| state.mode.clone()),
            parent: self.topology.parent_of(session).cloned(),
            children: self.topology.children_of(session).len(),
            queued: facts.queued.len(),
            watchers: self.watchers_for(session, read),
            updated_at_ms: meta.updated_at_ms,
        })
    }

    fn watchers_for(&self, session: &SessionId, read: &dyn SessionRead) -> usize {
        self.watches
            .iter()
            .filter(|entry| self.target_matches(entry, session, read))
            .count()
    }

    fn target_matches(
        &self,
        entry: &WatchEntry,
        session: &SessionId,
        read: &dyn SessionRead,
    ) -> bool {
        match (&entry.watcher, &entry.target) {
            (_, WatchTarget::Session(target)) => target == session,
            (Caller::User, WatchTarget::Visible) => true,
            (Caller::User, WatchTarget::Children) => false,
            (Caller::Session(owner), WatchTarget::Children) => {
                self.topology.parent_of(session) == Some(owner)
            }
            (Caller::Session(owner), WatchTarget::Visible) => {
                self.in_scope(self.policy.visibility, owner, session, read)
            }
        }
    }

    /// 手动监听已经覆盖这条事件：自动监听据此让位，避免同一次事件投两遍
    fn manual_covers(
        &self,
        watcher: &Caller,
        kind: WatchEvent,
        session: &SessionId,
        read: &dyn SessionRead,
    ) -> bool {
        self.watches.iter().any(|entry| {
            !entry.auto
                && &entry.watcher == watcher
                && entry.accepts(kind)
                && self.target_matches(entry, session, read)
        })
    }

    fn fire_watches(
        &mut self,
        event: &OrchEvent,
        session: &SessionId,
        read: &dyn SessionRead,
        out: &mut Vec<OrchEvent>,
    ) {
        let Some(kind) = watch_event(event) else {
            return;
        };
        let hits: Vec<WatchId> = self
            .watches
            .iter()
            .filter(|entry| entry.accepts(kind) && self.target_matches(entry, session, read))
            // 同一监听方的手动监听在场时自动监听让位：一次事件只投一条
            .filter(|entry| !entry.auto || !self.manual_covers(&entry.watcher, kind, session, read))
            .map(|entry| entry.id)
            .collect();
        for id in hits {
            let Some(entry) = self.watches.get(id) else {
                continue;
            };
            let watcher = entry.watcher.clone();
            match entry.mode {
                WatchMode::Blocking => {
                    self.watches.remove(id);
                    out.push(OrchEvent::WatchResolved {
                        watch: id,
                        watcher,
                        event: Box::new(event.clone()),
                    });
                }
                WatchMode::Async => {
                    out.push(OrchEvent::WatchFired {
                        watch: id,
                        watcher,
                        event: Box::new(event.clone()),
                    });
                    if self.watches.consume(id) {
                        self.watches.remove(id);
                    }
                }
            }
        }
    }

    fn refresh_state(
        &mut self,
        session: &SessionId,
        read: &dyn SessionRead,
        events: &mut Vec<OrchEvent>,
    ) {
        let Some(facts) = read.facts(session) else {
            return;
        };
        let next = (facts.state, facts.last_outcome);
        if let Some(previous) = self.states.get(session)
            && *previous != next
        {
            events.push(OrchEvent::StateChanged {
                session: session.clone(),
                state: facts.state,
                last_outcome: facts.last_outcome,
            });
        }
        self.states.insert(session.clone(), next);
    }
}

fn registration(entry: &WatchEntry) -> WatchRegistration {
    WatchRegistration {
        watch: entry.id,
        watcher: entry.watcher.clone(),
        target: entry.target.clone(),
        events: entry.events.clone(),
        mode: entry.mode,
        remaining: entry.remaining,
        auto: entry.auto,
    }
}

fn watch_event(event: &OrchEvent) -> Option<WatchEvent> {
    match event {
        OrchEvent::TurnCompleted { .. } => Some(WatchEvent::TurnCompleted),
        OrchEvent::TurnFailed { .. } => Some(WatchEvent::TurnFailed),
        OrchEvent::RequestPending { .. } => Some(WatchEvent::RequestPending),
        OrchEvent::RequestResolved { .. } => Some(WatchEvent::RequestResolved),
        OrchEvent::SessionRemoved { .. } => Some(WatchEvent::SessionRemoved),
        _ => None,
    }
}

pub(crate) fn require_cap(
    read: &dyn SessionRead,
    capability: &'static str,
    code: FailureCode,
) -> Result<(), OrchFailure> {
    if read.has(capability) {
        Ok(())
    } else {
        Err(OrchFailure::new(
            code,
            format!("adapter does not declare `{capability}`"),
        ))
    }
}

pub(crate) fn unknown_session(session: &SessionId) -> OrchFailure {
    OrchFailure::new(
        FailureCode::UnknownSession,
        format!("unknown session `{session}`"),
    )
}

fn unknown_item(id: &ItemId) -> OrchFailure {
    OrchFailure::new(FailureCode::UnknownItem, format!("unknown item `{id}`"))
}

/// 预览按字节截断，落在字符边界上；超限补省略号
fn truncate_text(text: &str, bytes: usize) -> String {
    let bytes = bytes.max(1);
    if text.len() <= bytes {
        return text.to_owned();
    }
    let mut end = bytes;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    let mut out = text[..end].to_owned();
    out.push('…');
    out
}

#[cfg(test)]
mod tests {
    use super::truncate_text;

    #[test]
    fn truncation_lands_on_a_char_boundary() {
        assert_eq!(truncate_text("abc", 3), "abc");
        assert_eq!(truncate_text("abcd", 3), "abc…");
        // 三字节字符放不下两个字节，退到最近边界
        assert_eq!(truncate_text("中x", 2), "…");
        assert_eq!(truncate_text("中xy", 4), "中x…");
    }

    #[test]
    fn tiny_byte_budgets_still_keep_one_boundary() {
        assert_eq!(truncate_text("中", 1), "…");
        assert_eq!(truncate_text("a", 1), "a");
    }
}
