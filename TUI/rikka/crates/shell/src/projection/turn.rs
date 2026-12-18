//! 回合状态与收尾：运行判定、末条正文、回灌等待标记。

use tui_model::{AdapterError, TurnId, Usage};

use super::*;

impl SessionProjection {
    /// 还有回合没结束：注入要等它收尾再发
    pub fn is_running(&self) -> bool {
        self.turns
            .iter()
            .any(|turn| turn.status == TurnStatus::Running)
    }

    /// 回合里最后一条非空助手正文；编排事件只带它做摘要
    pub fn last_text(&self, turn: &TurnId) -> Option<&str> {
        let entry = self.turns.iter().find(|entry| &entry.turn == turn)?;
        entry.items.iter().rev().find_map(|item| match item {
            TranscriptItem::Text { text } if !text.trim().is_empty() => Some(text.as_str()),
            _ => None,
        })
    }

    /// 下一回合已经定性（给出用户消息，或自己收尾）：更早的等待标记失效，
    /// 该让落款回到组末。回灌续回合自己会被标成 continuation，组仍然连着
    pub(super) fn clear_awaiting_before(&mut self, index: usize) {
        let mut changed = false;
        for entry in &mut self.turns[..index] {
            if entry.awaiting_continuation {
                entry.awaiting_continuation = false;
                entry.revision = entry.revision.wrapping_add(1);
                changed = true;
            }
        }
        if changed {
            self.revision = self.revision.wrapping_add(1);
        }
    }

    /// 回灌提示词发送失败：撤销等待标记，让落款回到回合末尾
    pub fn clear_awaiting(&mut self, turns: &[TurnId]) -> bool {
        let mut changed = false;
        for id in turns {
            let Some(index) = self.turns.iter().position(|entry| &entry.turn == id) else {
                continue;
            };
            if self.turns[index].awaiting_continuation {
                self.turns[index].awaiting_continuation = false;
                self.turns[index].revision = self.turns[index].revision.wrapping_add(1);
                changed = true;
            }
        }
        if changed {
            self.revision = self.revision.wrapping_add(1);
        }
        changed
    }

    pub(super) fn close_turn(
        &mut self,
        turn: &TurnId,
        status: TurnStatus,
        usage: Option<Usage>,
        error: Option<AdapterError>,
        ended_at_ms: Option<u64>,
        live: bool,
    ) -> bool {
        let Some(index) = self.turns.iter().position(|entry| &entry.turn == turn) else {
            return false;
        };
        // 收尾也是「下一回合已经发生」：没有用户消息的合成回合同样要放回组末落款
        self.clear_awaiting_before(index);
        // 失败收尾不会再有续回合，本回合的等待标记一并清掉；完成收尾要继续压着，
        // 等下一回合定性
        if status == TurnStatus::Failed {
            self.turns[index].awaiting_continuation = false;
        }
        let entry = &mut self.turns[index];
        entry.status = status;
        entry.usage = usage;
        entry.error = error;
        entry.ended_at_ms = ended_at_ms;
        entry.revision = entry.revision.wrapping_add(1);
        if self.open_turn.as_ref() == Some(turn) {
            self.open_turn = None;
        }
        self.finish_rcip(index, live);
        // 回放里失败收尾的回合不会再收到实时收尾，这里就把「回放」落成未送达
        if !live && status == TurnStatus::Failed {
            self.abandon_host_calls(turn);
        }
        self.fold_estimate(index);
        true
    }
}
