//! 流控水位与 UI 请求应答

use serde_json::Value;
use tui_model::{RequestId, SessionId};
use tui_protocol::{
    FlowPauseParams, FlowResumeParams, ResponseError, UiDismissParams, UiResponseParams,
};

use super::state::{Answer, Pending};
use super::{Control, Server, business_error, decode_params, reply, unknown_session};

impl Server {
    /// 取走挂起请求；会话对不上就放回去，别让它无声消失
    fn take_pending(
        &self,
        request: &RequestId,
        session: &SessionId,
    ) -> Result<Pending, ResponseError> {
        let mut state = self.state.lock().unwrap();
        let Some(pending) = state.pending.remove(request) else {
            return Err(business_error(
                format!("request `{request}` is not pending"),
                Some(session.clone()),
            ));
        };
        if pending.session != *session {
            state.pending.insert(request.clone(), pending);
            return Err(business_error(
                format!("request `{request}` belongs to another session"),
                Some(session.clone()),
            ));
        }
        Ok(pending)
    }

    pub(super) fn ui_response(&self, params: Value) -> Result<Control, ResponseError> {
        let params: UiResponseParams = decode_params(params)?;
        let pending = self.take_pending(&params.request, &params.session)?;

        if pending.sender.send(Answer::Value(params.value)).is_err() {
            return Err(business_error(
                format!("request `{}` is already closed", params.request),
                Some(params.session),
            ));
        }
        Ok(reply(Value::Null, Vec::new()))
    }

    pub(super) fn ui_dismiss(&self, params: Value) -> Result<Control, ResponseError> {
        let params: UiDismissParams = decode_params(params)?;
        let pending = self.take_pending(&params.request, &params.session)?;
        if pending.sender.send(Answer::Dismiss).is_err() {
            return Err(business_error(
                format!("request `{}` is already closed", params.request),
                Some(params.session),
            ));
        }
        Ok(reply(Value::Null, Vec::new()))
    }

    pub(super) fn flow_pause(&self, params: Value) -> Result<Control, ResponseError> {
        let params: FlowPauseParams = decode_params(params)?;
        if self.session_missing(&params.session) {
            return Err(unknown_session(&params.session));
        }
        self.state.lock().unwrap().paused.insert(params.session);
        Ok(reply(Value::Null, Vec::new()))
    }

    pub(super) fn flow_resume(&self, params: Value) -> Result<Control, ResponseError> {
        let params: FlowResumeParams = decode_params(params)?;
        if self.session_missing(&params.session) {
            return Err(unknown_session(&params.session));
        }
        self.state.lock().unwrap().paused.remove(&params.session);
        self.pause.notify_all();
        Ok(reply(Value::Null, Vec::new()))
    }
}
