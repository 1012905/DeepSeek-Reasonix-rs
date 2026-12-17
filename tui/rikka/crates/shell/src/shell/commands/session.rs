//! 会话生命周期：新建、列举、分叉、回退、改名与删除。

use tui_model::{AdapterCommand, AdapterRequest, SessionId, SessionStatus, TurnId, caps};

use crate::projection::TranscriptItem;

use super::super::{CommandKind, Shell, ShellError};

impl Shell {
    pub fn create_session(
        &mut self,
        cwd: Option<String>,
        model: Option<String>,
        agent: Option<String>,
        effort: Option<String>,
    ) -> Result<AdapterRequest, ShellError> {
        self.require(caps::SESSIONS_CREATE)?;
        if model.is_some() {
            self.require(caps::MODELS_LIST)?;
        }
        if agent.is_some() {
            self.require(caps::AGENTS_LIST)?;
        }
        if effort.is_some() {
            self.require(caps::MODELS_EFFORT)?;
        }
        // 会话级集合只在适配器声明了 `mcp.session` 时才带：ACP 靠它按会话隔离，
        // 其余后端把同一份清单留在进程内，不必每次新建都重复
        let mcp = if self.state.has(caps::MCP_SESSION) {
            self.state.inject.mcp.clone()
        } else {
            Vec::new()
        };
        Ok(self.start_command(
            CommandKind::Create,
            AdapterCommand::CreateSession {
                cwd,
                model,
                agent,
                effort,
                mcp,
            },
        ))
    }

    pub fn list_sessions(&mut self) -> Result<AdapterRequest, ShellError> {
        self.require(caps::SESSIONS_LIST)?;
        let known = self.state.sessions.sessions().cloned().collect();
        Ok(self.start_command(CommandKind::List { known }, AdapterCommand::ListSessions))
    }

    /// 分叉出新会话，历史停在该回合并包含它。应答携带新会话元数据，前端按新建处理：
    /// `ShellChange::created` 交给 app 附着，分叉自己的历史由适配器随 `attach` 给出
    pub fn fork(&mut self, session: &SessionId, at: &TurnId) -> Result<AdapterRequest, ShellError> {
        self.require(caps::SESSIONS_FORK)?;
        self.require_session(session)?;
        if self.forks.contains(session) {
            return Err(ShellError::ForkInFlight);
        }
        self.forks.insert(session.clone());
        Ok(self.start_command(
            CommandKind::Fork {
                session: session.clone(),
            },
            AdapterCommand::ForkSession {
                session: session.clone(),
                at: at.clone(),
            },
        ))
    }

    /// 回退到 `at` 这一轮之前。校验只做本地能判断的部分：能力、会话、完整投影、
    /// 空闲状态、回合存在且带用户消息、同会话没有回退在途；真正的删除由适配器
    /// 执行，结果经 `session_rewound` 事件回到投影
    pub fn rewind(
        &mut self,
        session: &SessionId,
        at: &TurnId,
    ) -> Result<AdapterRequest, ShellError> {
        self.require(caps::SESSIONS_REWIND)?;
        self.require_session(session)?;
        if self.rewinds.contains(session) {
            return Err(ShellError::RewindInFlight);
        }
        let entry = self
            .state
            .sessions
            .get(session)
            .ok_or(ShellError::UnknownSession)?;
        if matches!(
            entry.meta.status,
            SessionStatus::Working | SessionStatus::Waiting
        ) {
            return Err(ShellError::RewindWhileRunning);
        }
        if entry.incomplete {
            return Err(ShellError::RewindUnavailable);
        }
        let projection = entry
            .projection
            .as_ref()
            .ok_or(ShellError::RewindUnavailable)?;
        let Some(turn) = projection.turns.iter().find(|entry| &entry.turn == at) else {
            return Err(ShellError::UnknownTurn);
        };
        if !turn
            .items
            .iter()
            .any(|item| matches!(item, TranscriptItem::User { .. }))
        {
            return Err(ShellError::UnknownTurn);
        }
        self.rewinds.insert(session.clone());
        Ok(self.start_command(
            CommandKind::Rewind {
                session: session.clone(),
            },
            AdapterCommand::RewindSession {
                session: session.clone(),
                at: at.clone(),
            },
        ))
    }

    pub fn rename(
        &mut self,
        session: &SessionId,
        title: String,
    ) -> Result<AdapterRequest, ShellError> {
        self.require(caps::SESSIONS_TITLE)?;
        self.require_session(session)?;
        Ok(self.start_command(
            CommandKind::Rename,
            AdapterCommand::RenameSession {
                session: session.clone(),
                title,
            },
        ))
    }

    pub fn delete(&mut self, session: &SessionId) -> Result<AdapterRequest, ShellError> {
        self.require(caps::SESSIONS_DELETE)?;
        self.require_session(session)?;
        Ok(self.start_command(
            CommandKind::Delete,
            AdapterCommand::DeleteSession {
                session: session.clone(),
            },
        ))
    }
}
