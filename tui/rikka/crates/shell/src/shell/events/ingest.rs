//! 事件入口与序号推进：实时/回放分流、缺口修复、附着缓冲、宿主调用收集。

use tui_model::{AdapterEvent, EventNotification, Seq, SessionId, caps};

use crate::projection::{HostCallRequest, SessionProjection};
use crate::state::{LifecycleNotice, Retention};

use super::super::{EventOrigin, Shell, ShellChange, ShellError, protocol_error};
use super::is_terminator;

impl Shell {
    pub fn apply_event(&mut self, notification: EventNotification) -> ShellChange {
        match &notification.event {
            AdapterEvent::Initialized {
                adapter,
                capabilities,
            } => {
                self.state.adapter = adapter.clone();
                self.replace_capabilities(capabilities.clone());
                return ShellChange::default();
            }
            AdapterEvent::CapabilitiesChanged { capabilities } => {
                self.replace_capabilities(capabilities.clone());
                return ShellChange::default();
            }
            AdapterEvent::Suspend { id, title, text } => {
                if !self.state.ever_declared.contains(caps::INTERACTION_SUSPEND) {
                    return self.adapter_failure(protocol_error(
                        "adapter sent `suspend` without declaring `interaction.suspend`",
                    ));
                }
                self.state.suspend = Some(LifecycleNotice {
                    id: id.clone(),
                    title: title.clone(),
                    text: text.clone(),
                });
                return ShellChange::default();
            }
            AdapterEvent::Resume { id } => {
                // `resume` 也撤回退出确认：只声明 `interaction.exit` 的适配器同样发得
                if !self.state.ever_declared.contains(caps::INTERACTION_SUSPEND)
                    && !self.state.ever_declared.contains(caps::INTERACTION_EXIT)
                {
                    return self.adapter_failure(protocol_error(
                        "adapter sent `resume` without declaring `interaction.suspend` or `interaction.exit`",
                    ));
                }
                if self
                    .state
                    .suspend
                    .as_ref()
                    .is_some_and(|suspend| &suspend.id == id)
                {
                    self.state.suspend = None;
                }
                if self
                    .state
                    .exit_request
                    .as_ref()
                    .is_some_and(|exit| &exit.id == id)
                {
                    self.state.exit_request = None;
                }
                return ShellChange::default();
            }
            AdapterEvent::ExitRequest { id, title, text } => {
                if !self.state.ever_declared.contains(caps::INTERACTION_EXIT) {
                    return self.adapter_failure(protocol_error(
                        "adapter sent `exit_request` without declaring `interaction.exit`",
                    ));
                }
                self.state.exit_request = Some(LifecycleNotice {
                    id: id.clone(),
                    title: title.clone(),
                    text: text.clone(),
                });
                return ShellChange::default();
            }
            AdapterEvent::Exited { code } => {
                self.state.adapter_exited = Some(*code);
                return ShellChange::default();
            }
            AdapterEvent::Error { error } if notification.event.session_id().is_none() => {
                self.state.last_error = Some(error.clone());
                return ShellChange::default();
            }
            AdapterEvent::Notice {
                session: None,
                code,
                params,
            } => {
                let detail = params
                    .iter()
                    .map(|(key, value)| format!("{key}={value}"))
                    .collect::<Vec<_>>()
                    .join(",");
                self.state.last_notice = Some(if detail.is_empty() {
                    code.clone()
                } else {
                    format!("{code}: {detail}")
                });
                return ShellChange::default();
            }
            AdapterEvent::Notice {
                session: Some(session),
                code,
                ..
            } if code == "stream_rebuilt" => {
                if let Some(attach) = self.attaching.get_mut(session) {
                    // 在途 attach 读的是重排前的页，撤不回已经应用的条目；收尾后重来
                    attach.rebuild_pending = true;
                    return ShellChange::default();
                }
                // 没人在看的会话也要清投影与序号：留着旧 `last_seq`，下次 attach
                // 拿重排后的页会被整页当重复丢掉。清空后实时事件还会把投影重新造
                // 出来，只含断连之后的尾巴，所以留 `incomplete` 让下次查看从头补
                let watched = self.is_watched(session);
                if let Some(entry) = self.state.sessions.get_mut(session) {
                    entry.projection = watched.then(SessionProjection::new);
                    entry.last_seq = Seq::ZERO;
                    entry.gaps = 0;
                    entry.incomplete = !watched;
                    entry.pending_requests.clear();
                    entry.last_outcome = None;
                }
                if !watched {
                    return ShellChange::default();
                }
                let command = self.start_attach(session.clone(), None);
                return ShellChange {
                    commands: vec![command],
                    ..ShellChange::default()
                };
            }
            _ => {}
        }

        let Some(session) = notification.event.session_id().cloned() else {
            return self.shell_failure(ShellError::ReplyMismatch);
        };
        let Some(seq) = notification.seq else {
            return self.adapter_failure(protocol_error("session event is missing its seq"));
        };

        if self.attaching.contains_key(&session) {
            let last = self
                .state
                .sessions
                .get(&session)
                .map(|entry| entry.last_seq)
                .unwrap_or(Seq::ZERO);
            // 收尾事件即使已经被历史页覆盖也要缓冲：回放不交付，实时副本得在
            // `finish_attach` 里补一次
            let terminator = is_terminator(&notification.event);
            if (seq.0 > last.0 || terminator)
                && let Some(state) = self.attaching.get_mut(&session)
            {
                state.buffered.insert(seq, notification);
            }
            return ShellChange::default();
        }

        // 附着已经结束：历史页可能把同一个 seq 推过了 `last_seq`，实时收尾会被
        // 去重丢掉。回放不交付，这里补一次；`delivered` 保证不会重复执行
        let stale = self
            .state
            .sessions
            .get(&session)
            .is_some_and(|entry| seq.0 <= entry.last_seq.0);
        let terminator = is_terminator(&notification.event);
        if stale && terminator {
            let calls = self.collect_host_calls(&session, &notification.event);
            let mut change = self.apply_sequenced(
                session,
                seq,
                notification.at_ms,
                notification.event,
                true,
                EventOrigin::Live,
            );
            change.host_calls.extend(calls);
            return change;
        }

        self.apply_sequenced(
            session,
            seq,
            notification.at_ms,
            notification.event,
            true,
            EventOrigin::Live,
        )
    }

    pub(in crate::shell) fn apply_sequenced(
        &mut self,
        session: SessionId,
        seq: Seq,
        at_ms: Option<tui_model::TimestampMs>,
        event: AdapterEvent,
        allow_repair: bool,
        origin: EventOrigin,
    ) -> ShellChange {
        let replay = self.state.has(caps::SESSIONS_REPLAY);
        let attached = self.state.sessions.is_attached(&session);
        let already_attaching = self.attaching.contains_key(&session);
        let mut repair_cursor = None;
        {
            let entry = self.ensure_entry(&session);
            if seq.0 <= entry.last_seq.0 {
                return ShellChange::default();
            }
            let expected = entry.last_seq.0.saturating_add(1);
            let gap = seq.0 > expected;
            if gap {
                entry.gaps = entry.gaps.saturating_add(1);
            }
            let can_repair = gap
                && allow_repair
                && replay
                && attached
                && entry.retention == Retention::Full
                && entry.projection.is_some()
                && !already_attaching;
            if can_repair {
                repair_cursor = Some(entry.last_seq.0.to_string());
            } else {
                entry.last_seq = seq;
            }
        }

        if let Some(cursor) = repair_cursor {
            let command = self.start_attach(session.clone(), Some(cursor));
            if let Some(state) = self.attaching.get_mut(&session) {
                state.buffered.insert(
                    seq,
                    EventNotification::session(seq, event).with_at_ms(at_ms),
                );
            }
            return ShellChange {
                commands: vec![command],
                ..ShellChange::default()
            };
        }

        // 本次连接从未声明就发：seq 已经记下，事件丢掉，别让后面的帧当成缺口去补
        if let Some(capability) = event.required_capability()
            && !self.state.ever_declared.contains(capability)
        {
            return self.adapter_failure(protocol_error(format!(
                "adapter sent a payload that requires `{capability}`, which it did not declare"
            )));
        }
        let notifications = self.apply_payload(&session, &event, at_ms, origin);
        let host_calls = if origin.is_live() {
            self.collect_host_calls(&session, &event)
        } else {
            Vec::new()
        };
        ShellChange {
            notifications,
            host_calls,
            ..ShellChange::default()
        }
    }

    /// 回合收尾才交付调用：成功回合交给 app 执行，失败回合就地标未送达
    pub(super) fn collect_host_calls(
        &mut self,
        session: &SessionId,
        event: &AdapterEvent,
    ) -> Vec<HostCallRequest> {
        let (turn, completed) = match event {
            AdapterEvent::TurnCompleted { turn, .. } => (turn, true),
            AdapterEvent::TurnFailed { turn, .. } => (turn, false),
            _ => return Vec::new(),
        };
        let Some(entry) = self.state.sessions.get_mut(session) else {
            return Vec::new();
        };
        let Some(projection) = entry.projection.as_mut() else {
            return Vec::new();
        };
        if completed {
            projection.take_host_calls(session, turn)
        } else {
            projection.abandon_host_calls(turn);
            Vec::new()
        }
    }
}
