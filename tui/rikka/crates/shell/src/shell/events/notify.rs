//! 目标活跃判定与完成提醒。

use tui_model::{GoalPhase, SessionId};

use crate::attention::{AttentionItem, AttentionPriority};

use super::super::Shell;

impl Shell {
    /// 目标正在跑：这个会话的回合收尾不提醒
    pub(super) fn goal_active(&self, session: &SessionId) -> bool {
        self.state
            .sessions
            .get(session)
            .and_then(|entry| entry.goal.as_ref())
            .is_some_and(|goal| goal.phase == GoalPhase::Active)
    }

    pub(super) fn mark_completion(&mut self, session: &SessionId, watched: bool) {
        if watched {
            return;
        }
        let title = self
            .state
            .sessions
            .get(session)
            .map(|entry| entry.meta.title.clone())
            .unwrap_or_else(|| session.as_str().to_owned());
        if let Some(entry) = self.state.sessions.get_mut(session) {
            entry.unread = entry.unread.saturating_add(1);
        }
        self.state.attention.push(AttentionItem {
            session: session.clone(),
            request: None,
            priority: AttentionPriority::Completion,
            title,
        });
    }
}
