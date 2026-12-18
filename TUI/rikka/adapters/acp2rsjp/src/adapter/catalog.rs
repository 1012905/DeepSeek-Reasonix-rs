//! 目录、命令与会话级切换

use std::time::Instant;

use serde_json::Value;

use crate::bridge::catalog::{self, Category, Target};
use crate::protocol::{
    AdapterEvent, AgentSetParams, AgentsListResult, CommandInvokeParams, CommandInvokeResult,
    CommandsListParams, CommandsListResult, EffortSetParams, ModelSetParams, ModelsListResult,
    PromptDelivery, PromptParams, RequestId, SessionId, caps, method,
};

use super::jobs::Job;
use super::{
    After, Dispatch, Error, PendingJob, Reply, Server, decode, now_ms, to_value, unknown_session,
};

impl Server {
    pub(super) fn models_list(&mut self, _params: Value) -> Result<Dispatch, Error> {
        self.require_cap(&[caps::MODELS_LIST], method::MODELS_LIST)?;
        let models = self
            .state
            .catalog
            .as_ref()
            .map(|catalog| catalog.models.clone())
            .unwrap_or_default();
        Ok(Dispatch::Reply(Reply::ok(to_value(&ModelsListResult {
            models,
        }))))
    }

    pub(super) fn agents_list(&mut self, _params: Value) -> Result<Dispatch, Error> {
        self.require_cap(&[caps::AGENTS_LIST], method::AGENTS_LIST)?;
        let agents = self
            .state
            .catalog
            .as_ref()
            .map(|catalog| catalog.agents.clone())
            .unwrap_or_default();
        Ok(Dispatch::Reply(Reply::ok(to_value(&AgentsListResult {
            agents,
        }))))
    }

    pub(super) fn model_set(
        &mut self,
        shell: &RequestId,
        params: Value,
    ) -> Result<Dispatch, Error> {
        let params: ModelSetParams = decode(params)?;
        self.require_cap(&[caps::MODELS_LIST, caps::MODELS_SWITCH], method::MODEL_SET)?;
        self.request_set(
            shell,
            &params.session,
            Target::Model,
            Category::Model,
            &params.model,
            method::MODEL_SET,
        )
    }

    pub(super) fn agent_set(
        &mut self,
        shell: &RequestId,
        params: Value,
    ) -> Result<Dispatch, Error> {
        let params: AgentSetParams = decode(params)?;
        self.require_cap(&[caps::AGENTS_LIST, caps::AGENTS_SWITCH], method::AGENT_SET)?;
        self.request_set(
            shell,
            &params.session,
            Target::Agent,
            Category::Mode,
            &params.agent,
            method::AGENT_SET,
        )
    }

    pub(super) fn effort_set(
        &mut self,
        shell: &RequestId,
        params: Value,
    ) -> Result<Dispatch, Error> {
        let params: EffortSetParams = decode(params)?;
        self.require_cap(
            &[caps::MODELS_LIST, caps::MODELS_EFFORT],
            method::EFFORT_SET,
        )?;
        self.request_set(
            shell,
            &params.session,
            Target::Effort,
            Category::ThoughtLevel,
            &params.effort,
            method::EFFORT_SET,
        )
    }

    pub(super) fn commands_list(&mut self, params: Value) -> Result<Dispatch, Error> {
        let params: CommandsListParams = decode(params)?;
        self.require_cap(
            &[caps::COMMANDS_INVOKE, caps::COMMANDS_LIST],
            method::COMMANDS_LIST,
        )?;
        let Some(entry) = self.state.sessions.get(&params.session) else {
            return Err(unknown_session(&params.session));
        };
        Ok(Dispatch::Reply(Reply::ok(to_value(&CommandsListResult {
            commands: entry.commands.clone(),
        }))))
    }

    pub(super) fn command_invoke(&mut self, params: Value) -> Result<Dispatch, Error> {
        let params: CommandInvokeParams = decode(params)?;
        self.require_cap(&[caps::COMMANDS_INVOKE], method::COMMAND_INVOKE)?;
        if !self.state.sessions.contains_key(&params.session) {
            return Err(unknown_session(&params.session));
        }
        // ACP 没有命令调用方法：还原成 `/name args` 文本，由 agent 自己解析
        let text = if params.args.is_empty() {
            format!("/{}", params.command)
        } else {
            format!("/{} {}", params.command, params.args.join(" "))
        };
        let begun = self.begin_prompt(PromptParams {
            session: params.session,
            text,
            delivery: PromptDelivery::FollowUp,
            attachments: Vec::new(),
        })?;
        Ok(Dispatch::Reply(Reply::with(
            to_value(&CommandInvokeResult { output: None }),
            begun.after,
        )))
    }

    /// 切换类命令统一走控制面：agent 可能慢，前端的命令预算只有 10s
    fn request_set(
        &mut self,
        shell: &RequestId,
        session: &SessionId,
        target: Target,
        category: Category,
        value: &str,
        method: &str,
    ) -> Result<Dispatch, Error> {
        let Some(entry) = self.state.sessions.get(session) else {
            return Err(unknown_session(session));
        };
        let acp = entry.acp.clone();
        let job = match target {
            Target::Agent if entry.modes.is_some() => {
                let known = entry.modes.as_ref().is_some_and(|modes| {
                    modes
                        .available_modes
                        .iter()
                        .any(|mode| mode.id.to_string() == value)
                });
                if !known {
                    return Err(Error::invalid_params(format!("unknown agent `{value}`")));
                }
                Job::SetMode {
                    acp_session: acp,
                    mode: value.to_owned(),
                }
            }
            _ => {
                let Some(option) = catalog::find(&entry.options, category) else {
                    let missing = match target {
                        Target::Model => caps::MODELS_LIST,
                        Target::Agent => caps::AGENTS_SWITCH,
                        Target::Effort => caps::MODELS_EFFORT,
                    };
                    return Err(Error::capability(missing, method, Some(session)));
                };
                if !catalog::accepts(option, value) {
                    return Err(Error::invalid_params(format!(
                        "`{value}` is not an offered `{method}` value"
                    )));
                }
                Job::SetConfig {
                    acp_session: acp,
                    option: option.id.to_string(),
                    value: value.to_owned(),
                }
            }
        };

        self.next_job += 1;
        let id = self.next_job;
        self.pending_jobs.insert(
            id,
            PendingJob::Set {
                shell: Some(shell.clone()),
                session: session.clone(),
                target,
                value: value.to_owned(),
                deadline: Instant::now() + self.set_timeout,
            },
        );
        if self.control.send((id, job)).is_err() {
            self.pending_jobs.remove(&id);
            return Err(Error::new(-32603, "ACP control worker is not running"));
        }
        Ok(Dispatch::Defer)
    }

    pub(super) fn on_set_done(&mut self, id: u64, result: Result<(), crate::acp::Error>) {
        let Some(PendingJob::Set {
            shell,
            session,
            target,
            value,
            ..
        }) = self.pending_jobs.remove(&id)
        else {
            if let Err(error) = result {
                eprintln!("[acp] background session call failed: {error}");
            }
            return;
        };

        match result {
            Ok(()) => {
                let mut after = Vec::new();
                if let Some(entry) = self.state.sessions.get_mut(&session) {
                    catalog::apply_current(&mut entry.modes, &mut entry.options, target, &value);
                    match target {
                        Target::Model => entry.meta.model = Some(value.clone()),
                        Target::Agent => entry.meta.agent = Some(value.clone()),
                        Target::Effort => {
                            entry.meta.effort =
                                (value != catalog::DEFAULT_EFFORT).then(|| value.clone());
                        }
                    }
                    entry.meta.updated_at_ms = now_ms();
                    let meta = entry.meta.clone();
                    after.push(After::Event {
                        session: session.clone(),
                        event: AdapterEvent::SessionUpdated { meta },
                    });
                }
                match shell {
                    Some(shell) => self.reply(shell, Reply::with(Value::Null, after)),
                    None => self.run_after(after),
                }
            }
            Err(error) => {
                let mut mapped = self.map_acp_error(&error);
                mapped.session = Some(session.clone());
                match shell {
                    Some(shell) => self.reply_error(shell, Error::business(mapped)),
                    None => eprintln!("[acp] applying {} failed: {error}", value),
                }
            }
        }
    }
}
