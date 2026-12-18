//! 事件入口：把适配器事件分发到回合、提示词与条目。

use std::collections::BTreeMap;

use tui_model::{
    AdapterEvent, BlobRef, CompactionState, PromptDelivery, RequestId, TimestampMs, TurnId,
    UiRequest,
};
use tui_rcip::{PromptKind, classify_prompt};

use super::*;

impl SessionProjection {
    /// Folds one live event into the transcript. Session-level state (metadata,
    /// attention, unread) belongs to the shell, not here. `at_ms` is the
    /// envelope's delivery time: content changes ignore it, the clocks hang
    /// off it. 实时事件里的宿主调用等待执行；回放走 `apply_replayed_event`
    pub fn apply_event(&mut self, event: &AdapterEvent, at_ms: Option<TimestampMs>) -> bool {
        self.apply(event, at_ms, true)
    }

    /// 回放事件：只重建条目，调用标成回放；后续收到实时收尾时再恢复
    pub fn apply_replayed_event(
        &mut self,
        event: &AdapterEvent,
        at_ms: Option<TimestampMs>,
    ) -> bool {
        self.apply(event, at_ms, false)
    }

    fn apply(&mut self, event: &AdapterEvent, at_ms: Option<TimestampMs>, live: bool) -> bool {
        self.current_at_ms = at_ms;
        let changed = match event {
            AdapterEvent::UserMessage {
                turn,
                text,
                delivery,
                attachments,
                skills,
                ..
            } => {
                self.push_user(
                    turn.clone(),
                    text.clone(),
                    *delivery,
                    attachments.clone(),
                    skills.clone(),
                );
                true
            }
            AdapterEvent::TurnStarted { turn, .. } => {
                self.ensure_turn(turn);
                true
            }
            AdapterEvent::SystemPrompt { text, .. } => self.apply_system(text),
            AdapterEvent::ContentDelta { turn, block, .. } => {
                self.push_block(turn, block, live);
                true
            }
            AdapterEvent::TurnCompleted {
                turn,
                usage,
                ended_at_ms,
                ..
            } => self.close_turn(
                turn,
                TurnStatus::Completed,
                usage.clone(),
                None,
                *ended_at_ms,
                live,
            ),
            AdapterEvent::TurnFailed {
                turn,
                error,
                ended_at_ms,
                ..
            } => self.close_turn(
                turn,
                TurnStatus::Failed,
                None,
                Some(error.clone()),
                *ended_at_ms,
                live,
            ),
            AdapterEvent::Request { request, .. } => {
                self.push_request(request.clone());
                true
            }
            AdapterEvent::RequestResolved { request, value, .. } => {
                self.resolve_request(request, RequestResolution::Answered(value.clone()))
            }
            AdapterEvent::RequestCancelled {
                request, reason, ..
            } => self.resolve_request(request, RequestResolution::Cancelled(*reason)),
            AdapterEvent::Notice {
                session: Some(_),
                code,
                params,
            } => {
                self.push_notice(code.clone(), params.clone());
                true
            }
            AdapterEvent::Compaction { compaction, .. } => {
                self.apply_compaction(compaction);
                true
            }
            AdapterEvent::SessionRewound { at, .. } => self.truncate_from(at),
            _ => false,
        };
        if changed {
            self.revision = self.revision.wrapping_add(1);
            self.trim();
        }
        changed
    }

    pub fn resolve_request(&mut self, request: &RequestId, resolution: RequestResolution) -> bool {
        for turn in self.turns.iter_mut().rev() {
            let found = turn
                .items
                .iter()
                .enumerate()
                .rev()
                .find_map(|(index, item)| {
                    matches!(
                        item,
                        TranscriptItem::Request { request: existing, .. } if &existing.id == request
                    )
                    .then_some(index)
                });
            let Some(index) = found else {
                continue;
            };
            if let Some(TranscriptItem::Request {
                resolution: slot, ..
            }) = turn.items.get_mut(index)
            {
                *slot = Some(resolution);
            }
            if let Some(stamp) = turn.stamps.get_mut(index)
                && stamp.end_ms.is_none()
            {
                stamp.end_ms = self.current_at_ms;
            }
            turn.revision = turn.revision.wrapping_add(1);
            self.revision = self.revision.wrapping_add(1);
            return true;
        }
        false
    }

    pub(super) fn ensure_turn(&mut self, turn: &TurnId) -> usize {
        if let Some(index) = self.turns.iter().position(|entry| &entry.turn == turn) {
            if self.open_turn.as_ref() != Some(turn) {
                self.open_turn = Some(turn.clone());
            }
            let entry = &mut self.turns[index];
            // 用户消息可能先于 `turn_started` 到达：更早的那个时刻说了算
            entry.started_at_ms = match (entry.started_at_ms, self.current_at_ms) {
                (Some(known), Some(at)) => Some(known.min(at)),
                (known, at) => known.or(at),
            };
            return index;
        }
        let mut entry = TurnEntry::new(turn.clone());
        entry.started_at_ms = self.current_at_ms;
        self.open_turn = Some(turn.clone());
        self.turns.push(entry);
        self.turns.len() - 1
    }

    fn target_turn(&mut self) -> usize {
        if let Some(index) = self.open_turn_index() {
            return index;
        }
        if let Some(index) = self.turns.len().checked_sub(1) {
            return index;
        }
        self.session_turn()
    }

    fn open_turn_index(&self) -> Option<usize> {
        let open = self.open_turn.as_ref()?;
        self.turns.iter().position(|entry| &entry.turn == open)
    }

    /// 会话级条目的合成桶：不挂运行标记，也不混进已收尾的回合
    fn session_turn(&mut self) -> usize {
        if let Some(index) = self.turns.len().checked_sub(1)
            && self.turns[index].turn.as_str() == "session"
        {
            return index;
        }
        let mut entry = TurnEntry::new(TurnId::new("session"));
        entry.status = TurnStatus::Completed;
        entry.started_at_ms = self.current_at_ms;
        self.turns.push(entry);
        self.turns.len() - 1
    }

    fn push_user(
        &mut self,
        turn: TurnId,
        text: String,
        delivery: PromptDelivery,
        attachments: Vec<BlobRef>,
        skills: Vec<String>,
    ) {
        let index = self.ensure_turn(&turn);
        // 下一回合的人话到了：上一回合不用再等回灌，落款可以落回组末
        self.clear_awaiting_before(index);
        // 协议自己发的提示词不是人说的话：说明拆出随行要求，回灌整段归上下文；
        // 开头的时间上下文单独落一条，用户正文保持干净
        let classified = classify_prompt(&text);
        if let Some(time) = classified.time {
            self.add_item(
                index,
                TranscriptItem::Context {
                    source: SOURCE_TIME_CONTEXT.to_owned(),
                    text: time.to_owned(),
                },
            );
        }
        match classified.kind {
            PromptKind::Plain { text: body } => self.add_item(
                index,
                TranscriptItem::User {
                    text: body.to_owned(),
                    delivery,
                    attachments,
                    skills,
                },
            ),
            PromptKind::Brief { brief, request } => {
                let brief = brief.to_owned();
                let request = request.to_owned();
                self.add_item(
                    index,
                    TranscriptItem::Context {
                        source: SOURCE_RCIP_BRIEF.to_owned(),
                        text: brief,
                    },
                );
                if !request.is_empty() {
                    self.add_item(
                        index,
                        TranscriptItem::User {
                            text: request,
                            delivery,
                            attachments,
                            skills: Vec::new(),
                        },
                    );
                }
            }
            PromptKind::OrchEvent { text: event } => self.add_item(
                index,
                TranscriptItem::Context {
                    source: SOURCE_ORCH_EVENT.to_owned(),
                    text: event.to_owned(),
                },
            ),
            PromptKind::Result => {
                // 回灌信封事件是唯一来源：卡片结果全文与回放都从它重放
                self.mark_rcip_continuation(index);
                self.apply_result_blocks(&text);
                self.add_item(
                    index,
                    TranscriptItem::Context {
                        source: SOURCE_RCIP_RESULT.to_owned(),
                        text,
                    },
                );
            }
            PromptKind::ResultWithEvents { result, event } => {
                // 阻塞交付：结果与期间扣住的事件合成了一条提示词，分段落条目
                self.mark_rcip_continuation(index);
                self.apply_result_blocks(result);
                self.add_item(
                    index,
                    TranscriptItem::Context {
                        source: SOURCE_RCIP_RESULT.to_owned(),
                        text: result.to_owned(),
                    },
                );
                self.add_item(
                    index,
                    TranscriptItem::Context {
                        source: SOURCE_ORCH_EVENT.to_owned(),
                        text: event.to_owned(),
                    },
                );
            }
        }
    }

    /// 回灌续回合：UI 按它把这一回合连到上一组
    fn mark_rcip_continuation(&mut self, index: usize) {
        if !self.turns[index].rcip_continuation {
            self.turns[index].rcip_continuation = true;
            self.turns[index].revision = self.turns[index].revision.wrapping_add(1);
        }
    }

    fn push_request(&mut self, request: UiRequest) {
        let index = self.target_turn();
        self.add_item(
            index,
            TranscriptItem::Request {
                request,
                resolution: None,
            },
        );
    }

    fn push_notice(&mut self, code: String, params: BTreeMap<String, String>) {
        let index = self.target_turn();
        self.add_item(index, TranscriptItem::Notice { code, params });
    }

    /// 同一 `id` 的压缩帧原地更新：运行中帧与收尾帧只有一条条目
    fn apply_compaction(&mut self, compaction: &CompactionState) {
        let existing = self.turns.iter_mut().enumerate().rev().find_map(|(turn, entry)| {
            let item = entry.items.iter().enumerate().rev().find_map(|(item, value)| {
                matches!(value, TranscriptItem::Compaction { compaction: known } if known.id == compaction.id)
                    .then_some(item)
            })?;
            Some((turn, item))
        });
        if let Some((turn, item)) = existing {
            if let Some(TranscriptItem::Compaction {
                compaction: current,
            }) = self.turns[turn].items.get_mut(item)
            {
                self.bytes = self
                    .bytes
                    .saturating_sub(compaction_bytes(current))
                    .saturating_add(compaction_bytes(compaction));
                *current = compaction.clone();
                if let Some(stamp) = self.turns[turn].stamps.get_mut(item) {
                    stamp.end_ms = self.current_at_ms;
                }
            }
            self.turns[turn].revision = self.turns[turn].revision.wrapping_add(1);
            return;
        }
        // 空闲时的压缩不属于刚收尾的回合：另起合成桶，排在它的用量行之后
        let index = self
            .open_turn_index()
            .unwrap_or_else(|| self.session_turn());
        self.add_item(
            index,
            TranscriptItem::Compaction {
                compaction: compaction.clone(),
            },
        );
    }
}
