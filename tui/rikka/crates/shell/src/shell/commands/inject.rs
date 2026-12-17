//! 注入面：MCP 清单、技能增删与挂载根。

use tui_model::{AdapterCommand, AdapterRequest, McpServerSpec, SkillDraft, caps};

use super::super::{CommandKind, Shell, ShellError};

impl Shell {
    /// 下发前端清单：app 从配置装载后调，只换内存快照，不发请求也不落盘。
    /// 返回是否真的变了，调用方据此决定要不要跟上一次对齐
    pub fn set_inject_catalog(&mut self, mcp: Vec<McpServerSpec>, roots: Vec<String>) -> bool {
        self.state.inject.set_catalog(mcp, roots)
    }

    /// 列注入面在 agent 侧的投影：只覆盖前端注入过的那一份
    pub fn list_mcp(&mut self) -> Result<AdapterRequest, ShellError> {
        self.require(caps::MCP_LIST)?;
        Ok(self.start_inject(AdapterCommand::ListMcp))
    }

    /// 把清单整份对齐到 agent；幂等，重放一次等于没变
    pub fn apply_mcp(&mut self) -> Result<AdapterRequest, ShellError> {
        self.require(caps::MCP_MANAGE)?;
        Ok(self.start_inject(AdapterCommand::ApplyMcp {
            servers: self.state.inject.mcp.clone(),
        }))
    }

    /// 新建或覆盖一个注入的技能
    pub fn save_skill(&mut self, skill: SkillDraft) -> Result<AdapterRequest, ShellError> {
        self.require(caps::SKILLS_MANAGE)?;
        Ok(self.start_inject(AdapterCommand::SaveSkill { skill }))
    }

    pub fn remove_skill(&mut self, name: String) -> Result<AdapterRequest, ShellError> {
        self.require(caps::SKILLS_MANAGE)?;
        Ok(self.start_inject(AdapterCommand::RemoveSkill { name }))
    }

    pub fn set_skill_enabled(
        &mut self,
        name: String,
        enabled: bool,
    ) -> Result<AdapterRequest, ShellError> {
        self.require(caps::SKILLS_MANAGE)?;
        Ok(self.start_inject(AdapterCommand::SetSkillEnabled { name, enabled }))
    }

    /// 注册或注销一个技能根
    pub fn mount_skill(
        &mut self,
        path: String,
        mounted: bool,
    ) -> Result<AdapterRequest, ShellError> {
        self.require(caps::SKILLS_MOUNT)?;
        Ok(self.start_inject(AdapterCommand::MountSkill { path, mounted }))
    }

    /// 注入面首次对齐与能力变更后的重放：幂等，同一份快照只发一轮。
    /// 清单为空也照发——空清单就是「把适配器里我注入过的全撤掉」
    pub fn ensure_inject(&mut self) -> Vec<AdapterRequest> {
        if self.state.inject.applied {
            return Vec::new();
        }
        self.state.inject.applied = true;
        let mut requests = Vec::new();
        if self.state.has(caps::MCP_MANAGE)
            && let Ok(request) = self.apply_mcp()
        {
            requests.push(request);
        }
        if self.state.has(caps::SKILLS_MOUNT) {
            // 先挂根：agent 扫到目录才知道有哪些技能
            for root in self.state.inject.roots.clone() {
                if let Ok(request) = self.mount_skill(root, true) {
                    requests.push(request);
                }
            }
        }
        requests
    }

    /// 注入面命令统一入口：记在途、清掉上一次的失败，失败不弹 toast
    fn start_inject(&mut self, command: AdapterCommand) -> AdapterRequest {
        self.state.inject.inflight = self.state.inject.inflight.saturating_add(1);
        self.state.inject.error = None;
        self.start_command(CommandKind::Inject, command)
    }
}
