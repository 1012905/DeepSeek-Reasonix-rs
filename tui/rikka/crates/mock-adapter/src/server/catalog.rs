//! 模型、代理、命令、技能与文件补全的目录型方法

use serde_json::Value;
use tui_model::{AdapterEvent, PromptDelivery, caps};
use tui_protocol::{
    AgentSetParams, AgentsListParams, AgentsListResult, CommandInvokeParams, CommandInvokeResult,
    CommandsListParams, CommandsListResult, EffortSetParams, EventNotification,
    FilesCompleteParams, FilesCompleteResult, ModelSetParams, ModelsListParams, ModelsListResult,
    PermissionSetParams, PromptParams, ResponseError, SkillInvokeParams, SkillsListParams,
    SkillsListResult, error_code,
};

use crate::profile::{self, Profile};

use super::fixtures::{
    mock_agents, mock_commands, mock_files, mock_status_fields, mock_subagents, mock_todos,
};
use super::state::session_event;
use super::{
    After, Control, Server, business_error, check_effort, decode_params, now_ms, reply, to_value,
    unknown_session,
};

impl Server {
    /// 目录命令的效果：只发一份快照事件，应答不带正文。
    /// 命令不是提示词，前端据此判断「执行了」而不是「发给模型了」
    fn snapshot(
        &self,
        session: &tui_model::SessionId,
        event: AdapterEvent,
    ) -> Result<Control, ResponseError> {
        let event = {
            let mut state = self.state.lock().unwrap();
            if !state.sessions.contains_key(session) {
                return Err(unknown_session(session));
            }
            session_event(&mut state, session, event)
        };
        Ok(reply(
            to_value(&CommandInvokeResult { output: None }),
            event.into_iter().map(After::Event).collect(),
        ))
    }

    pub(super) fn models_list(&self, params: Value) -> Result<Control, ResponseError> {
        let _: ModelsListParams = decode_params(params)?;
        self.require_cap(caps::MODELS_LIST, None)?;
        let models = self.state.lock().unwrap().models();
        Ok(reply(to_value(&ModelsListResult { models }), Vec::new()))
    }

    pub(super) fn model_set(&self, params: Value) -> Result<Control, ResponseError> {
        let params: ModelSetParams = decode_params(params)?;
        self.require_cap(caps::MODELS_SWITCH, Some(&params.session))?;
        let Some(target) = self.state.lock().unwrap().model(&params.model) else {
            return Err(ResponseError::new(
                error_code::INVALID_PARAMS,
                format!("unknown model `{}`", params.model),
            ));
        };
        let event = {
            let mut state = self.state.lock().unwrap();
            let Some(entry) = state.sessions.get_mut(&params.session) else {
                return Err(unknown_session(&params.session));
            };
            entry.meta.model = Some(params.model.clone());
            // 换到没有该档位的模型时退回默认，与真实适配器的重解析一致
            let keeps_effort = entry
                .meta
                .effort
                .as_ref()
                .is_some_and(|effort| target.efforts.contains(effort));
            if !keeps_effort {
                entry.meta.effort = None;
            }
            entry.meta.updated_at_ms = now_ms();
            let meta = entry.meta.clone();
            session_event(
                &mut state,
                &params.session,
                AdapterEvent::SessionUpdated { meta },
            )
        };
        Ok(reply(
            Value::Null,
            event.into_iter().map(After::Event).collect(),
        ))
    }

    pub(super) fn effort_set(&self, params: Value) -> Result<Control, ResponseError> {
        let params: EffortSetParams = decode_params(params)?;
        self.require_cap(caps::MODELS_EFFORT, Some(&params.session))?;
        let event = {
            let mut state = self.state.lock().unwrap();
            let model_id = state
                .sessions
                .get(&params.session)
                .ok_or_else(|| unknown_session(&params.session))?
                .meta
                .model
                .clone()
                .ok_or_else(|| {
                    ResponseError::new(
                        error_code::INVALID_PARAMS,
                        format!("session `{}` has no model", params.session),
                    )
                })?;
            let model = state.model(&model_id).ok_or_else(|| {
                ResponseError::new(
                    error_code::INVALID_PARAMS,
                    format!("unknown model `{model_id}`"),
                )
            })?;
            check_effort(&model, &params.effort)?;
            let Some(entry) = state.sessions.get_mut(&params.session) else {
                return Err(unknown_session(&params.session));
            };
            entry.meta.effort =
                Some(params.effort).filter(|effort| effort != tui_model::DEFAULT_EFFORT);
            entry.meta.updated_at_ms = now_ms();
            let meta = entry.meta.clone();
            session_event(
                &mut state,
                &params.session,
                AdapterEvent::SessionUpdated { meta },
            )
        };
        Ok(reply(
            Value::Null,
            event.into_iter().map(After::Event).collect(),
        ))
    }

    pub(super) fn agents_list(&self, params: Value) -> Result<Control, ResponseError> {
        let _: AgentsListParams = decode_params(params)?;
        self.require_cap(caps::AGENTS_LIST, None)?;
        Ok(reply(
            to_value(&AgentsListResult {
                agents: mock_agents().to_vec(),
            }),
            Vec::new(),
        ))
    }

    pub(super) fn agent_set(&self, params: Value) -> Result<Control, ResponseError> {
        let params: AgentSetParams = decode_params(params)?;
        self.require_cap(caps::AGENTS_SWITCH, Some(&params.session))?;
        if !mock_agents().iter().any(|agent| agent.id == params.agent) {
            return Err(ResponseError::new(
                error_code::INVALID_PARAMS,
                format!("unknown agent `{}`", params.agent),
            ));
        }
        let event = {
            let mut state = self.state.lock().unwrap();
            let Some(entry) = state.sessions.get_mut(&params.session) else {
                return Err(unknown_session(&params.session));
            };
            entry.meta.agent = Some(params.agent);
            entry.meta.updated_at_ms = now_ms();
            let meta = entry.meta.clone();
            session_event(
                &mut state,
                &params.session,
                AdapterEvent::SessionUpdated { meta },
            )
        };
        Ok(reply(
            Value::Null,
            event.into_iter().map(After::Event).collect(),
        ))
    }

    pub(super) fn permission_set(&self, params: Value) -> Result<Control, ResponseError> {
        let params: PermissionSetParams = decode_params(params)?;
        self.require_cap(caps::INTERACTION_PERMISSION, Some(&params.session))?;
        if !["readOnly", "dontAsk", "ask", "auto", "yolo"].contains(&params.mode.as_str()) {
            return Err(ResponseError::new(
                error_code::INVALID_PARAMS,
                format!("unknown permission mode `{}`", params.mode),
            ));
        }
        let event = {
            let mut state = self.state.lock().unwrap();
            let Some(entry) = state.sessions.get_mut(&params.session) else {
                return Err(unknown_session(&params.session));
            };
            entry.meta.permission = Some(super::fixtures::permission_state(&params.mode));
            entry.meta.updated_at_ms = now_ms();
            let meta = entry.meta.clone();
            session_event(
                &mut state,
                &params.session,
                AdapterEvent::SessionUpdated { meta },
            )
        };
        Ok(reply(
            Value::Null,
            event.into_iter().map(After::Event).collect(),
        ))
    }

    pub(super) fn commands_list(&self, params: Value) -> Result<Control, ResponseError> {
        let params: CommandsListParams = decode_params(params)?;
        self.require_cap(caps::COMMANDS_LIST, Some(&params.session))?;
        if self.session_missing(&params.session) {
            return Err(unknown_session(&params.session));
        }
        Ok(reply(
            to_value(&CommandsListResult {
                commands: mock_commands(),
            }),
            Vec::new(),
        ))
    }

    pub(super) fn skills_list(&self, params: Value) -> Result<Control, ResponseError> {
        let params: SkillsListParams = decode_params(params)?;
        self.require_cap(caps::SKILLS_LIST, params.session.as_ref())?;
        if let Some(session) = &params.session
            && self.session_missing(session)
        {
            return Err(unknown_session(session));
        }
        let skills = self.state.lock().unwrap().skills.clone();
        Ok(reply(to_value(&SkillsListResult { skills }), Vec::new()))
    }

    /// 技能触发就是带技能的一回合：回合语义与 `prompt` 完全一致，
    /// 差异只在先按名字校验技能是否存在
    pub(super) fn skill_invoke(&self, params: Value) -> Result<Control, ResponseError> {
        let params: SkillInvokeParams = decode_params(params)?;
        self.require_cap(caps::SKILLS_INVOKE, Some(&params.session))?;
        if self.session_missing(&params.session) {
            return Err(unknown_session(&params.session));
        }
        if !self
            .state
            .lock()
            .unwrap()
            .skills
            .iter()
            .any(|skill| skill.name == params.skill)
        {
            return Err(business_error(
                format!("unknown skill `{}`", params.skill),
                Some(params.session.clone()),
            ));
        }
        self.start_prompt(
            PromptParams {
                session: params.session,
                text: params.text,
                delivery: params.delivery.unwrap_or(PromptDelivery::Steer),
                attachments: Vec::new(),
            },
            vec![params.skill],
        )
    }

    pub(super) fn files_complete(&self, params: Value) -> Result<Control, ResponseError> {
        let params: FilesCompleteParams = decode_params(params)?;
        self.require_cap(caps::FILES_COMPLETE, Some(&params.session))?;
        if self.session_missing(&params.session) {
            return Err(unknown_session(&params.session));
        }
        let limit = params.limit.unwrap_or(10).min(50) as usize;
        let query = params.query.to_lowercase();
        let items = mock_files()
            .into_iter()
            .filter(|item| item.value.to_lowercase().starts_with(&query))
            .take(limit)
            .collect();
        Ok(reply(to_value(&FilesCompleteResult { items }), Vec::new()))
    }

    pub(super) fn command_invoke(&self, params: Value) -> Result<Control, ResponseError> {
        let params: CommandInvokeParams = decode_params(params)?;
        self.require_cap(caps::COMMANDS_INVOKE, Some(&params.session))?;
        if self.session_missing(&params.session) {
            return Err(unknown_session(&params.session));
        }
        if params.command.starts_with('/') {
            return Err(business_error(
                format!("`{}` is a shell-reserved command", params.command),
                Some(params.session.clone()),
            ));
        }

        if params.command == "mock.set-profile" {
            let Some(value) = params.args.first() else {
                return Err(ResponseError::new(
                    error_code::INVALID_PARAMS,
                    "mock.set-profile requires a profile",
                ));
            };
            let profile = Profile::parse(value)
                .map_err(|error| ResponseError::new(error_code::INVALID_PARAMS, error))?;
            let capabilities = profile::capabilities(profile, &self.config.disabled);
            {
                let mut state = self.state.lock().unwrap();
                state.capabilities = capabilities.clone();
            }
            Ok(reply(
                to_value(&CommandInvokeResult {
                    output: Some(format!("profile={}", profile.id())),
                }),
                vec![After::Event(EventNotification::global(
                    AdapterEvent::CapabilitiesChanged { capabilities },
                ))],
            ))
        } else if params.command == "mock.suspend" {
            self.require_cap(caps::INTERACTION_SUSPEND, None)?;
            let text = params
                .args
                .first()
                .cloned()
                .unwrap_or_else(|| "mock suspend".to_owned());
            Ok(reply(
                to_value(&CommandInvokeResult {
                    output: Some("suspend=mock-suspend-1".to_owned()),
                }),
                vec![After::Event(EventNotification::global(
                    AdapterEvent::Suspend {
                        id: "mock-suspend-1".to_owned(),
                        title: Some("Mock Adapter".to_owned()),
                        text,
                    },
                ))],
            ))
        } else if params.command == "mock.resume" {
            self.require_cap(caps::INTERACTION_SUSPEND, None)?;
            let id = params
                .args
                .first()
                .cloned()
                .unwrap_or_else(|| "mock-suspend-1".to_owned());
            Ok(reply(
                to_value(&CommandInvokeResult {
                    output: Some(format!("resume={id}")),
                }),
                vec![After::Event(EventNotification::global(
                    AdapterEvent::Resume { id },
                ))],
            ))
        } else if params.command == "mock.exit" {
            self.require_cap(caps::INTERACTION_EXIT, None)?;
            let text = params
                .args
                .first()
                .cloned()
                .unwrap_or_else(|| "mock exit".to_owned());
            Ok(reply(
                to_value(&CommandInvokeResult {
                    output: Some("exit=mock-exit-1".to_owned()),
                }),
                vec![After::Event(EventNotification::global(
                    AdapterEvent::ExitRequest {
                        id: "mock-exit-1".to_owned(),
                        title: Some("Mock Adapter".to_owned()),
                        text,
                    },
                ))],
            ))
        } else if params.command == "mock.status" {
            self.require_cap(caps::STATUS_FIELDS, Some(&params.session))?;
            self.snapshot(
                &params.session,
                AdapterEvent::StatusFields {
                    session: params.session.clone(),
                    fields: mock_status_fields(),
                },
            )
        } else if params.command == "mock.todo" {
            self.require_cap(caps::TASKS_TODOS, Some(&params.session))?;
            let completed = params.args.first().is_some_and(|arg| arg == "done");
            self.snapshot(
                &params.session,
                AdapterEvent::Todos {
                    session: params.session.clone(),
                    todos: mock_todos(completed),
                },
            )
        } else if params.command == "mock.subagent" {
            self.require_cap(caps::TASKS_SUBAGENTS, Some(&params.session))?;
            self.snapshot(
                &params.session,
                AdapterEvent::Subagents {
                    session: params.session.clone(),
                    subagents: mock_subagents(tui_model::SubagentStatus::Running),
                },
            )
        } else {
            Ok(reply(
                to_value(&CommandInvokeResult {
                    output: Some(format!("mock:{}", params.command)),
                }),
                Vec::new(),
            ))
        }
    }
}
