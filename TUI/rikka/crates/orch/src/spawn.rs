//! 派遣状态机：校验、worktree、载入、建会话/分叉、覆盖、首句

use std::path::PathBuf;

use tui_model::{PromptDelivery, SessionId, caps};

use crate::contract::*;
use crate::core::{OrchCore, require_cap, unknown_session};
use crate::read::SessionRead;

#[derive(Debug)]
pub(crate) struct SpawnRun {
    pub parent: SessionId,
    pub spec: SpawnSpec,
    pub stage: SpawnStage,
    pub session: Option<SessionId>,
    pub cwd: Option<PathBuf>,
    /// fork 路径待执行的覆盖，按权限、模型、agent、思考排列
    pub overrides: Vec<Override>,
    pub override_at: usize,
}

#[derive(Debug, Clone)]
pub(crate) enum Override {
    Permission(String),
    Model(String),
    Agent(String),
    Effort(String),
}

impl OrchCore {
    pub(crate) fn spawn(
        &mut self,
        caller: &Caller,
        spec: SpawnSpec,
        read: &dyn SessionRead,
    ) -> OrchOutput {
        let Some(parent) = caller.session().cloned() else {
            return OrchOutput::failure(OrchFailure::new(
                FailureCode::SpawnRequiresSession,
                "spawn must be called by a session",
            ));
        };
        if read.meta(&parent).is_none() {
            return OrchOutput::failure(unknown_session(&parent));
        }
        if spec.target.is_some() && spec.inherit.is_some() {
            return OrchOutput::failure(OrchFailure::new(
                FailureCode::InheritConflict,
                "`target` and `inherit` are mutually exclusive",
            ));
        }
        if spec.target.is_none() && spec.inherit.is_none() {
            return OrchOutput::failure(OrchFailure::new(
                FailureCode::MissingTarget,
                "spawn needs a directory/worktree target or an inherit source",
            ));
        }
        if self.topology.parent_of(&parent).is_some() {
            return OrchOutput::failure(OrchFailure::new(
                FailureCode::DepthExceeded,
                "a child agent cannot spawn another agent",
            ));
        }
        let children = self.topology.children_of(&parent).len();
        let pending = self
            .spawns
            .values()
            .filter(|run| run.parent == parent && run.session.is_none())
            .count();
        if children + pending >= self.policy.max_children {
            return OrchOutput::failure(OrchFailure::new(
                FailureCode::ChildLimit,
                format!(
                    "`{parent}` already has {children} children and {pending} spawns in flight"
                ),
            ));
        }
        if let Some(model) = &spec.model
            && !self.policy.allows_model(model)
        {
            return OrchOutput::failure(resource_denied("model", model));
        }
        if let Some(agent) = &spec.agent
            && !self.policy.allows_agent(agent)
        {
            return OrchOutput::failure(resource_denied("agent", agent));
        }
        if let Some(permission) = &spec.permission
            && !self.policy.allows_permission(permission)
        {
            return OrchOutput::failure(resource_denied("permission", permission));
        }
        for capability in [caps::PROMPT_SEND, caps::CHAT_STREAM] {
            if let Err(failure) = require_cap(read, capability, FailureCode::AdapterUnsupported) {
                return OrchOutput::failure(failure);
            }
        }
        if spec.target.is_some() {
            if let Err(failure) =
                require_cap(read, caps::SESSIONS_CREATE, FailureCode::AdapterUnsupported)
            {
                return OrchOutput::failure(failure);
            }
            if let Err(failure) = require_create_overrides(read, &spec) {
                return OrchOutput::failure(failure);
            }
        }
        if let Some(inherit) = &spec.inherit {
            if !read.has(caps::SESSIONS_FORK) || !read.has(caps::SESSIONS_PARK) {
                return OrchOutput::failure(OrchFailure::new(
                    FailureCode::InheritUnsupported,
                    "adapter does not declare `sessions.fork` + `sessions.park`",
                ));
            }
            if read.meta(&inherit.session).is_none() {
                return OrchOutput::failure(unknown_session(&inherit.session));
            }
            if read.has_turn(&inherit.session, &inherit.at) == Some(false) {
                return OrchOutput::failure(OrchFailure::new(
                    FailureCode::UnknownTurn,
                    format!("turn `{}` is not in the projection", inherit.at),
                ));
            }
            if let Err(failure) = require_fork_overrides(read, &spec) {
                return OrchOutput::failure(failure);
            }
        }
        if spec.permission.is_some()
            && let Err(failure) = require_cap(
                read,
                caps::INTERACTION_PERMISSION,
                FailureCode::AdapterUnsupported,
            )
        {
            return OrchOutput::failure(failure);
        }

        let id = SpawnId::new(self.next_spawn_id());
        let (stage, effect) = match &spec.target {
            Some(SpawnTarget::Worktree(worktree)) => (
                SpawnStage::Worktree,
                OrchEffect::Worktree {
                    spawn: id,
                    spec: worktree.clone(),
                },
            ),
            Some(SpawnTarget::Directory { cwd }) => (
                SpawnStage::Create,
                OrchEffect::CreateSession {
                    spawn: id,
                    cwd: cwd.clone(),
                    title: spec.title.clone(),
                    model: spec.model.clone(),
                    agent: spec.agent.clone(),
                    effort: spec.effort.clone(),
                },
            ),
            None => {
                let inherit = spec.inherit.clone().expect("validated above");
                (
                    SpawnStage::Load,
                    OrchEffect::LoadSession {
                        session: inherit.session,
                    },
                )
            }
        };
        let run = SpawnRun {
            parent,
            spec,
            stage,
            session: None,
            cwd: None,
            overrides: Vec::new(),
            override_at: 0,
        };
        self.spawns.insert(id, run);
        OrchOutput {
            response: Ok(OrchResponse::Spawned { spawn: id }),
            effects: vec![effect],
            events: vec![OrchEvent::SpawnProgress {
                spawn: id,
                stage,
                session: None,
            }],
        }
    }

    /// 效果结果推进派遣：失败一律发 `spawn_failed`，保留已经建出来的会话
    pub(crate) fn spawn_effect_result(
        &mut self,
        id: SpawnId,
        outcome: EffectOutcome,
        out: &mut OrchOutput,
    ) {
        if !self.spawns.contains_key(&id) {
            return;
        }
        match outcome {
            EffectOutcome::Failed { failure } => self.fail_spawn(id, failure, out),
            EffectOutcome::WorktreeReady { cwd } => {
                if let Some(run) = self.spawns.get_mut(&id) {
                    run.cwd = Some(cwd);
                }
                self.enter_create(id, out);
            }
            EffectOutcome::SessionCreated { meta } | EffectOutcome::SessionForked { meta } => {
                let session = meta.id;
                // 自己建出来的会话属于 frontend 范围，不必等事件再记一次
                self.remember_session(&session);
                if let Some(run) = self.spawns.get_mut(&id) {
                    let first = run.session.is_none();
                    run.session = Some(session.clone());
                    let parent = run.parent.clone();
                    self.topology.add(&parent, &session);
                    // 父 → 子的常驻监听在会话建好时就挂上：首回合事件可能抢在
                    // `PromptAccepted` 之前到达，晚挂会漏掉
                    if first {
                        self.watches.register(
                            Caller::Session(parent),
                            WatchTarget::Session(session),
                            WatchEvent::ALL.to_vec(),
                            WatchMode::Async,
                            None,
                            true,
                        );
                    }
                }
                self.prepare_overrides(id);
                if !self.enter_override(id, out) {
                    self.enter_prompt(id, out);
                }
            }
            EffectOutcome::Done => self.advance_override(id, out),
            EffectOutcome::PromptAccepted { .. } => {}
        }
    }

    /// `LoadSession` 的效果结果：推进第一个等这个源的派遣
    pub(crate) fn load_result(
        &mut self,
        source: &SessionId,
        outcome: EffectOutcome,
        out: &mut OrchOutput,
    ) {
        let id = self
            .spawns
            .iter()
            .find(|(_, run)| {
                run.stage == SpawnStage::Load
                    && run
                        .spec
                        .inherit
                        .as_ref()
                        .is_some_and(|inherit| &inherit.session == source)
            })
            .map(|(id, _)| *id);
        let Some(id) = id else {
            return;
        };
        match outcome {
            EffectOutcome::Done => self.enter_fork(id, out),
            EffectOutcome::Failed { failure } => self.fail_spawn(id, failure, out),
            _ => self.fail_spawn(
                id,
                OrchFailure::new(
                    FailureCode::LoadFailed,
                    "load returned an unexpected outcome",
                ),
                out,
            ),
        }
    }

    /// 首句的效果结果：属于派遣就收尾，否则当作调用方的 `send` 回执
    pub(crate) fn prompt_result(
        &mut self,
        session: &SessionId,
        outcome: EffectOutcome,
    ) -> OrchOutput {
        if let Some(id) = self.spawn_awaiting_prompt(session) {
            let mut out = OrchOutput::acknowledged();
            match outcome {
                EffectOutcome::PromptAccepted { .. } => self.finish_spawn(id, &mut out),
                EffectOutcome::Failed { failure } => self.fail_spawn(id, failure, &mut out),
                _ => self.fail_spawn(
                    id,
                    OrchFailure::new(
                        FailureCode::PromptFailed,
                        "prompt returned an unexpected outcome",
                    ),
                    &mut out,
                ),
            }
            return out;
        }
        match outcome {
            EffectOutcome::PromptAccepted { turn } => OrchOutput::reply(OrchResponse::Sent {
                session: session.clone(),
                turn,
            }),
            EffectOutcome::Failed { failure } => OrchOutput::failure(failure),
            _ => OrchOutput::failure(OrchFailure::new(
                FailureCode::PromptFailed,
                format!("prompt on `{session}` returned an unexpected outcome"),
            )),
        }
    }

    fn spawn_awaiting_prompt(&self, session: &SessionId) -> Option<SpawnId> {
        self.spawns
            .iter()
            .find(|(_, run)| {
                run.stage == SpawnStage::Prompt && run.session.as_ref() == Some(session)
            })
            .map(|(id, _)| *id)
    }

    fn enter_create(&mut self, id: SpawnId, out: &mut OrchOutput) {
        let Some(cwd) = self.spawns.get(&id).and_then(|run| run.cwd.clone()) else {
            self.fail_spawn(
                id,
                OrchFailure::new(
                    FailureCode::WorktreeFailed,
                    "worktree finished without a directory",
                ),
                out,
            );
            return;
        };
        let Some(run) = self.spawns.get_mut(&id) else {
            return;
        };
        run.stage = SpawnStage::Create;
        out.effects.push(OrchEffect::CreateSession {
            spawn: id,
            cwd,
            title: run.spec.title.clone(),
            model: run.spec.model.clone(),
            agent: run.spec.agent.clone(),
            effort: run.spec.effort.clone(),
        });
        out.events.push(OrchEvent::SpawnProgress {
            spawn: id,
            stage: SpawnStage::Create,
            session: None,
        });
    }

    fn enter_fork(&mut self, id: SpawnId, out: &mut OrchOutput) {
        let Some(inherit) = self
            .spawns
            .get(&id)
            .and_then(|run| run.spec.inherit.clone())
        else {
            self.fail_spawn(
                id,
                OrchFailure::new(FailureCode::ForkFailed, "inherit source is missing"),
                out,
            );
            return;
        };
        if let Some(run) = self.spawns.get_mut(&id) {
            run.stage = SpawnStage::Fork;
        }
        out.effects.push(OrchEffect::ForkSession {
            spawn: id,
            source: inherit.session,
            at: inherit.at,
        });
        out.events.push(OrchEvent::SpawnProgress {
            spawn: id,
            stage: SpawnStage::Fork,
            session: None,
        });
    }

    fn prepare_overrides(&mut self, id: SpawnId) {
        let Some(run) = self.spawns.get_mut(&id) else {
            return;
        };
        let mut overrides = Vec::new();
        if let Some(permission) = &run.spec.permission {
            overrides.push(Override::Permission(permission.clone()));
        }
        if run.spec.inherit.is_some() {
            if let Some(model) = &run.spec.model {
                overrides.push(Override::Model(model.clone()));
            }
            if let Some(agent) = &run.spec.agent {
                overrides.push(Override::Agent(agent.clone()));
            }
            if let Some(effort) = &run.spec.effort {
                overrides.push(Override::Effort(effort.clone()));
            }
        }
        run.overrides = overrides;
        run.override_at = 0;
    }

    fn enter_override(&mut self, id: SpawnId, out: &mut OrchOutput) -> bool {
        let Some(run) = self.spawns.get(&id) else {
            return false;
        };
        let Some(pending) = run.overrides.get(run.override_at).cloned() else {
            return false;
        };
        let Some(session) = run.session.clone() else {
            return false;
        };
        let effect = match pending {
            Override::Permission(mode) => OrchEffect::SetPermission {
                spawn: id,
                session: session.clone(),
                mode,
            },
            Override::Model(model) => OrchEffect::SetModel {
                spawn: id,
                session: session.clone(),
                model,
            },
            Override::Agent(agent) => OrchEffect::SetAgent {
                spawn: id,
                session: session.clone(),
                agent,
            },
            Override::Effort(effort) => OrchEffect::SetEffort {
                spawn: id,
                session: session.clone(),
                effort,
            },
        };
        if let Some(run) = self.spawns.get_mut(&id) {
            run.stage = SpawnStage::Override;
        }
        out.effects.push(effect);
        out.events.push(OrchEvent::SpawnProgress {
            spawn: id,
            stage: SpawnStage::Override,
            session: Some(session),
        });
        true
    }

    fn advance_override(&mut self, id: SpawnId, out: &mut OrchOutput) {
        let more = {
            let Some(run) = self.spawns.get_mut(&id) else {
                return;
            };
            run.override_at = run.override_at.saturating_add(1);
            run.override_at < run.overrides.len()
        };
        if more {
            self.enter_override(id, out);
        } else {
            self.enter_prompt(id, out);
        }
    }

    fn enter_prompt(&mut self, id: SpawnId, out: &mut OrchOutput) {
        let Some((session, prompt)) = self.spawns.get(&id).and_then(|run| {
            run.session
                .clone()
                .map(|session| (session, run.spec.prompt.clone()))
        }) else {
            self.fail_spawn(
                id,
                OrchFailure::new(
                    FailureCode::PromptFailed,
                    "spawn has no session to send the first prompt to",
                ),
                out,
            );
            return;
        };
        if let Some(run) = self.spawns.get_mut(&id) {
            run.stage = SpawnStage::Prompt;
        }
        out.effects.push(OrchEffect::Prompt {
            session: session.clone(),
            text: prompt,
            delivery: PromptDelivery::Steer,
            attachments: Vec::new(),
        });
        out.events.push(OrchEvent::SpawnProgress {
            spawn: id,
            stage: SpawnStage::Prompt,
            session: Some(session),
        });
    }

    fn finish_spawn(&mut self, id: SpawnId, out: &mut OrchOutput) {
        let Some(run) = self.spawns.remove(&id) else {
            return;
        };
        let Some(session) = run.session else {
            return;
        };
        out.events.push(OrchEvent::Spawned {
            spawn: id,
            session: session.clone(),
            parent: run.parent.clone(),
        });
    }

    fn fail_spawn(&mut self, id: SpawnId, failure: OrchFailure, out: &mut OrchOutput) {
        let Some(run) = self.spawns.remove(&id) else {
            return;
        };
        out.events.push(OrchEvent::SpawnFailed {
            spawn: id,
            failure,
            session: run.session,
        });
    }

    /// 会话消失：正在它身上跑的派遣全部失败收尾
    pub(crate) fn fail_spawns_for(&mut self, session: &SessionId, events: &mut Vec<OrchEvent>) {
        let ids: Vec<SpawnId> = self
            .spawns
            .iter()
            .filter(|(_, run)| {
                run.session.as_ref() == Some(session)
                    || (matches!(run.stage, SpawnStage::Load | SpawnStage::Fork)
                        && run
                            .spec
                            .inherit
                            .as_ref()
                            .is_some_and(|inherit| &inherit.session == session))
            })
            .map(|(id, _)| *id)
            .collect();
        for id in ids {
            let own = self.spawns.get(&id).and_then(|run| run.session.as_ref()) == Some(session);
            let code = if own {
                FailureCode::PromptFailed
            } else if self
                .spawns
                .get(&id)
                .is_some_and(|run| run.stage == SpawnStage::Load)
            {
                FailureCode::LoadFailed
            } else {
                FailureCode::ForkFailed
            };
            let mut out = OrchOutput::acknowledged();
            self.fail_spawn(
                id,
                OrchFailure::new(
                    code,
                    format!("session `{session}` was removed during spawn"),
                ),
                &mut out,
            );
            events.extend(out.events);
        }
    }
}

fn require_create_overrides(read: &dyn SessionRead, spec: &SpawnSpec) -> Result<(), OrchFailure> {
    if spec.model.is_some() {
        require_cap(read, caps::MODELS_LIST, FailureCode::AdapterUnsupported)?;
    }
    if spec.agent.is_some() {
        require_cap(read, caps::AGENTS_LIST, FailureCode::AdapterUnsupported)?;
    }
    if spec.effort.is_some() {
        require_cap(read, caps::MODELS_EFFORT, FailureCode::AdapterUnsupported)?;
    }
    Ok(())
}

fn require_fork_overrides(read: &dyn SessionRead, spec: &SpawnSpec) -> Result<(), OrchFailure> {
    if spec.model.is_some() {
        require_cap(read, caps::MODELS_SWITCH, FailureCode::AdapterUnsupported)?;
    }
    if spec.agent.is_some() {
        require_cap(read, caps::AGENTS_SWITCH, FailureCode::AdapterUnsupported)?;
    }
    if spec.effort.is_some() {
        require_cap(read, caps::MODELS_EFFORT, FailureCode::AdapterUnsupported)?;
    }
    Ok(())
}

fn resource_denied(kind: &str, id: &str) -> OrchFailure {
    OrchFailure::new(
        FailureCode::ResourceNotAllowed,
        format!("{kind} `{id}` is not allowed"),
    )
}
