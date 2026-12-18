//! 反向请求：权限与 elicitation → `ui.request`，`ui.response` → ACP 应答

use std::collections::BTreeMap;
use std::time::Instant;

use agent_client_protocol_schema::v1::{
    CreateElicitationRequest, ElicitationContentValue, ElicitationScope, RequestId as AcpRequestId,
    RequestPermissionRequest,
};
use serde_json::Value;

use crate::acp::answer;
use crate::bridge::request as form;
use crate::protocol::{
    AdapterEvent, RequestCancelReason, RequestId, RequestKind, SessionId, SessionStatus,
    UiDismissParams, UiOption, UiRequest, UiResponseParams, caps,
};

use super::state::{PendingReply, PendingRequest};
use super::{Dispatch, Error, Reply, Server, decode, emit, now_ms, unknown_session};

impl Server {
    pub(super) fn permission_request(&mut self, acp: AcpRequestId, params: Value) {
        if !self
            .state
            .capabilities
            .contains(caps::INTERACTION_APPROVALS)
        {
            let _ = answer::permission_cancelled(&self.acp, &acp);
            return;
        }
        let request: RequestPermissionRequest = match decode(params) {
            Ok(request) => request,
            Err(error) => {
                let _ = self.acp.respond_error(
                    &acp,
                    -32602,
                    &format!("invalid permission request: {error:?}"),
                );
                return;
            }
        };
        let acp_session = request.session_id.to_string();
        let Some(session) = self.state.local_for_acp(&acp_session).cloned() else {
            let _ = answer::permission_cancelled(&self.acp, &acp);
            return;
        };
        // 回合已本地收尾（取消兜底、stop、完成）后 agent 仍可能补发请求；没有活动回合就不该弹给用户
        if !self.has_active_turn(&session) {
            let _ = answer::permission_cancelled(&self.acp, &acp);
            return;
        }

        let options: Vec<UiOption> = request
            .options
            .iter()
            .map(|option| UiOption {
                id: option.option_id.to_string(),
                label: option.name.clone(),
                description: None,
                destructive: format!("{:?}", option.kind)
                    .to_ascii_lowercase()
                    .starts_with("reject"),
            })
            .collect();
        let title = request
            .tool_call
            .fields
            .title
            .clone()
            .unwrap_or_else(|| "Permission requested".to_owned());
        let body = request
            .tool_call
            .fields
            .raw_input
            .as_ref()
            .map(|value| truncate(&value.to_string(), 2000))
            .filter(|text| !text.is_empty())
            .unwrap_or_else(|| "The agent requests permission to run this tool".to_owned());

        let ui = UiRequest {
            id: self.state.allocate_request(),
            kind: RequestKind::Approval,
            title,
            body,
            options,
            custom: false,
            fields: Vec::new(),
            expires_at_ms: None,
        };
        self.pend(acp, session, ui, PendingReply::Permission);
    }

    pub(super) fn elicitation_request(&mut self, acp: AcpRequestId, params: Value) {
        if !self
            .state
            .capabilities
            .contains(caps::INTERACTION_QUESTIONS)
        {
            let _ = answer::elicitation_decline(&self.acp, &acp);
            return;
        }
        let request: CreateElicitationRequest = match decode(params) {
            Ok(request) => request,
            Err(error) => {
                let _ = self.acp.respond_error(
                    &acp,
                    -32602,
                    &format!("invalid elicitation request: {error:?}"),
                );
                return;
            }
        };
        let ElicitationScope::Session(scope) = request.scope() else {
            let _ = answer::elicitation_decline(&self.acp, &acp);
            return;
        };
        let acp_session = scope.session_id.to_string();
        let Some(session) = self.state.local_for_acp(&acp_session).cloned() else {
            let _ = answer::elicitation_decline(&self.acp, &acp);
            return;
        };
        if !self.has_active_turn(&session) {
            let _ = answer::elicitation_cancel(&self.acp, &acp);
            return;
        }
        let form = match form::form(&request) {
            Ok(form) => form,
            Err(error) => {
                eprintln!("[acp] declining unsupported elicitation: {error:?}");
                let _ = answer::elicitation_decline(&self.acp, &acp);
                return;
            }
        };

        let ui = UiRequest {
            id: self.state.allocate_request(),
            kind: RequestKind::Form,
            title: form.title.clone(),
            body: form.body.clone(),
            options: Vec::new(),
            custom: false,
            fields: form.fields.clone(),
            expires_at_ms: None,
        };
        self.pend(acp, session, ui, PendingReply::Elicitation(form));
    }

    fn pend(&mut self, acp: AcpRequestId, session: SessionId, ui: UiRequest, reply: PendingReply) {
        let expires = Instant::now() + self.permission_timeout;
        let request_id = ui.id.clone();
        let mut ui = ui;
        ui.expires_at_ms = Some(now_ms() + self.permission_timeout.as_millis() as u64);
        self.state.pending_requests.insert(
            request_id,
            PendingRequest {
                session: session.clone(),
                acp,
                request: ui.clone(),
                reply,
                expires,
            },
        );

        let mut after = Vec::new();
        self.set_status(&session, SessionStatus::Waiting, &mut after);
        self.run_after(after);
        emit::session(&mut self.state, &self.writer, &session, now_ms(), |_| {
            AdapterEvent::Request {
                session: session.clone(),
                request: ui,
            }
        });
    }

    /// 取走挂起请求；会话对不上就放回去，别让它无声消失
    fn take_pending(
        &mut self,
        request: &RequestId,
        session: &SessionId,
    ) -> Result<PendingRequest, Error> {
        let Some(pending) = self.state.pending_requests.remove(request) else {
            return Err(Error::business(crate::protocol::AdapterError {
                code: crate::protocol::ErrorCode::Protocol,
                message: format!("unknown request `{request}`"),
                retryable: false,
                session: Some(session.clone()),
                turn: None,
            }));
        };
        if pending.session != *session {
            self.state.pending_requests.insert(request.clone(), pending);
            return Err(unknown_session(session));
        }
        Ok(pending)
    }

    /// 请求结算后重算会话状态，并放行被闸门挡住的后续动作
    fn refresh_status(&mut self, session: &SessionId) -> Result<(), Error> {
        let Some(status) = self.status_for(session) else {
            return Err(unknown_session(session));
        };
        let mut after = Vec::new();
        self.set_status(session, status, &mut after);
        self.run_after(after);
        Ok(())
    }

    pub(super) fn ui_response(&mut self, params: Value) -> Result<Dispatch, Error> {
        let params: UiResponseParams = decode(params)?;
        let pending = self.take_pending(&params.request, &params.session)?;
        let answer = match &pending.reply {
            PendingReply::Permission => {
                permission_answer(&pending.request, &params.value).map(Answer::Permission)
            }
            PendingReply::Elicitation(form) => form::answer(form, &params.value)
                .map(Answer::Elicitation)
                .map_err(|error| Error::invalid_params(error.to_string())),
        };
        let answer = match answer {
            Ok(answer) => answer,
            Err(error) => {
                self.state
                    .pending_requests
                    .insert(params.request.clone(), pending);
                return Err(error);
            }
        };

        match answer {
            Answer::Permission(option) => {
                if let Err(error) = answer::permission_selected(&self.acp, &pending.acp, &option) {
                    eprintln!("[acp] permission answer failed: {error}");
                }
            }
            Answer::Elicitation(content) => {
                if let Err(error) = answer::elicitation_accept(&self.acp, &pending.acp, content) {
                    eprintln!("[acp] elicitation answer failed: {error}");
                }
            }
        }

        self.refresh_status(&params.session)?;
        emit::session(
            &mut self.state,
            &self.writer,
            &params.session,
            now_ms(),
            |_| AdapterEvent::RequestResolved {
                session: params.session.clone(),
                request: params.request.clone(),
                value: params.value.clone(),
            },
        );
        Ok(Dispatch::Reply(Reply::ok(Value::Null)))
    }

    /// 用户放弃请求：撤回对应的 ACP 反向请求，不当作答案
    pub(super) fn ui_dismiss(&mut self, params: Value) -> Result<Dispatch, Error> {
        let params: UiDismissParams = decode(params)?;
        let pending = self.take_pending(&params.request, &params.session)?;
        match &pending.reply {
            PendingReply::Permission => {
                if let Err(error) = answer::permission_cancelled(&self.acp, &pending.acp) {
                    eprintln!("[acp] permission dismiss failed: {error}");
                }
            }
            PendingReply::Elicitation(_) => {
                if let Err(error) = answer::elicitation_cancel(&self.acp, &pending.acp) {
                    eprintln!("[acp] elicitation dismiss failed: {error}");
                }
            }
        }

        self.refresh_status(&params.session)?;
        emit::session(
            &mut self.state,
            &self.writer,
            &params.session,
            now_ms(),
            |_| AdapterEvent::RequestCancelled {
                session: params.session.clone(),
                request: params.request.clone(),
                reason: RequestCancelReason::Dismissed,
            },
        );
        Ok(Dispatch::Reply(Reply::ok(Value::Null)))
    }

    /// 撤销一个会话的全部待应答请求：回 ACP 取消，可选发事件
    pub(super) fn cancel_pending_session(
        &mut self,
        session: &SessionId,
        reason: RequestCancelReason,
        emit_events: bool,
    ) {
        for pending in self.state.drain_pending_for_session(session) {
            match &pending.reply {
                PendingReply::Permission => {
                    let _ = answer::permission_cancelled(&self.acp, &pending.acp);
                }
                PendingReply::Elicitation(_) => {
                    let _ = answer::elicitation_cancel(&self.acp, &pending.acp);
                }
            }
            if emit_events {
                let request = pending.request.id;
                emit::session(&mut self.state, &self.writer, session, now_ms(), |_| {
                    AdapterEvent::RequestCancelled {
                        session: session.clone(),
                        request: request.clone(),
                        reason,
                    }
                });
            }
        }
    }

    pub(super) fn expire_requests(&mut self) {
        let now = Instant::now();
        let expired: Vec<RequestId> = self
            .state
            .pending_requests
            .iter()
            .filter(|(_, pending)| pending.expires <= now)
            .map(|(request, _)| request.clone())
            .collect();
        for request in expired {
            let Some(pending) = self.state.pending_requests.remove(&request) else {
                continue;
            };
            self.expire_one(&pending);
            emit::session(
                &mut self.state,
                &self.writer,
                &pending.session,
                now_ms(),
                |_| AdapterEvent::RequestCancelled {
                    session: pending.session.clone(),
                    request: request.clone(),
                    reason: RequestCancelReason::Timeout,
                },
            );
            let Some(status) = self.status_for(&pending.session) else {
                continue;
            };
            let mut after = Vec::new();
            self.set_status(&pending.session, status, &mut after);
            self.run_after(after);
        }
    }

    fn expire_one(&self, pending: &PendingRequest) {
        match &pending.reply {
            PendingReply::Permission => {
                // 超时按拒绝处理：有 reject 选项就选它，没有才回 cancelled
                let reject = pending
                    .request
                    .options
                    .iter()
                    .find(|option| option.destructive)
                    .map(|option| option.id.clone());
                let result = match &reject {
                    Some(option) => answer::permission_selected(&self.acp, &pending.acp, option),
                    None => answer::permission_cancelled(&self.acp, &pending.acp),
                };
                if let Err(error) = result {
                    eprintln!("[acp] permission timeout answer failed: {error}");
                }
            }
            PendingReply::Elicitation(_) => {
                let _ = answer::elicitation_cancel(&self.acp, &pending.acp);
            }
        }
    }

    fn has_active_turn(&self, session: &SessionId) -> bool {
        self.state
            .sessions
            .get(session)
            .is_some_and(|entry| entry.active_turn.is_some())
    }

    /// 状态由剩余请求与活动回合共同决定；同一会话可能同时有多个请求
    fn status_for(&self, session: &SessionId) -> Option<SessionStatus> {
        if self
            .state
            .pending_requests
            .values()
            .any(|pending| &pending.session == session)
        {
            return Some(SessionStatus::Waiting);
        }
        self.state.sessions.get(session).map(|entry| {
            if entry.active_turn.is_some() {
                SessionStatus::Working
            } else {
                SessionStatus::Idle
            }
        })
    }
}

enum Answer {
    Permission(String),
    Elicitation(BTreeMap<String, ElicitationContentValue>),
}

fn permission_answer(request: &UiRequest, value: &Value) -> Result<String, Error> {
    match value {
        Value::String(option) if request.options.iter().any(|item| &item.id == option) => {
            Ok(option.clone())
        }
        _ => Err(Error::invalid_params(
            "approval answer must be an option id",
        )),
    }
}

fn truncate(text: &str, limit: usize) -> String {
    if text.chars().count() <= limit {
        return text.to_owned();
    }
    let mut out: String = text.chars().take(limit).collect();
    out.push('…');
    out
}
