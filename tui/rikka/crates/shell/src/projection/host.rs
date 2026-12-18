//! RCIP 流解析与宿主调用的全生命周期：待执行、回填、回灌等待。

use std::collections::BTreeMap;

use tui_model::{SessionId, TimestampMs, TurnId};
use tui_rcip::{CallResult, Piece, RejectReason, ResultStatus, Status, parse_result_message};

use super::*;

impl SessionProjection {
    /// 正文增量先进 RCIP 解析器：普通文本照常进条目，包裹变成宿主调用
    pub(super) fn feed_text(&mut self, index: usize, text: &str, live: bool) {
        self.turns[index]
            .stream
            .get_or_insert_default()
            .push(text, &mut self.pieces);
        self.apply_pieces(index, live);
    }

    /// 回合收尾：没闭合的包裹在这里结算成一条提示，body 一个字都不进正文
    pub(super) fn finish_rcip(&mut self, index: usize, live: bool) {
        let Some(mut stream) = self.turns[index].stream.take() else {
            return;
        };
        stream.finish(&mut self.pieces);
        self.apply_pieces(index, live);
    }

    /// 摊平解析结果。`pieces` 借出的只是容量，摊完还回去；容量过大的那次直接放掉
    fn apply_pieces(&mut self, index: usize, live: bool) {
        let mut pieces = std::mem::take(&mut self.pieces);
        for piece in pieces.drain(..) {
            match piece {
                Piece::Text(text) => self.append_text(index, &text),
                Piece::Call(call) => {
                    let seq = self.turns[index].host_calls;
                    self.turns[index].host_calls = seq.saturating_add(1);
                    let id = format!("{}:{seq}", self.turns[index].turn.as_str());
                    // 回放重建的调用不属于本进程：先标回放，等结果信封或实时
                    // 收尾再定状态；实时收尾时 `take_host_calls` 会恢复成待执行
                    let outcome = if live {
                        None
                    } else {
                        Some(HostOutcome::Replayed)
                    };
                    self.add_item(
                        index,
                        TranscriptItem::HostCall {
                            id,
                            tool: call.tool,
                            body: call.body,
                            outcome,
                        },
                    );
                }
                Piece::Rejected(reason) => self.add_item(
                    index,
                    TranscriptItem::Notice {
                        code: reject_code(reason).to_owned(),
                        params: BTreeMap::new(),
                    },
                ),
            }
        }
        if pieces.capacity() <= MAX_SCRATCH_PIECES {
            self.pieces = pieces;
        }
    }

    /// 交出本回合待执行的调用。同一回合只交一次：重复的收尾帧不再触发执行。
    /// 回放重建的调用带着「回放」，等到实时收尾时恢复成待执行再交出
    pub fn take_host_calls(&mut self, session: &SessionId, turn: &TurnId) -> Vec<HostCallRequest> {
        let Some(index) = self.turns.iter().position(|entry| &entry.turn == turn) else {
            return Vec::new();
        };
        if self.turns[index].delivered {
            return Vec::new();
        }
        self.turns[index].delivered = true;
        let mut revived = false;
        let calls = self.turns[index]
            .items
            .iter_mut()
            .filter_map(|item| match item {
                TranscriptItem::HostCall {
                    id,
                    tool,
                    body,
                    outcome,
                } => {
                    if matches!(
                        outcome,
                        Some(HostOutcome::Undelivered | HostOutcome::Replayed)
                    ) {
                        *outcome = None;
                        revived = true;
                    }
                    outcome.is_none().then(|| HostCallRequest {
                        session: session.clone(),
                        id: id.clone(),
                        tool: tool.clone(),
                        body: body.clone(),
                    })
                }
                _ => None,
            })
            .collect();
        if revived {
            self.turns[index].revision = self.turns[index].revision.wrapping_add(1);
            self.revision = self.revision.wrapping_add(1);
        }
        calls
    }

    /// 回合没成功：本回合还没回填的调用标为未送达，卡片不留「执行中」
    pub fn abandon_host_calls(&mut self, turn: &TurnId) -> bool {
        let Some(index) = self.turns.iter().position(|entry| &entry.turn == turn) else {
            return false;
        };
        self.turns[index].delivered = true;
        let mut changed = false;
        for item in &mut self.turns[index].items {
            if let TranscriptItem::HostCall { outcome, .. } = item
                && matches!(outcome.as_ref(), None | Some(HostOutcome::Replayed))
            {
                *outcome = Some(HostOutcome::Undelivered);
                changed = true;
            }
        }
        if changed {
            self.turns[index].revision = self.turns[index].revision.wrapping_add(1);
            self.revision = self.revision.wrapping_add(1);
        }
        changed
    }

    /// 用户发消息打断了阻塞等待：所有还没回填的调用标为未送达，结果不会再交付
    pub fn abandon_all_pending_host_calls(&mut self) -> bool {
        let mut changed = false;
        for turn in &mut self.turns {
            let mut touched = false;
            for item in &mut turn.items {
                if let TranscriptItem::HostCall { outcome, .. } = item
                    && matches!(outcome.as_ref(), None | Some(HostOutcome::Replayed))
                {
                    *outcome = Some(HostOutcome::Undelivered);
                    touched = true;
                }
            }
            if touched {
                turn.revision = turn.revision.wrapping_add(1);
                changed = true;
            }
        }
        if changed {
            self.revision = self.revision.wrapping_add(1);
        }
        changed
    }

    /// 回填执行结果。条目数与字节数可能不变，靠 `revision` 让视图重建这几行
    pub fn settle_host_calls(
        &mut self,
        reports: &[HostCallResult],
        at_ms: Option<TimestampMs>,
    ) -> bool {
        let mut changed = false;
        let mut touched = Vec::new();
        for report in reports {
            let outcome = host_outcome(&report.result);
            let Some((turn, index)) = self.find_host_call(&report.id) else {
                continue;
            };
            let before = item_cost(&self.turns[turn].items[index]);
            let item = &mut self.turns[turn].items[index];
            let TranscriptItem::HostCall { outcome: slot, .. } = item else {
                continue;
            };
            if slot.as_ref() == Some(&outcome) {
                continue;
            }
            *slot = Some(outcome);
            self.bytes = self
                .bytes
                .saturating_sub(before)
                .saturating_add(item_cost(item));
            if let Some(stamp) = self.turns[turn].stamps.get_mut(index) {
                stamp.end_ms = at_ms;
            }
            touched.push(turn);
            changed = true;
        }
        for turn in touched {
            self.turns[turn].revision = self.turns[turn].revision.wrapping_add(1);
        }
        if changed {
            self.revision = self.revision.wrapping_add(1);
        }
        changed
    }

    /// 标记产出这些宿主调用的回合：结果已作为回灌提示词送出，正在等下一回合。
    /// 返回涉及的回合，发送失败时按同一组 id 清掉等待。
    pub fn mark_awaiting(&mut self, reports: &[HostCallResult]) -> Vec<TurnId> {
        let mut turns: Vec<TurnId> = Vec::new();
        let mut changed = false;
        for report in reports {
            let Some((turn, _)) = self.find_host_call(&report.id) else {
                continue;
            };
            let id = self.turns[turn].turn.clone();
            if !turns.contains(&id) {
                turns.push(id);
            }
            if !self.turns[turn].awaiting_continuation {
                self.turns[turn].awaiting_continuation = true;
                self.turns[turn].revision = self.turns[turn].revision.wrapping_add(1);
                changed = true;
            }
        }
        if changed {
            self.revision = self.revision.wrapping_add(1);
        }
        turns
    }

    /// 用回灌信封补卡片：按 id 对上，补结果全文；回放时连状态和摘要一起补
    ///
    /// 只改已经执行过或回放重建的条目：未执行、未送达的调用不该被一段文本
    /// 改写结局；信封是历史的一部分，回放重放同一段文本会得到同一个状态
    pub(super) fn apply_result_blocks(&mut self, text: &str) -> bool {
        let Some(blocks) = parse_result_message(text) else {
            return false;
        };
        let mut changed = false;
        let mut touched = Vec::new();
        for block in blocks {
            let Some((turn, index)) = self.find_host_call(&block.id) else {
                continue;
            };
            let item = &self.turns[turn].items[index];
            let TranscriptItem::HostCall { tool, outcome, .. } = item else {
                continue;
            };
            // 工具名对不上就不认：信封里的 id 不该指到别的能力
            if tool != &block.tool
                || !matches!(
                    outcome,
                    Some(
                        HostOutcome::Ok { .. } | HostOutcome::Error { .. } | HostOutcome::Replayed
                    )
                )
            {
                continue;
            }
            let next = match block.status {
                ResultStatus::Ok => HostOutcome::Ok {
                    summary: summary_line(&block.text),
                    detail: Some(block.text),
                },
                ResultStatus::Error { code } => HostOutcome::Error {
                    summary: code,
                    detail: Some(block.text),
                },
            };
            if outcome.as_ref() == Some(&next) {
                continue;
            }
            let before = item_cost(item);
            let item = &mut self.turns[turn].items[index];
            let TranscriptItem::HostCall { outcome, .. } = item else {
                continue;
            };
            *outcome = Some(next);
            let after = item_cost(item);
            self.bytes = self.bytes.saturating_sub(before).saturating_add(after);
            // 实时结算已经写过耗时；回放靠这条消息的时间补上
            if let Some(stamp) = self.turns[turn].stamps.get_mut(index)
                && stamp.end_ms.is_none()
            {
                stamp.end_ms = self.current_at_ms;
            }
            touched.push(turn);
            changed = true;
        }
        for turn in touched {
            self.turns[turn].revision = self.turns[turn].revision.wrapping_add(1);
        }
        if changed {
            self.revision = self.revision.wrapping_add(1);
        }
        changed
    }

    /// 按 id 找宿主调用：id 带回合前缀，跨回合唯一
    fn find_host_call(&self, id: &str) -> Option<(usize, usize)> {
        self.turns.iter().enumerate().find_map(|(turn, entry)| {
            entry
                .items
                .iter()
                .position(|item| matches!(item, TranscriptItem::HostCall { id: known, .. } if known == id))
                .map(|item| (turn, item))
        })
    }
}

fn host_outcome(result: &CallResult) -> HostOutcome {
    match result.status {
        Status::Ok => HostOutcome::Ok {
            summary: summary_line(&result.text),
            detail: None,
        },
        Status::Error(code) => HostOutcome::Error {
            summary: code.to_owned(),
            detail: None,
        },
    }
}

/// 卡片只放一行：跳过前导空行，过长按字节截断
fn summary_line(text: &str) -> String {
    let line = text
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("");
    clip(line, MAX_SUMMARY_BYTES).0.to_owned()
}

pub(crate) fn host_outcome_cost(outcome: &HostOutcome) -> usize {
    match outcome {
        HostOutcome::Ok { summary, detail } | HostOutcome::Error { summary, detail } => {
            summary.len() + detail.as_deref().map_or(0, str::len)
        }
        HostOutcome::Undelivered | HostOutcome::Replayed => 0,
    }
}

/// 拒绝原因对应的提示码，由 UI 的 `notice_text` 翻译
fn reject_code(reason: RejectReason) -> &'static str {
    match reason {
        RejectReason::Unclosed => "rcip.unclosed",
        RejectReason::Malformed => "rcip.malformed",
    }
}
