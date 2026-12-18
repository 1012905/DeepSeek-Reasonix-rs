//! 附着页面：发起请求、接管缓冲与收尾摊平。

use std::collections::BTreeMap;

use tui_model::{AdapterCommand, AdapterRequest, Seq, SessionId, caps};

use crate::projection::SessionProjection;

use super::super::{
    ATTACH_PAGE_LIMIT, AttachEnd, AttachState, CommandKind, EventOrigin, Shell, ShellChange,
};

impl Shell {
    pub(in crate::shell) fn start_attach(
        &mut self,
        session: SessionId,
        cursor: Option<String>,
    ) -> AdapterRequest {
        let request = self.send_attach(session.clone(), cursor.clone());
        let previous = self.attaching.insert(
            session.clone(),
            AttachState {
                page: request.id,
                cursor,
                buffered: BTreeMap::new(),
                rebuild_pending: false,
            },
        );
        // 新一轮接管旧一轮：旧一轮缓冲的实时事件要有人收，不能随状态一起丢
        if let Some(previous) = previous
            && let Some(state) = self.attaching.get_mut(&session)
        {
            state.buffered.extend(previous.buffered);
        }
        if let Some(entry) = self.state.sessions.get_mut(&session) {
            entry.loading = true;
        }
        request
    }

    pub(in crate::shell) fn send_attach(
        &mut self,
        session: SessionId,
        cursor: Option<String>,
    ) -> AdapterRequest {
        // 恢复未载入的会话要按当前清单重连 MCP：集合只存在前端，attach 时一起带下去
        let mcp = if self.state.has(caps::MCP_SESSION) {
            self.state.inject.mcp.clone()
        } else {
            Vec::new()
        };
        self.start_command(
            CommandKind::Attach {
                session: session.clone(),
            },
            AdapterCommand::AttachSession {
                session,
                cursor,
                limit: Some(ATTACH_PAGE_LIMIT),
                mcp,
            },
        )
    }

    /// 附着收尾：缓冲的事件在这里摊平。它们是实时事件而不是回放——照常执行
    /// 宿主调用、照常发通知；只有历史页才是回放
    pub(in crate::shell) fn finish_attach(
        &mut self,
        session: &SessionId,
        end: AttachEnd,
    ) -> ShellChange {
        let Some(state) = self.attaching.remove(session) else {
            return ShellChange::default();
        };
        let rebuild = state.rebuild_pending;
        let failed = matches!(end, AttachEnd::Failed);
        let mut change = ShellChange::default();
        if let Some(entry) = self.state.sessions.get_mut(session) {
            entry.loading = false;
            match end {
                AttachEnd::Done => {
                    entry.gaps = 0;
                    entry.incomplete = false;
                }
                AttachEnd::Failed => {}
                AttachEnd::Abandoned => {
                    // 没人看的历史只取到一半：下次查看从零重放，不能把半截投影当好
                    if entry.projection.is_some() {
                        entry.incomplete = true;
                    }
                }
            }
        }
        for (seq, notification) in state.buffered {
            let applied = self.apply_sequenced(
                session.clone(),
                seq,
                notification.at_ms,
                notification.event.clone(),
                false,
                EventOrigin::Live,
            );
            change.merge(applied);
            // 历史页可能已经覆盖了这次收尾（缓冲事件因 seq 重复被丢掉），
            // 但回放不交付；缓冲的是实时事件，调用要在这补一次
            change
                .host_calls
                .extend(self.collect_host_calls(session, &notification.event));
        }
        if let Some(entry) = self.state.sessions.get_mut(session)
            && (failed || matches!(end, AttachEnd::Abandoned) || entry.gaps > 0)
        {
            entry.incomplete = true;
        }
        // 附着期间回放被重排：这一页连同缓冲都已过期，按新回放重新附着。
        // 已经没人看的会话不再重启，留 `incomplete` 给下一次查看
        if rebuild && !matches!(end, AttachEnd::Abandoned) {
            if let Some(entry) = self.state.sessions.get_mut(session) {
                entry.projection = Some(SessionProjection::new());
                entry.last_seq = Seq::ZERO;
                entry.gaps = 0;
                entry.incomplete = false;
                entry.pending_requests.clear();
                entry.last_outcome = None;
            }
            change
                .commands
                .push(self.start_attach(session.clone(), None));
        }
        change
    }
}
