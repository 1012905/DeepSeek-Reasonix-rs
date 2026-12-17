//! 用户应答与命令调用：请求应答、放弃与保留命令校验。

use tui_model::{AdapterCommand, AdapterRequest, RequestId, SessionId, caps};

use super::super::{CommandKind, Shell, ShellError, is_reserved_command};

impl Shell {
    pub fn respond(
        &mut self,
        session: &SessionId,
        request: &RequestId,
        value: serde_json::Value,
    ) -> Result<AdapterRequest, ShellError> {
        let entry = self
            .state
            .sessions
            .get_mut(session)
            .ok_or(ShellError::UnknownSession)?;
        let Some(pending) = entry.pending_requests.get_mut(request) else {
            return Err(ShellError::UnknownRequest);
        };
        if pending.responding {
            return Err(ShellError::RequestBusy);
        }
        pending
            .request
            .validate_value(&value)
            .map_err(ShellError::InvalidRequestValue)?;
        pending.responding = true;
        Ok(self.start_command(
            CommandKind::Respond {
                session: session.clone(),
                request: request.clone(),
            },
            AdapterCommand::RespondRequest {
                session: session.clone(),
                request: request.clone(),
                value,
            },
        ))
    }

    /// 用户放弃这条请求：不校验字段，也不带回答，由适配器按自己的协议拒绝或取消
    pub fn dismiss(
        &mut self,
        session: &SessionId,
        request: &RequestId,
    ) -> Result<AdapterRequest, ShellError> {
        let entry = self
            .state
            .sessions
            .get_mut(session)
            .ok_or(ShellError::UnknownSession)?;
        let Some(pending) = entry.pending_requests.get_mut(request) else {
            return Err(ShellError::UnknownRequest);
        };
        if pending.responding {
            return Err(ShellError::RequestBusy);
        }
        pending.responding = true;
        Ok(self.start_command(
            CommandKind::Dismiss {
                session: session.clone(),
                request: request.clone(),
            },
            AdapterCommand::DismissRequest {
                session: session.clone(),
                request: request.clone(),
            },
        ))
    }

    pub fn invoke(
        &mut self,
        session: &SessionId,
        command: String,
        args: Vec<String>,
    ) -> Result<AdapterRequest, ShellError> {
        self.require(caps::COMMANDS_INVOKE)?;
        self.require_session(session)?;
        if is_reserved_command(&command) {
            return Err(ShellError::ReservedCommand(command));
        }
        Ok(self.start_command(
            CommandKind::Invoke,
            AdapterCommand::CommandInvoke {
                session: session.clone(),
                command,
                args,
            },
        ))
    }
}
