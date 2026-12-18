//! 事件载荷落地：会话元数据、请求、回合终态、待办/子代理/状态字段与目标提醒。

use tui_model::{AdapterEvent, ErrorCode, GoalPhase, SessionId};

use crate::attention::{AttentionItem, priority_for_kind};
use crate::state::{PendingRequest, Retention, TurnOutcome};

use super::super::{EventOrigin, NotificationCandidate, NotificationKind, Shell};

impl Shell {
    pub(super) fn apply_payload(
        &mut self,
        session: &SessionId,
        event: &AdapterEvent,
        at_ms: Option<tui_model::TimestampMs>,
        origin: EventOrigin,
    ) -> Vec<NotificationCandidate> {
        let mut notifications = Vec::new();
        if let AdapterEvent::SessionRemoved { session } = event {
            self.drop_session(session);
            return notifications;
        }

        // 回合真正开起来（或被拒）就不再算排队；断连重放也走这条，回合 id 全局唯一
        match event {
            AdapterEvent::TurnStarted { turn, .. }
            | AdapterEvent::UserMessage { turn, .. }
            | AdapterEvent::TurnFailed { turn, .. } => {
                self.dequeue_turn(session, turn);
            }
            _ => {}
        }

        match event {
            AdapterEvent::SessionCreated { meta } => {
                self.upsert_meta(meta.clone());
                // 新会话还没声明口径；等 `status_usage` 到了再画按钮
                if let Some(entry) = self.state.sessions.get_mut(&meta.id) {
                    entry.usage_mode = None;
                    entry.usage_total = None;
                }
            }
            AdapterEvent::SessionUpdated { meta } => {
                self.upsert_meta(meta.clone());
            }
            _ => {}
        }

        // 只读视图也是「人在看」：轨迹屏开着时不刷未读与提醒
        let watched = self.is_watched(session);
        match event {
            AdapterEvent::Request { request, .. } => {
                if let Some(entry) = self.state.sessions.get_mut(session) {
                    entry.pending_requests.insert(
                        request.id.clone(),
                        PendingRequest {
                            request: request.clone(),
                            responding: false,
                        },
                    );
                }
                if origin.is_live() && !watched {
                    self.state.attention.push(AttentionItem {
                        session: session.clone(),
                        request: Some(request.id.clone()),
                        priority: priority_for_kind(request.kind),
                        title: request.title.clone(),
                    });
                }
                if origin.is_live() {
                    let title = if request.title.trim().is_empty() {
                        self.session_title(session)
                    } else {
                        request.title.clone()
                    };
                    notifications.push(NotificationCandidate {
                        session: session.clone(),
                        kind: NotificationKind::Request,
                        turn: None,
                        request: Some(request.id.clone()),
                        title,
                    });
                }
            }
            AdapterEvent::RequestResolved { request, .. }
            | AdapterEvent::RequestCancelled { request, .. } => {
                self.state.sessions.resolve_request(session, request);
                self.state.attention.remove_request(request);
            }
            AdapterEvent::TurnStarted { .. } => {
                if origin.is_live()
                    && let Some(entry) = self.state.sessions.get_mut(session)
                {
                    entry.goal_stop_notified = false;
                }
            }
            AdapterEvent::TurnCompleted { turn, .. } => {
                // 终态不论实时还是回放都记：回放按页推进，最后落下的就是最近一次
                if let Some(entry) = self.state.sessions.get_mut(session) {
                    entry.last_outcome = Some(TurnOutcome::Completed);
                }
                // 历史页只喂投影；未读与提醒只认实时收尾。goal 运行时每个回合都会
                // 收尾，这里压掉；目标中途停下时 Goal 分支已经提醒，也不再补 Completion
                if origin.is_live() {
                    let goal_active = self.goal_active(session);
                    let goal_stopped = self
                        .state
                        .sessions
                        .get(session)
                        .is_some_and(|entry| entry.goal_stop_notified);
                    if !goal_active && !goal_stopped {
                        self.mark_completion(session, watched);
                        notifications.push(NotificationCandidate {
                            session: session.clone(),
                            kind: NotificationKind::Completion,
                            turn: Some(turn.clone()),
                            request: None,
                            title: self.session_title(session),
                        });
                    }
                    if let Some(entry) = self.state.sessions.get_mut(session) {
                        entry.goal_stop_notified = false;
                    }
                }
            }
            AdapterEvent::TurnFailed { error, .. } => {
                if let Some(entry) = self.state.sessions.get_mut(session) {
                    entry.last_outcome = Some(if error.code == ErrorCode::Cancelled {
                        TurnOutcome::Cancelled
                    } else {
                        TurnOutcome::Failed(error.code)
                    });
                }
                if origin.is_live() {
                    let goal_stopped = self
                        .state
                        .sessions
                        .get(session)
                        .is_some_and(|entry| entry.goal_stop_notified);
                    if error.code != ErrorCode::Cancelled && !goal_stopped {
                        self.mark_completion(session, watched);
                    }
                    if let Some(entry) = self.state.sessions.get_mut(session) {
                        entry.goal_stop_notified = false;
                    }
                }
            }
            AdapterEvent::Todos { todos, .. } => {
                if let Some(entry) = self.state.sessions.get_mut(session) {
                    entry.todos = todos.clone();
                }
            }
            AdapterEvent::Subagents { subagents, .. } => {
                if let Some(entry) = self.state.sessions.get_mut(session) {
                    entry.subagents = subagents.clone();
                }
            }
            AdapterEvent::StatusFields { fields, .. } => {
                if let Some(entry) = self.state.sessions.get_mut(session) {
                    entry.status_fields = fields.clone();
                }
            }
            AdapterEvent::StatusUsage { mode, usage, .. } => {
                if let Some(entry) = self.state.sessions.get_mut(session) {
                    entry.usage_mode = Some(*mode);
                    entry.usage_total = usage.clone();
                }
            }
            AdapterEvent::SessionRewound { .. } => {
                // 累计总量由适配器重算后再发；先把旧值丢掉，避免回退后还显示回退前的数
                if let Some(entry) = self.state.sessions.get_mut(session) {
                    entry.usage_total = None;
                    // 被删回合的结局不能再当最近终态；等下一次收尾再记
                    entry.last_outcome = None;
                    // 回退成功说明适配器已丢弃排队项（运行中的会话各适配器都拒绝回退）
                    entry.queued.clear();
                }
            }
            AdapterEvent::Goal { goal, .. } => {
                let previous = self
                    .state
                    .sessions
                    .get(session)
                    .and_then(|entry| entry.goal.as_ref().map(|goal| goal.phase));
                if let Some(entry) = self.state.sessions.get_mut(session) {
                    entry.goal = goal.clone();
                }
                // 目标从 active 停下来才是值得提醒的那一刻；清空是用户动作，不提醒
                let stopped = previous == Some(GoalPhase::Active)
                    && goal
                        .as_ref()
                        .is_some_and(|goal| goal.phase != GoalPhase::Active);
                if stopped && origin.is_live() {
                    if let Some(entry) = self.state.sessions.get_mut(session) {
                        entry.goal_stop_notified = true;
                    }
                    self.mark_completion(session, watched);
                    notifications.push(NotificationCandidate {
                        session: session.clone(),
                        kind: NotificationKind::Goal,
                        turn: None,
                        request: None,
                        title: self.session_title(session),
                    });
                }
            }
            AdapterEvent::Error { error } => {
                self.state.last_error = Some(error.clone());
                return notifications;
            }
            _ => {}
        }

        if let Some(entry) = self.state.sessions.get_mut(session)
            && entry.retention == Retention::Full
            && let Some(projection) = &mut entry.projection
        {
            match origin {
                EventOrigin::Live => projection.apply_event(event, at_ms),
                EventOrigin::Replay => projection.apply_replayed_event(event, at_ms),
            };
        }
        notifications
    }
}
