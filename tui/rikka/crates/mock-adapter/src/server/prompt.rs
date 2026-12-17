//! 回合请求面：prompt 与压缩

use serde_json::Value;
use tui_model::{
    AdapterEvent, CompactionReason, CompactionState, CompactionStatus, PromptDelivery,
    RequestCancelReason, SessionStatus, TurnId, caps,
};
use tui_protocol::{PromptParams, PromptResult, ResponseError, SessionCompactParams};

use super::state::{cancel_turn, fail_turn_locked, remove_pending_for_session, session_event};
use super::turn::Script;
use super::{
    After, Control, Server, business_error, cancelled_error, decode_params, now_ms, reply,
    to_value, unknown_session,
};

impl Server {
    pub(super) fn prompt(&self, params: Value) -> Result<Control, ResponseError> {
        self.start_prompt(decode_params(params)?, Vec::new())
    }

    /// 开一回合。`prompt` 与 `skill.invoke` 共用这一段：技能触发没有额外的回合语义，
    /// 差异只在用户消息回显带上技能名
    pub(super) fn start_prompt(
        &self,
        params: PromptParams,
        skills: Vec<String>,
    ) -> Result<Control, ResponseError> {
        self.require_cap(caps::CHAT_STREAM, Some(&params.session))?;
        self.require_cap(caps::PROMPT_SEND, Some(&params.session))?;
        if !params.attachments.is_empty() {
            self.require_cap(caps::PROMPT_ATTACHMENTS, Some(&params.session))?;
        }
        if params.delivery != PromptDelivery::Steer {
            self.require_cap(caps::PROMPT_DELIVERY, Some(&params.session))?;
        }
        self.require_uploaded(&params)?;
        let script = Script::parse(&params.text);
        for capability in script.required_capabilities() {
            self.require_cap(capability, Some(&params.session))?;
        }

        let mut events = Vec::new();
        let turn = {
            let mut state = self.state.lock().unwrap();
            if !state.sessions.contains_key(&params.session) {
                return Err(unknown_session(&params.session));
            }
            let active = state
                .sessions
                .get(&params.session)
                .and_then(|entry| entry.active_turn.clone());

            if let Some(active) = active {
                match params.delivery {
                    PromptDelivery::Interrupt => {
                        cancel_turn(&mut state, &params.session, &active);
                        let pending = remove_pending_for_session(
                            &mut state,
                            &params.session,
                            Some(RequestCancelReason::Superseded),
                        );
                        events.extend(pending);
                        let failed = fail_turn_locked(
                            &mut state,
                            &params.session,
                            &active,
                            SessionStatus::Idle,
                            cancelled_error(&params.session, &active),
                            false,
                        );
                        events.extend(failed);
                    }
                    PromptDelivery::FollowUp => {
                        // 排队项等当前回合收尾后由回合线程开新回合；这里只分配 id 并应答
                        state.next_turn += 1;
                        let queued = TurnId::new(format!("t-{}", state.next_turn));
                        if let Some(entry) = state.sessions.get_mut(&params.session) {
                            entry.queued.push((
                                queued.clone(),
                                params.text.clone(),
                                params.attachments.clone(),
                                skills.clone(),
                            ));
                        }
                        let result = to_value(&PromptResult { turn: queued });
                        return Ok(reply(
                            result,
                            events.into_iter().map(After::Event).collect(),
                        ));
                    }
                    PromptDelivery::Steer => {
                        if let Some(event) = session_event(
                            &mut state,
                            &params.session,
                            AdapterEvent::UserMessage {
                                session: params.session.clone(),
                                turn: active.clone(),
                                text: params.text.clone(),
                                delivery: params.delivery,
                                attachments: params.attachments.clone(),
                                skills: skills.clone(),
                            },
                        ) {
                            events.push(event);
                        }
                        let result = to_value(&PromptResult { turn: active });
                        return Ok(reply(
                            result,
                            events.into_iter().map(After::Event).collect(),
                        ));
                    }
                }
            }

            state.next_turn += 1;
            let turn = TurnId::new(format!("t-{}", state.next_turn));
            let meta = {
                let entry = state
                    .sessions
                    .get_mut(&params.session)
                    .expect("session checked above");
                entry.active_turn = Some(turn.clone());
                entry.meta.status = SessionStatus::Working;
                entry.meta.updated_at_ms = now_ms();
                entry.meta.clone()
            };
            if let Some(event) = session_event(
                &mut state,
                &params.session,
                AdapterEvent::SessionUpdated { meta },
            ) {
                events.push(event);
            }
            if let Some(event) = session_event(
                &mut state,
                &params.session,
                AdapterEvent::TurnStarted {
                    session: params.session.clone(),
                    turn: turn.clone(),
                },
            ) {
                events.push(event);
            }
            if !script.injects_goal()
                && let Some(event) = session_event(
                    &mut state,
                    &params.session,
                    AdapterEvent::UserMessage {
                        session: params.session.clone(),
                        turn: turn.clone(),
                        text: params.text.clone(),
                        delivery: params.delivery,
                        attachments: params.attachments.clone(),
                        skills: skills.clone(),
                    },
                )
            {
                events.push(event);
            }
            turn
        };

        let result = to_value(&PromptResult { turn: turn.clone() });
        let mut after: Vec<After> = events.into_iter().map(After::Event).collect();
        after.push(After::SpawnTurn {
            session: params.session,
            turn,
            text: params.text.clone(),
            attachments: params.attachments.clone(),
            script,
        });
        Ok(reply(result, after))
    }

    /// 附件必须在 `prompt` 之前经 `blob.put` 收齐，且 mime、总长与 sha256 对得上
    fn require_uploaded(&self, params: &PromptParams) -> Result<(), ResponseError> {
        if params.attachments.is_empty() {
            return Ok(());
        }
        let state = self.state.lock().unwrap();
        let Some(session) = state.sessions.get(&params.session) else {
            return Err(unknown_session(&params.session));
        };
        for attachment in &params.attachments {
            if !session.blob_matches(attachment) {
                return Err(business_error(
                    format!("attachment `{}` was not uploaded", attachment.id),
                    Some(params.session.clone()),
                ));
            }
        }
        Ok(())
    }

    /// 压缩一次会话上下文：先报运行中，再报完成。摘要与 token 都是脚本固定值，
    /// 前端不该自己估算这些数字
    pub(super) fn session_compact(&self, params: Value) -> Result<Control, ResponseError> {
        let params: SessionCompactParams = decode_params(params)?;
        self.require_cap(caps::SESSIONS_COMPACT, Some(&params.session))?;
        let events = {
            let mut state = self.state.lock().unwrap();
            if !state.sessions.contains_key(&params.session) {
                return Err(unknown_session(&params.session));
            }
            state.next_compaction += 1;
            let id = format!("compact-{}", state.next_compaction);
            let compaction = |status, summary: Option<&str>, after| AdapterEvent::Compaction {
                session: params.session.clone(),
                compaction: CompactionState {
                    id: id.clone(),
                    reason: CompactionReason::Manual,
                    status,
                    summary: summary.map(str::to_owned),
                    tokens_before: Some(48_000),
                    tokens_after: after,
                    error: None,
                },
            };
            let mut events = Vec::new();
            for event in [
                compaction(CompactionStatus::Running, None, None),
                compaction(
                    CompactionStatus::Completed,
                    Some("早先的对话已折叠为要点：会话、投影与压缩三条线。"),
                    Some(6_400),
                ),
            ] {
                if let Some(notification) = session_event(&mut state, &params.session, event) {
                    events.push(notification);
                }
            }
            events
        };

        Ok(reply(
            Value::Null,
            events.into_iter().map(After::Event).collect(),
        ))
    }
}
