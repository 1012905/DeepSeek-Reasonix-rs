//! 会话占用：附着、只读查看、补历史、加载看护与保留淘汰。

use tui_model::{AdapterRequest, Seq, SessionId, caps};

use crate::projection::SessionProjection;

use super::super::{KEEP_FULL_SESSIONS, Shell, ShellError};

impl Shell {
    /// 让会话进入可见集合。已经可见就只刷新查看时间；加第二个会话要过
    /// `sessions.park`，已有可见会话在跑还要 `sessions.switch_running`
    pub fn attach(&mut self, session: &SessionId) -> Result<Vec<AdapterRequest>, ShellError> {
        if self.state.sessions.get(session).is_none() {
            return Err(ShellError::UnknownSession);
        }
        if self.state.sessions.is_attached(session) {
            self.touch_visible(session);
            return Ok(Vec::new());
        }
        let adding = !self.state.sessions.attached().is_empty();
        if adding {
            self.require(caps::SESSIONS_PARK)?;
            let running = self.state.sessions.attached().iter().any(|id| {
                self.state
                    .sessions
                    .get(id)
                    .is_some_and(|entry| entry.meta.status == tui_model::SessionStatus::Working)
            });
            if running && !self.state.has(caps::SESSIONS_SWITCH_RUNNING) {
                return Err(ShellError::SwitchWhileRunning);
            }
        }

        self.touch_visible(session);
        let commands = self.ensure_history(session).into_iter().collect();
        self.refresh_retention();
        Ok(commands)
    }

    /// 补齐投影：没有投影或标记不完整就从零回放，有缺口就从最后序号续
    ///
    /// 附着与只读查看共用这一段，区别只在谁把会话放进保留名单
    fn ensure_history(&mut self, session: &SessionId) -> Option<AdapterRequest> {
        let replay = self.state.has(caps::SESSIONS_REPLAY);
        let (needs_history, gap_cursor) = self
            .state
            .sessions
            .get(session)
            .map(|entry| {
                if entry.projection.is_none() || entry.incomplete {
                    (true, None)
                } else if entry.gaps > 0 {
                    (true, Some(entry.last_seq.0.to_string()))
                } else {
                    (false, None)
                }
            })
            .unwrap_or((false, None));

        if replay && needs_history {
            if gap_cursor.is_none()
                && let Some(entry) = self.state.sessions.get_mut(session)
            {
                entry.projection = Some(SessionProjection::new());
                entry.last_seq = Seq::ZERO;
                entry.gaps = 0;
                entry.incomplete = false;
                entry.last_outcome = None;
            }
            Some(self.start_attach(session.clone(), gap_cursor))
        } else if !replay
            && self
                .state
                .sessions
                .get(session)
                .is_some_and(|entry| entry.projection.is_none())
        {
            if let Some(entry) = self.state.sessions.get_mut(session) {
                entry.projection = Some(SessionProjection::new());
                entry.incomplete = true;
            }
            self.push_notice(session, "shell.history_unavailable");
            None
        } else {
            None
        }
    }

    /// 关掉一列对话：移出可见集合，保留策略按剩下的可见列重算。纯本地状态，
    /// 没有对应的适配器请求
    pub fn detach(&mut self, session: &SessionId) -> bool {
        let removed = self.state.sessions.detach(session);
        self.state.sessions.mark_viewed(session);
        self.refresh_retention();
        removed
    }

    /// 只读视图开始看这个会话：不附着、不过附着门禁，投影升到完整档并按需补历史
    ///
    /// 与 `attach` 共用 `ensure_history`：轨迹列、轨迹子屏看的是同一份投影，
    /// 只是这些会话不必进可见集合
    pub fn view(&mut self, session: &SessionId) -> Result<Vec<AdapterRequest>, ShellError> {
        if self.state.sessions.get(session).is_none() {
            return Err(ShellError::UnknownSession);
        }
        self.state.sessions.mark_viewed(session);
        self.state.sessions.watch(session);
        self.viewers.insert(session.clone());
        let commands = self.ensure_history(session).into_iter().collect();
        self.refresh_retention();
        Ok(commands)
    }

    /// 只读补历史：不附着、不登记查看者，也不改可见集合。
    /// 供编排在 `view` 或 fork 前载入，投影按 LRU 留在完整档
    pub fn load(&mut self, session: &SessionId) -> Result<Vec<AdapterRequest>, ShellError> {
        if self.state.sessions.get(session).is_none() {
            return Err(ShellError::UnknownSession);
        }
        self.state.sessions.watch(session);
        self.state.sessions.mark_viewed(session);
        self.refresh_retention();
        let commands: Vec<AdapterRequest> = self.ensure_history(session).into_iter().collect();
        let waiting = self
            .state
            .sessions
            .get(session)
            .is_some_and(|entry| entry.loading);
        if !commands.is_empty() || waiting {
            self.loaders.insert(session.clone());
        }
        Ok(commands)
    }

    /// 等别人已经在跑的补历史：只登记看护，不再发一页 attach。
    /// 查看者关列时这段历史仍然有人要，按 `loaders` 一起算「有人在看」
    pub fn hold_load(&mut self, session: &SessionId) {
        self.state.sessions.watch(session);
        self.state.sessions.mark_viewed(session);
        self.loaders.insert(session.clone());
        self.refresh_retention();
    }

    /// 编排补历史结束：撤掉 loader 标记；投影仍按 LRU 留在完整档
    pub fn release_load(&mut self, session: &SessionId) -> bool {
        let removed = self.loaders.remove(session);
        if removed {
            self.refresh_retention();
        }
        removed
    }

    /// 只读视图关了：放回淘汰候选，投影可能随之被回收。
    /// 在途的历史页不在这里取消；收页时发现没人看会按 `AttachEnd::Abandoned` 丢弃并不再续页
    pub fn unview(&mut self, session: &SessionId) -> bool {
        let removed = self.viewers.remove(session);
        if removed {
            self.refresh_retention();
        }
        removed
    }

    /// 淘汰按「可见 ∪ 被看」算：附着会话与轨迹列正在看的会话都留在完整档
    pub(in crate::shell) fn refresh_retention(&mut self) {
        let replay = self.state.has(caps::SESSIONS_REPLAY);
        let mut keep = self.state.sessions.attached().clone();
        keep.extend(self.viewers.iter().cloned());
        keep.extend(self.loaders.iter().cloned());
        self.state
            .sessions
            .enforce_retention(KEEP_FULL_SESSIONS, replay, &keep);
    }

    fn touch_visible(&mut self, session: &SessionId) {
        self.state.sessions.attach(session);
        self.state.sessions.mark_viewed(session);
        self.state.attention.remove_session(session);
    }
}
