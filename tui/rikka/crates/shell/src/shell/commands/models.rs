//! 模型、智能体与供应商目录：预取、切换与管理面请求。

use std::collections::BTreeMap;

use tui_model::{AdapterCommand, AdapterRequest, ModelSpec, ProviderSpec, SessionId, caps};

use super::super::{CommandKind, Shell, ShellError};

impl Shell {
    /// Startup prefetch: only when the catalog has never been loaded.
    pub fn ensure_models(&mut self) -> Result<Option<AdapterRequest>, ShellError> {
        if self.state.models_loaded || self.state.models_loading {
            return Ok(None);
        }
        self.refresh_models()
    }

    /// `/model` opens with a stale catalog visible; each open revalidates.
    pub fn refresh_models(&mut self) -> Result<Option<AdapterRequest>, ShellError> {
        self.require(caps::MODELS_LIST)?;
        if self.state.models_loading {
            return Ok(None);
        }
        self.state.models_loading = true;
        Ok(Some(self.start_command(
            CommandKind::Models,
            AdapterCommand::ListModels,
        )))
    }

    pub fn set_model(
        &mut self,
        session: &SessionId,
        model: String,
    ) -> Result<AdapterRequest, ShellError> {
        self.require(caps::MODELS_SWITCH)?;
        self.require_session(session)?;
        Ok(self.start_command(
            CommandKind::SetModel,
            AdapterCommand::SetModel {
                session: session.clone(),
                model,
            },
        ))
    }

    /// 切会话的思考等级。取值由适配器在模型目录里声明，前端不校验具体档位
    pub fn set_effort(
        &mut self,
        session: &SessionId,
        effort: String,
    ) -> Result<AdapterRequest, ShellError> {
        self.require(caps::MODELS_EFFORT)?;
        self.require_session(session)?;
        Ok(self.start_command(
            CommandKind::SetEffort,
            AdapterCommand::SetEffort {
                session: session.clone(),
                effort,
            },
        ))
    }

    /// Startup prefetch: only when the agent catalog has never been loaded.
    pub fn ensure_agents(&mut self) -> Result<Option<AdapterRequest>, ShellError> {
        if self.state.agents_loaded || self.state.agents_loading {
            return Ok(None);
        }
        self.refresh_agents()
    }

    /// `/agents` opens with a stale catalog visible; each open revalidates.
    pub fn refresh_agents(&mut self) -> Result<Option<AdapterRequest>, ShellError> {
        self.require(caps::AGENTS_LIST)?;
        if self.state.agents_loading {
            return Ok(None);
        }
        self.state.agents_loading = true;
        Ok(Some(self.start_command(
            CommandKind::Agents,
            AdapterCommand::ListAgents,
        )))
    }

    /// 管理面契约：只要声明了供应商目录或模型编辑，就应该能问
    pub fn manage_support(&mut self) -> Result<AdapterRequest, ShellError> {
        if !self.state.has(caps::PROVIDERS_LIST) && !self.state.has(caps::MODELS_EDIT) {
            return Err(ShellError::CapabilityUnavailable(caps::PROVIDERS_LIST));
        }
        Ok(self.start_command(CommandKind::Manage, AdapterCommand::ManageSupport))
    }

    pub fn list_providers(&mut self) -> Result<AdapterRequest, ShellError> {
        self.require(caps::PROVIDERS_LIST)?;
        Ok(self.start_command(CommandKind::Manage, AdapterCommand::ListProviders))
    }

    /// 保存供应商：`id` 已存在时修改，否则新建；密钥缺省表示保持原值
    pub fn save_provider(
        &mut self,
        provider: ProviderSpec,
        api_key: Option<String>,
    ) -> Result<AdapterRequest, ShellError> {
        self.require(caps::PROVIDERS_EDIT)?;
        Ok(self.start_command(
            CommandKind::Manage,
            AdapterCommand::SaveProvider { provider, api_key },
        ))
    }

    pub fn remove_provider(&mut self, id: String) -> Result<AdapterRequest, ShellError> {
        self.require(caps::PROVIDERS_EDIT)?;
        Ok(self.start_command(CommandKind::Manage, AdapterCommand::RemoveProvider { id }))
    }

    /// 用草稿参数探测端点；`provider` 有值时适配器可以复用已保存的密钥
    pub fn probe_provider(
        &mut self,
        provider: Option<String>,
        protocol: Option<String>,
        base_url: String,
        headers: BTreeMap<String, String>,
        api_key: Option<String>,
    ) -> Result<AdapterRequest, ShellError> {
        self.require(caps::PROVIDERS_PROBE)?;
        Ok(self.start_command(
            CommandKind::Manage,
            AdapterCommand::ProbeProvider {
                provider,
                protocol,
                base_url,
                headers,
                api_key,
            },
        ))
    }

    /// 没有供应商概念时的模型元数据编辑
    pub fn save_model(&mut self, model: ModelSpec) -> Result<AdapterRequest, ShellError> {
        self.require(caps::MODELS_EDIT)?;
        Ok(self.start_command(CommandKind::Manage, AdapterCommand::SaveModel { model }))
    }

    pub fn set_agent(
        &mut self,
        session: &SessionId,
        agent: String,
    ) -> Result<AdapterRequest, ShellError> {
        self.require(caps::AGENTS_SWITCH)?;
        self.require_session(session)?;
        Ok(self.start_command(
            CommandKind::SetAgent,
            AdapterCommand::SetAgent {
                session: session.clone(),
                agent,
            },
        ))
    }
}
