//! 回合控制：权限档位、打断、压缩与目标操作。

use tui_model::{AdapterCommand, AdapterRequest, PromptDelivery, SessionId, caps};

use super::super::{CommandKind, Shell, ShellError};

impl Shell {
    /// 切会话的权限档位。取值由适配器随会话快照声明，前端不校验具体档位
    pub fn set_permission(
        &mut self,
        session: &SessionId,
        mode: String,
    ) -> Result<AdapterRequest, ShellError> {
        self.require(caps::INTERACTION_PERMISSION)?;
        self.require_session(session)?;
        Ok(self.start_command(
            CommandKind::SetPermission,
            AdapterCommand::SetPermission {
                session: session.clone(),
                mode,
            },
        ))
    }

    /// 打断会话里正在跑的执行：回合以 `cancelled` 收尾，会话回到空闲。
    /// `keep_queue` 保留排队中的 `follow_up`，需要适配器声明对应能力位
    pub fn interrupt(
        &mut self,
        session: &SessionId,
        keep_queue: bool,
    ) -> Result<AdapterRequest, ShellError> {
        self.require(caps::SESSIONS_INTERRUPT)?;
        if keep_queue {
            self.require(caps::SESSIONS_INTERRUPT_KEEP_QUEUE)?;
        }
        self.require_session(session)?;
        Ok(self.start_command(
            CommandKind::Interrupt {
                session: session.clone(),
                keep_queue,
            },
            AdapterCommand::InterruptSession {
                session: session.clone(),
                keep_queue,
            },
        ))
    }

    /// 请求一次上下文压缩。应答只表示适配器已接手，进度与结果走 `compaction` 事件
    pub fn compact(
        &mut self,
        session: &SessionId,
        delivery: PromptDelivery,
    ) -> Result<AdapterRequest, ShellError> {
        self.require(caps::SESSIONS_COMPACT)?;
        self.require_session(session)?;
        Ok(self.start_command(
            CommandKind::Compact,
            AdapterCommand::CompactSession {
                session: session.clone(),
                delivery,
            },
        ))
    }

    /// 设定或替换会话目标。应答只表示接手，阶段与进度走 `goal` 事件；
    /// 带预算时适配器还必须声明 `goal.budget`
    pub fn goal_set(
        &mut self,
        session: &SessionId,
        objective: String,
        token_budget: Option<u64>,
    ) -> Result<AdapterRequest, ShellError> {
        self.require(caps::GOAL_CONTROL)?;
        if token_budget.is_some() {
            self.require(caps::GOAL_BUDGET)?;
        }
        self.require_session(session)?;
        Ok(self.start_command(
            CommandKind::Goal,
            AdapterCommand::GoalSet {
                session: session.clone(),
                objective,
                token_budget,
            },
        ))
    }

    pub fn goal_pause(&mut self, session: &SessionId) -> Result<AdapterRequest, ShellError> {
        self.require(caps::GOAL_CONTROL)?;
        self.require_session(session)?;
        Ok(self.start_command(
            CommandKind::Goal,
            AdapterCommand::GoalPause {
                session: session.clone(),
            },
        ))
    }

    pub fn goal_resume(&mut self, session: &SessionId) -> Result<AdapterRequest, ShellError> {
        self.require(caps::GOAL_CONTROL)?;
        self.require_session(session)?;
        Ok(self.start_command(
            CommandKind::Goal,
            AdapterCommand::GoalResume {
                session: session.clone(),
            },
        ))
    }

    pub fn goal_clear(&mut self, session: &SessionId) -> Result<AdapterRequest, ShellError> {
        self.require(caps::GOAL_CONTROL)?;
        self.require_session(session)?;
        Ok(self.start_command(
            CommandKind::Goal,
            AdapterCommand::GoalClear {
                session: session.clone(),
            },
        ))
    }
}
