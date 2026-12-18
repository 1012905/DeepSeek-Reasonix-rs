//! 回合：prompt 立即应答、异步 ACP、取消与收尾

use std::collections::{BTreeMap, BTreeSet};
use std::thread;
use std::time::Instant;

use agent_client_protocol_schema::v1::{ImageContent, PromptResponse, StopReason};
use serde_json::{Value, json};

use crate::protocol::{
    AdapterError, AdapterEvent, BlobRef, ErrorCode, PromptDelivery, PromptParams, PromptResult,
    RequestCancelReason, SessionId, SessionInterruptParams, SessionStatus, TurnId, caps, method,
};

use super::jobs;
use super::state::{CancelMode, LoadState, QueuedTurn};
use super::{
    After, Dispatch, Error, GatedTurn, Msg, PendingJob, Reply, Server, decode, emit, now_ms,
    to_value, unknown_session,
};

pub(super) struct TurnEnd {
    pub(super) error: Option<AdapterError>,
    pub(super) status: SessionStatus,
    pub(super) clear_queue: bool,
    pub(super) pending_reason: Option<RequestCancelReason>,
    pub(super) notice: Option<(String, BTreeMap<String, String>)>,
}

impl TurnEnd {
    fn completed() -> Self {
        Self {
            error: None,
            status: SessionStatus::Idle,
            clear_queue: false,
            pending_reason: Some(RequestCancelReason::Superseded),
            notice: None,
        }
    }

    fn completed_with_notice(code: &str, message: &str) -> Self {
        let mut notice = Self::completed();
        notice.notice = Some((
            code.to_owned(),
            BTreeMap::from([("message".to_owned(), message.to_owned())]),
        ));
        notice
    }

    fn failed(error: AdapterError) -> Self {
        Self {
            error: Some(error),
            status: SessionStatus::Idle,
            clear_queue: true,
            pending_reason: Some(RequestCancelReason::Superseded),
            notice: None,
        }
    }

    fn cancelled(session: &SessionId, turn: &TurnId, mode: Option<CancelMode>) -> Self {
        Self {
            error: Some(cancelled_error(session, turn)),
            status: SessionStatus::Idle,
            clear_queue: !matches!(
                mode,
                Some(CancelMode::Interrupt | CancelMode::UserKeepQueue)
            ),
            pending_reason: Some(RequestCancelReason::Superseded),
            notice: None,
        }
    }
}

/// 一次已受理的提示：turn id 与应答之后要补的动作
pub(super) struct Begun {
    pub(super) turn: TurnId,
    pub(super) after: Vec<After>,
}

impl Server {
    pub(super) fn prompt(&mut self, params: Value) -> Result<Dispatch, Error> {
        let params: PromptParams = decode(params)?;
        let begun = self.begin_prompt(params)?;
        Ok(Dispatch::Reply(Reply::with(
            to_value(&PromptResult { turn: begun.turn }),
            begun.after,
        )))
    }

    /// prompt 与 `command.invoke` 共用：受理、排队或打断，返回要发的事件
    pub(super) fn begin_prompt(&mut self, params: PromptParams) -> Result<Begun, Error> {
        self.require_cap(&[caps::CHAT_STREAM, caps::PROMPT_SEND], method::PROMPT)?;
        if params.delivery != PromptDelivery::Steer {
            self.require_cap(&[caps::PROMPT_DELIVERY], method::PROMPT)?;
        }

        let Some((active, acp, prompt_inflight, load)) =
            self.state.sessions.get(&params.session).map(|session| {
                (
                    session.active_turn.clone(),
                    session.acp.clone(),
                    session.prompt_inflight,
                    session.load,
                )
            })
        else {
            return Err(unknown_session(&params.session));
        };

        // 附件字节先换图片块：引用缺失就整条拒绝，不排进任何队列
        let images = self.attachment_images(&params.session, &params.attachments)?;

        // 兜底：用户直接对着空会话说话，先把历史要回来，再按载入中排队
        // 这条路没有 attach 带来的清单，按空集合恢复
        if load == LoadState::NotLoaded {
            self.begin_restore(&params.session, Vec::new())?;
        }

        // 历史还没就绪：受理回合但排队，载入成功后从这里启动
        if load != LoadState::Ready {
            let turn = self.state.allocate_turn();
            let delivery = params.delivery;
            let Some(session) = self.state.sessions.get_mut(&params.session) else {
                return Err(unknown_session(&params.session));
            };
            session.queued.push(QueuedTurn {
                turn: turn.clone(),
                text: params.text.clone(),
                delivery,
                images,
                attachments: params.attachments.clone(),
            });
            return Ok(Begun {
                turn,
                after: Vec::new(),
            });
        }

        if let Some(active) = active {
            let turn = self.state.allocate_turn();
            let delivery = params.delivery;
            {
                let Some(session) = self.state.sessions.get_mut(&params.session) else {
                    return Err(unknown_session(&params.session));
                };
                let queued = QueuedTurn {
                    turn: turn.clone(),
                    text: params.text.clone(),
                    delivery,
                    images,
                    attachments: params.attachments.clone(),
                };
                // Interrupt 是“立刻改主意”：要排到已排队的 FollowUp/Steer 前面
                if delivery == PromptDelivery::Interrupt {
                    session.queued.insert(0, queued);
                } else {
                    session.queued.push(queued);
                }
            }
            match delivery {
                PromptDelivery::Interrupt => {
                    if prompt_inflight {
                        let _ = self
                            .acp
                            .notify("session/cancel", json!({ "sessionId": acp }));
                        if let Some(session) = self.state.sessions.get_mut(&params.session) {
                            session.cancel = Some(CancelMode::Interrupt);
                            session.cancel_deadline = Some(Instant::now() + self.cancel_grace);
                        }
                        // agent 可能正卡在权限请求上：先撤掉，取消通知才能生效
                        self.cancel_pending_session(
                            &params.session,
                            RequestCancelReason::Superseded,
                            true,
                        );
                    } else {
                        // 回合还压在闸门里，没有 ACP 调用可取消；下一个 tick 立刻本地收尾
                        if let Some(session) = self.state.sessions.get_mut(&params.session) {
                            session.cancel = Some(CancelMode::Interrupt);
                            session.cancel_deadline = Some(Instant::now());
                        }
                    }
                    Ok(Begun {
                        turn,
                        after: Vec::new(),
                    })
                }
                PromptDelivery::FollowUp => Ok(Begun {
                    turn,
                    after: Vec::new(),
                }),
                PromptDelivery::Steer => {
                    let notice = AdapterEvent::Notice {
                        session: Some(params.session.clone()),
                        code: "prompt.steer_queued".to_owned(),
                        params: BTreeMap::from([("turn".to_owned(), active.to_string())]),
                    };
                    Ok(Begun {
                        turn,
                        after: vec![After::Event {
                            session: params.session,
                            event: notice,
                        }],
                    })
                }
            }
        } else {
            if prompt_inflight {
                return Err(Error::business(AdapterError {
                    code: ErrorCode::Cancelled,
                    message: "previous turn is still finishing; retry after the agent responds"
                        .to_owned(),
                    retryable: true,
                    session: Some(params.session),
                    turn: None,
                }));
            }
            let turn = self.state.allocate_turn();
            if let Some(session) = self.state.sessions.get_mut(&params.session) {
                session.active_turn = Some(turn.clone());
            }
            Ok(Begun {
                turn: turn.clone(),
                after: vec![After::StartTurn {
                    session: params.session,
                    turn,
                    text: params.text,
                    delivery: params.delivery,
                    images,
                    attachments: params.attachments,
                }],
            })
        }
    }

    pub(super) fn session_interrupt(&mut self, params: Value) -> Result<Dispatch, Error> {
        let params: SessionInterruptParams = decode(params)?;
        self.require_cap(&[caps::SESSIONS_INTERRUPT], method::SESSION_INTERRUPT)?;
        if params.keep_queue {
            self.require_cap(
                &[caps::SESSIONS_INTERRUPT_KEEP_QUEUE],
                method::SESSION_INTERRUPT,
            )?;
        }
        let Some((active, acp, prompt_inflight)) =
            self.state.sessions.get(&params.session).map(|session| {
                (
                    session.active_turn.clone(),
                    session.acp.clone(),
                    session.prompt_inflight,
                )
            })
        else {
            return Err(unknown_session(&params.session));
        };

        if active.is_none() {
            if prompt_inflight {
                let _ = self
                    .acp
                    .notify("session/cancel", json!({ "sessionId": acp }));
            }
            if !params.keep_queue {
                self.discard_queued(&params.session);
            }
            return Ok(Dispatch::Reply(Reply::ok(Value::Null)));
        }

        if prompt_inflight {
            let _ = self
                .acp
                .notify("session/cancel", json!({ "sessionId": acp }));
        }
        if let Some(session) = self.state.sessions.get_mut(&params.session) {
            session.cancel = Some(if params.keep_queue {
                CancelMode::UserKeepQueue
            } else {
                CancelMode::User
            });
            // 还没发出 ACP 调用的回合不需要宽限，下一个 tick 直接收尾
            session.cancel_deadline = Some(if prompt_inflight {
                Instant::now() + self.cancel_grace
            } else {
                Instant::now()
            });
        }
        if !params.keep_queue {
            self.discard_queued(&params.session);
        }
        self.cancel_pending_session(&params.session, RequestCancelReason::Superseded, true);
        Ok(Dispatch::Reply(Reply::ok(Value::Null)))
    }

    pub(super) fn start_turn(
        &mut self,
        session: SessionId,
        turn: TurnId,
        text: String,
        delivery: PromptDelivery,
        images: Vec<ImageContent>,
        attachments: Vec<BlobRef>,
    ) {
        let Some(entry) = self.state.sessions.get_mut(&session) else {
            return;
        };
        entry.active_turn = Some(turn.clone());
        entry.prompt_inflight = false;
        entry.prompt_stale = false;
        entry.cancel = None;
        entry.cancel_deadline = None;
        entry.meta.status = SessionStatus::Working;
        entry.meta.updated_at_ms = now_ms();
        if entry.title_auto
            && let Some(title) = auto_title(&text)
        {
            entry.meta.title = title;
            entry.title_auto = false;
        }
        let meta = entry.meta.clone();

        self.run_after(vec![
            After::Event {
                session: session.clone(),
                event: AdapterEvent::SessionUpdated { meta },
            },
            After::Event {
                session: session.clone(),
                event: AdapterEvent::TurnStarted {
                    session: session.clone(),
                    turn: turn.clone(),
                },
            },
            After::Event {
                session: session.clone(),
                event: AdapterEvent::UserMessage {
                    session: session.clone(),
                    turn: turn.clone(),
                    text: text.clone(),
                    delivery,
                    attachments,
                },
            },
        ]);

        // 并发闸门只延迟 ACP 调用；回合已受理，事件与状态先照常发
        if self.has_turn_slot() {
            self.launch_turn(session, turn, text, images);
        } else {
            self.gated.push_back(GatedTurn {
                session,
                turn,
                text,
                images,
            });
        }
    }

    fn has_turn_slot(&self) -> bool {
        self.max_concurrent_turns == 0 || self.state.inflight_turns() < self.max_concurrent_turns
    }

    /// 有额度就按受理顺序放出被闸门挡住的回合；已被取消的跳过
    pub(super) fn pump_gate(&mut self) {
        while self.has_turn_slot() {
            let Some(next) = self.gated.pop_front() else {
                break;
            };
            let still_active = self.state.sessions.get(&next.session).is_some_and(|entry| {
                entry.active_turn.as_ref() == Some(&next.turn) && !entry.prompt_inflight
            });
            if still_active {
                self.launch_turn(next.session, next.turn, next.text, next.images);
            }
        }
    }

    fn launch_turn(
        &mut self,
        session: SessionId,
        turn: TurnId,
        text: String,
        images: Vec<ImageContent>,
    ) {
        let Some(entry) = self.state.sessions.get_mut(&session) else {
            return;
        };
        if entry.active_turn.as_ref() != Some(&turn) || entry.prompt_inflight {
            return;
        }
        entry.prompt_inflight = true;
        entry.prompt_stale = false;
        let acp = entry.acp.clone();

        self.next_job += 1;
        let job = self.next_job;
        self.pending_jobs.insert(
            job,
            PendingJob::Prompt {
                session: session.clone(),
                turn: turn.clone(),
            },
        );
        let conn = self.acp.clone();
        let tx = self.msg_tx.clone();
        thread::spawn(move || {
            let result = jobs::run_prompt(&conn, &acp, text, images);
            let _ = tx.send(Msg::JobDone(job, result));
        });
    }

    pub(super) fn on_prompt_done(
        &mut self,
        job: u64,
        result: Result<PromptResponse, crate::acp::Error>,
    ) {
        let Some(PendingJob::Prompt { session, turn }) = self.pending_jobs.remove(&job) else {
            eprintln!("[acp] prompt result for an unknown job `{job}`");
            return;
        };
        if let Some(entry) = self.state.sessions.get_mut(&session) {
            entry.prompt_inflight = false;
            entry.prompt_stale = false;
        }
        let mode = self
            .state
            .sessions
            .get(&session)
            .and_then(|session| session.cancel);

        let end = match result {
            Ok(response) => match response.stop_reason {
                StopReason::EndTurn => TurnEnd::completed(),
                StopReason::Cancelled => TurnEnd::cancelled(&session, &turn, mode),
                StopReason::Refusal => TurnEnd::failed(AdapterError {
                    code: ErrorCode::Protocol,
                    message: "agent refused to continue the turn".to_owned(),
                    retryable: false,
                    session: Some(session.clone()),
                    turn: Some(turn.clone()),
                }),
                StopReason::MaxTokens => TurnEnd::completed_with_notice(
                    "acp.max_tokens",
                    "agent reached its token limit",
                ),
                StopReason::MaxTurnRequests => TurnEnd::completed_with_notice(
                    "acp.max_turn_requests",
                    "agent reached its request limit",
                ),
                _ => TurnEnd::completed(),
            },
            Err(error) => {
                if mode.is_some() {
                    TurnEnd::cancelled(&session, &turn, mode)
                } else {
                    let mut mapped = self.map_acp_error(&error);
                    mapped.session = Some(session.clone());
                    mapped.turn = Some(turn.clone());
                    TurnEnd::failed(mapped)
                }
            }
        };
        self.finish_turn(&session, &turn, end);
        // 取消兜底后 turn 已本地收尾，迟到的响应只负责解除会话占用并启动保留的队列
        self.start_next_queued(&session);
        self.pump_gate();
    }

    pub(super) fn finish_turn(&mut self, session: &SessionId, turn: &TurnId, end: TurnEnd) {
        let Some(entry) = self.state.sessions.get_mut(session) else {
            return;
        };
        if entry.active_turn.as_ref() != Some(turn) {
            return;
        }
        entry.active_turn = None;
        entry.cancel = None;
        entry.cancel_deadline = None;
        entry.meta.status = end.status;
        entry.meta.updated_at_ms = now_ms();
        let meta = entry.meta.clone();

        // 还没真正发出的回合被取消时，从闸门队列里摘掉
        self.gated
            .retain(|queued| !(queued.session == *session && queued.turn == *turn));

        if let Some(reason) = end.pending_reason {
            self.cancel_pending_session(session, reason, true);
        }
        emit::session(&mut self.state, &self.writer, session, now_ms(), |_| {
            AdapterEvent::SessionUpdated { meta }
        });

        let ended_at = now_ms();
        match end.error {
            Some(error) => {
                emit::session(&mut self.state, &self.writer, session, ended_at, |_| {
                    AdapterEvent::TurnFailed {
                        session: session.clone(),
                        turn: turn.clone(),
                        error,
                        ended_at_ms: Some(ended_at),
                    }
                });
            }
            None => {
                emit::session(&mut self.state, &self.writer, session, ended_at, |_| {
                    AdapterEvent::TurnCompleted {
                        session: session.clone(),
                        turn: turn.clone(),
                        usage: None,
                        ended_at_ms: Some(ended_at),
                    }
                });
                if let Some((code, params)) = end.notice {
                    emit::session(&mut self.state, &self.writer, session, ended_at, |_| {
                        AdapterEvent::Notice {
                            session: Some(session.clone()),
                            code,
                            params,
                        }
                    });
                }
            }
        }

        if end.clear_queue {
            self.discard_queued(session);
        }
        if end.status == SessionStatus::Idle {
            self.start_next_queued(session);
        }
    }

    /// 丢弃排队回合时补完整的终止记录；不能只清队列，否则前端侧用户消息没有下文
    fn discard_queued(&mut self, session: &SessionId) {
        let Some(entry) = self.state.sessions.get_mut(session) else {
            return;
        };
        let queued = std::mem::take(&mut entry.queued);
        for queued in queued {
            self.discard_queued_turn(session, queued);
        }
    }

    fn discard_queued_turn(&mut self, session: &SessionId, queued: QueuedTurn) {
        let error = discarded_error(session, &queued.turn);
        self.close_queued_turn(session, queued, error);
    }

    /// 载入失败时排队回合要一并收尾，错误说明载入没成
    pub(super) fn fail_queued(&mut self, session: &SessionId, message: &str) {
        let Some(entry) = self.state.sessions.get_mut(session) else {
            return;
        };
        let queued = std::mem::take(&mut entry.queued);
        for queued in queued {
            let error = AdapterError {
                code: ErrorCode::Protocol,
                message: message.to_owned(),
                retryable: true,
                session: Some(session.clone()),
                turn: Some(queued.turn.clone()),
            };
            self.close_queued_turn(session, queued, error);
        }
    }

    /// 排队回合的完整终止记录：用户消息不能没有下文
    fn close_queued_turn(&mut self, session: &SessionId, queued: QueuedTurn, error: AdapterError) {
        let at = now_ms();
        emit::session(&mut self.state, &self.writer, session, at, |_| {
            AdapterEvent::TurnStarted {
                session: session.clone(),
                turn: queued.turn.clone(),
            }
        });
        emit::session(&mut self.state, &self.writer, session, at, |_| {
            AdapterEvent::UserMessage {
                session: session.clone(),
                turn: queued.turn.clone(),
                text: queued.text.clone(),
                delivery: queued.delivery,
                attachments: queued.attachments.clone(),
            }
        });
        emit::session(&mut self.state, &self.writer, session, at, |_| {
            AdapterEvent::TurnFailed {
                session: session.clone(),
                turn: queued.turn.clone(),
                error,
                ended_at_ms: Some(at),
            }
        });
    }

    pub(super) fn start_next_queued(&mut self, session: &SessionId) {
        let Some(entry) = self.state.sessions.get_mut(session) else {
            return;
        };
        if entry.active_turn.is_some()
            || entry.prompt_inflight
            || entry.meta.status != SessionStatus::Idle
        {
            return;
        }
        let Some(next) = entry.queued.first().cloned() else {
            return;
        };
        entry.queued.remove(0);
        self.start_turn(
            session.clone(),
            next.turn,
            next.text,
            next.delivery,
            next.images,
            next.attachments,
        );
    }

    pub(super) fn expire_cancels(&mut self) {
        let now = Instant::now();
        // 响应已经回来、只等 marker 追平的回合不算“agent 没返回”；否则持续流式输出会误触发兜底
        let deferred: BTreeSet<SessionId> = self
            .deferred_prompts
            .iter()
            .filter_map(|(job, _, _)| match self.pending_jobs.get(job) {
                Some(PendingJob::Prompt { session, .. }) => Some(session.clone()),
                _ => None,
            })
            .collect();
        let expired: Vec<(SessionId, TurnId, Option<CancelMode>)> = self
            .state
            .sessions
            .iter()
            .filter_map(|(session, entry)| {
                let deadline = entry.cancel_deadline?;
                if deadline > now || deferred.contains(session) {
                    return None;
                }
                Some((session.clone(), entry.active_turn.clone()?, entry.cancel))
            })
            .collect();
        for (session, turn, mode) in expired {
            // 旧调用还挂着，但不能再占全局额度，否则一个不响应取消的 agent 会拖住所有会话
            if let Some(entry) = self.state.sessions.get_mut(&session)
                && entry.active_turn.as_ref() == Some(&turn)
            {
                entry.prompt_stale = true;
            }
            let mut end = TurnEnd::cancelled(&session, &turn, mode);
            // 宽限期内 agent 没回来：Interrupt 提示无法安全发出，排队照旧丢弃；
            // 只有 keep_queue 明确要求保留的 follow_up 留下，迟到的应答会解除占用并启动队列
            end.clear_queue = !matches!(mode, Some(CancelMode::UserKeepQueue));
            self.finish_turn(&session, &turn, end);
        }
    }

    pub(super) fn set_status(
        &mut self,
        session: &SessionId,
        status: SessionStatus,
        after: &mut Vec<After>,
    ) {
        let Some(entry) = self.state.sessions.get_mut(session) else {
            return;
        };
        entry.meta.status = status;
        entry.meta.updated_at_ms = now_ms();
        let meta = entry.meta.clone();
        after.push(After::Event {
            session: session.clone(),
            event: AdapterEvent::SessionUpdated { meta },
        });
    }
}

fn auto_title(text: &str) -> Option<String> {
    let title: String = text
        .trim()
        .chars()
        .map(|ch| if ch.is_control() { ' ' } else { ch })
        .take(32)
        .collect();
    let title = title.trim();
    (!title.is_empty()).then(|| title.to_owned())
}

fn cancelled_error(session: &SessionId, turn: &TurnId) -> AdapterError {
    AdapterError {
        code: ErrorCode::Cancelled,
        message: "turn cancelled".to_owned(),
        retryable: false,
        session: Some(session.clone()),
        turn: Some(turn.clone()),
    }
}

fn discarded_error(session: &SessionId, turn: &TurnId) -> AdapterError {
    AdapterError {
        code: ErrorCode::Cancelled,
        message: "queued turn discarded".to_owned(),
        retryable: false,
        session: Some(session.clone()),
        turn: Some(turn.clone()),
    }
}
