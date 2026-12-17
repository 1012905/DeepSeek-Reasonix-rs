//! 编排策略：可见/可操作范围、审批开关与资源白名单

use crate::Scope;

/// `[orch]` 的运行时策略。能力决定接口是否存在，策略决定谁可以用
#[derive(Debug, Clone)]
pub struct OrchPolicy {
    /// 允许回应审批与计划评审
    pub respond_approvals: bool,
    /// 允许回应提问与表单
    pub respond_questions: bool,
    /// 会话调用者能看到哪些会话
    pub visibility: Scope,
    /// 会话调用者能发、回应、打断、派遣到哪些会话
    pub operability: Scope,
    /// 空即禁止覆盖模型
    pub allowed_models: Vec<String>,
    /// 空即禁止覆盖 agent
    pub allowed_agents: Vec<String>,
    /// 空即禁止覆盖权限档位
    pub allowed_permissions: Vec<String>,
    /// 每个调用者的直接子代理上限
    pub max_children: usize,
}

impl Default for OrchPolicy {
    fn default() -> Self {
        Self {
            respond_approvals: false,
            respond_questions: false,
            // 会话调用者默认只看自己与直接子代理；UI 是 `Caller::User`，不受影响
            visibility: Scope::Children,
            operability: Scope::Children,
            allowed_models: Vec::new(),
            allowed_agents: Vec::new(),
            allowed_permissions: Vec::new(),
            max_children: 999,
        }
    }
}

impl OrchPolicy {
    pub fn allows_model(&self, model: &str) -> bool {
        self.allowed_models.iter().any(|id| id == model)
    }

    pub fn allows_agent(&self, agent: &str) -> bool {
        self.allowed_agents.iter().any(|id| id == agent)
    }

    pub fn allows_permission(&self, permission: &str) -> bool {
        self.allowed_permissions.iter().any(|id| id == permission)
    }
}
