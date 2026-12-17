//! 历史回放：把 `session/load` 推来的 update 合成为回合
//!
//! 回放没有回合边界，靠 user chunk 分段、load 应答收尾；事件只写回放，
//! 由 attach 分页交给前端，避免历史回合触发未读提醒或执行宿主调用

use agent_client_protocol_schema::v1::{ContentBlock as AcpContent, SessionUpdate};

use crate::bridge::{catalog, commands, content, plan};
use crate::protocol::{AdapterEvent, ContentBlock, PromptDelivery, SessionId, TurnId, caps};

use super::state::Restore;
use super::{Server, emit, now_ms};

impl Server {
    /// 回放期间的入站更新；有 restore 缓冲的会话走这条线
    pub(super) fn on_restore_update(&mut self, session: &SessionId, update: SessionUpdate) {
        let Some(mut buffer) = self.state.restores.remove(session) else {
            return;
        };
        match update {
            SessionUpdate::UserMessageChunk(chunk) => {
                let AcpContent::Text(text) = &chunk.content else {
                    self.state.restores.insert(session.clone(), buffer);
                    return;
                };
                if text.text.is_empty() {
                    self.state.restores.insert(session.clone(), buffer);
                    return;
                }
                // 上一段已经有内容：纯文本回合也在这里分段
                if buffer.turn.is_some() || !buffer.text.is_empty() || buffer.thought.is_some() {
                    self.close_restore_turn(session, &mut buffer);
                }
                buffer.user.push_str(&text.text);
            }
            SessionUpdate::AgentMessageChunk(chunk) => match &chunk.content {
                AcpContent::Text(text) if !text.text.is_empty() => {
                    self.flush_thought(session, &mut buffer);
                    buffer.text.push_str(&text.text);
                }
                AcpContent::Image(image) => {
                    self.flush_text(session, &mut buffer);
                    if let Some(blob) = self.register_image(session, image) {
                        self.record_block(
                            session,
                            &mut buffer,
                            ContentBlock::Image {
                                blob,
                                call_id: None,
                            },
                        );
                    }
                }
                _ => {}
            },
            SessionUpdate::AgentThoughtChunk(chunk) => {
                if !self.state.capabilities.contains(caps::CHAT_REASONING) {
                    self.state.restores.insert(session.clone(), buffer);
                    return;
                }
                let Some(text) = content::chunk_text(&chunk.content).map(str::to_owned) else {
                    self.state.restores.insert(session.clone(), buffer);
                    return;
                };
                if text.is_empty() {
                    self.state.restores.insert(session.clone(), buffer);
                    return;
                }
                // 文本先出：思考块不能跨在已经发出的正文后面
                self.flush_text(session, &mut buffer);
                let segment = match chunk.message_id {
                    Some(id) => id.to_string(),
                    None => {
                        buffer.thought_seq += 1;
                        let next = buffer.thought_seq;
                        format!("restore-thought-{next}")
                    }
                };
                match buffer.thought.take() {
                    Some((open, mut body)) if open == segment => {
                        body.push_str(&text);
                        buffer.thought = Some((open, body));
                    }
                    Some((open, body)) => {
                        self.record_thinking(session, &mut buffer, open, body);
                        buffer.thought = Some((segment, text));
                    }
                    None => buffer.thought = Some((segment, text)),
                }
            }
            SessionUpdate::ToolCall(call) => {
                self.flush_all(session, &mut buffer);
                let blocks = self.apply_tool(session, |tools, sink| tools.apply(call, sink));
                for block in blocks {
                    if self.block_allowed(&block) {
                        self.record_block(session, &mut buffer, block);
                    }
                }
            }
            SessionUpdate::ToolCallUpdate(update) => {
                self.flush_all(session, &mut buffer);
                let blocks = self.apply_tool(session, |tools, sink| tools.update(update, sink));
                for block in blocks {
                    if self.block_allowed(&block) {
                        self.record_block(session, &mut buffer, block);
                    }
                }
            }
            SessionUpdate::Plan(plan) => {
                self.flush_all(session, &mut buffer);
                if self.state.capabilities.contains(caps::TASKS_TODOS) {
                    let todos = plan::todos(&plan);
                    emit::replay(&mut self.state, session, now_ms(), |_| {
                        AdapterEvent::Todos {
                            session: session.clone(),
                            todos: todos.clone(),
                        }
                    });
                }
            }
            SessionUpdate::AvailableCommandsUpdate(update) => {
                if let Some(entry) = self.state.sessions.get_mut(session) {
                    entry.commands = commands::specs(&update.available_commands);
                }
            }
            SessionUpdate::CurrentModeUpdate(update) => {
                let agent = update.current_mode_id.to_string();
                if let Some(entry) = self.state.sessions.get_mut(session) {
                    if let Some(modes) = entry.modes.as_mut() {
                        modes.current_mode_id = update.current_mode_id;
                    }
                    entry.meta.agent = Some(agent);
                }
            }
            SessionUpdate::ConfigOptionUpdate(update) => {
                let mut options = update.config_options;
                catalog::normalize(&mut options, &self.catalog_hints);
                if let Some(entry) = self.state.sessions.get_mut(session) {
                    entry.options = options;
                    let directory = catalog::build(entry.modes.as_ref(), &entry.options);
                    entry.meta.model = directory.model;
                    entry.meta.effort = directory.effort;
                    if entry.modes.is_none() {
                        entry.meta.agent = directory.agent;
                    }
                }
            }
            SessionUpdate::SessionInfoUpdate(update) => {
                let Some(title) = update.title.value().cloned() else {
                    self.state.restores.insert(session.clone(), buffer);
                    return;
                };
                if let Some(entry) = self.state.sessions.get_mut(session) {
                    // 用户改过名字就以本地为准，回放里的旧标题不能盖回去
                    if !entry.title_pinned && entry.meta.title != title {
                        entry.meta.title = title;
                        entry.title_auto = false;
                    }
                }
            }
            // usage、notice、压缩与子代理都不属于会话历史
            _ => {}
        }
        self.state.restores.insert(session.clone(), buffer);
    }

    /// load 应答到达：把最后一段内容收尾
    pub(super) fn finish_restore(&mut self, session: &SessionId) {
        let Some(mut buffer) = self.state.restores.remove(session) else {
            return;
        };
        self.close_restore_turn(session, &mut buffer);
    }

    fn flush_all(&mut self, session: &SessionId, buffer: &mut Restore) {
        self.flush_text(session, buffer);
        self.flush_thought(session, buffer);
    }

    fn flush_text(&mut self, session: &SessionId, buffer: &mut Restore) {
        if buffer.text.is_empty() {
            return;
        }
        let text = std::mem::take(&mut buffer.text);
        let turn = self.ensure_restore_turn(session, buffer);
        emit::replay(&mut self.state, session, now_ms(), |seq| {
            AdapterEvent::ContentDelta {
                session: session.clone(),
                turn: turn.clone(),
                seq,
                block: ContentBlock::Text { text: text.clone() },
            }
        });
    }

    fn flush_thought(&mut self, session: &SessionId, buffer: &mut Restore) {
        let Some((segment, text)) = buffer.thought.take() else {
            return;
        };
        self.record_thinking(session, buffer, segment, text);
    }

    fn record_thinking(
        &mut self,
        session: &SessionId,
        buffer: &mut Restore,
        segment: String,
        text: String,
    ) {
        if text.is_empty() {
            return;
        }
        let turn = self.ensure_restore_turn(session, buffer);
        emit::replay(&mut self.state, session, now_ms(), |seq| {
            AdapterEvent::ContentDelta {
                session: session.clone(),
                turn: turn.clone(),
                seq,
                block: ContentBlock::Thinking {
                    segment: segment.clone(),
                    text: text.clone(),
                    elapsed_ms: None,
                },
            }
        });
    }

    /// 非文本块：先落正文，再挂到当前历史回合
    fn record_block(&mut self, session: &SessionId, buffer: &mut Restore, block: ContentBlock) {
        let turn = self.ensure_restore_turn(session, buffer);
        emit::replay(&mut self.state, session, now_ms(), |seq| {
            AdapterEvent::ContentDelta {
                session: session.clone(),
                turn: turn.clone(),
                seq,
                block: block.clone(),
            }
        });
    }

    /// 历史回合按需分配；有待发的用户消息就随回合一起发出去
    fn ensure_restore_turn(&mut self, session: &SessionId, buffer: &mut Restore) -> TurnId {
        if let Some(turn) = &buffer.turn {
            return turn.clone();
        }
        let turn = self.state.allocate_turn();
        emit::replay(&mut self.state, session, now_ms(), |_| {
            AdapterEvent::TurnStarted {
                session: session.clone(),
                turn: turn.clone(),
            }
        });
        buffer.turn = Some(turn.clone());
        if !buffer.user.is_empty() {
            let text = std::mem::take(&mut buffer.user);
            emit::replay(&mut self.state, session, now_ms(), |_| {
                AdapterEvent::UserMessage {
                    session: session.clone(),
                    turn: turn.clone(),
                    text: text.clone(),
                    delivery: PromptDelivery::FollowUp,
                    attachments: Vec::new(),
                }
            });
        }
        turn
    }

    /// 当前历史回合收尾：补发最后一段内容，再补 `turn_completed`
    fn close_restore_turn(&mut self, session: &SessionId, buffer: &mut Restore) {
        if buffer.turn.is_none()
            && buffer.user.is_empty()
            && buffer.text.is_empty()
            && buffer.thought.is_none()
        {
            return;
        }
        // 只有一条未被回答的用户消息也算回合
        self.ensure_restore_turn(session, buffer);
        self.flush_all(session, buffer);
        let Some(turn) = buffer.turn.take() else {
            return;
        };
        emit::replay(&mut self.state, session, now_ms(), |_| {
            AdapterEvent::TurnCompleted {
                session: session.clone(),
                turn,
                usage: None,
                ended_at_ms: None,
            }
        });
    }
}
