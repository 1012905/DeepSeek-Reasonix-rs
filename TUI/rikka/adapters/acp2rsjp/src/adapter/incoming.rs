//! ACP 入站：会话更新映射、反向请求分发与断线处理

use std::collections::BTreeMap;

use agent_client_protocol_schema::v1::{
    ContentBlock as AcpContent, SessionConfigOption, SessionUpdate,
};
use serde_json::Value;

use crate::acp::{Incoming, update};
use crate::bridge::{catalog, commands, content, plan, usage};
use crate::protocol::{
    AdapterError, AdapterEvent, BlobRef, ContentBlock, ErrorCode, SessionId, caps, is_disabled,
};

use super::blobs;
use super::state::{LoadState, State};
use super::{Server, emit, now_ms};

impl Server {
    /// 返回 `false` 表示连接已不可用，主循环应退出
    pub(super) fn on_incoming(&mut self, message: Incoming) -> bool {
        match message {
            Incoming::Notification { method, params } => {
                if method == "session/update" {
                    self.on_update(&params);
                } else {
                    eprintln!("[acp] unknown notification `{method}`");
                }
                true
            }
            Incoming::Request { id, method, params } => {
                match method.as_str() {
                    "session/request_permission" => self.permission_request(id, params),
                    "elicitation/create" => self.elicitation_request(id, params),
                    other => {
                        eprintln!("[acp] rejecting request `{other}`");
                        let _ = crate::acp::answer::method_not_found(&self.acp, &id, other);
                    }
                }
                true
            }
            Incoming::Marker(token) => {
                self.on_marker(token);
                true
            }
            Incoming::Malformed(message) if message == "agent stdout closed" => {
                emit::global(
                    &self.writer,
                    AdapterEvent::Error {
                        error: AdapterError {
                            code: ErrorCode::Internal,
                            message: "agent connection closed".to_owned(),
                            retryable: false,
                            session: None,
                            turn: None,
                        },
                    },
                );
                false
            }
            Incoming::Malformed(message) => {
                eprintln!("[acp] malformed frame: {message}");
                true
            }
        }
    }

    fn on_update(&mut self, params: &Value) {
        let notification = match update::parse(params) {
            Ok(notification) => notification,
            Err(error) => {
                eprintln!("[acp] unsupported session update: {error}");
                return;
            }
        };
        let acp_session = notification.session.to_string();
        let Some(session) = self.state.local_for_acp(&acp_session).cloned() else {
            self.on_probe_update(&acp_session, notification.update);
            return;
        };
        // 回放期间这条会话的更新归合成器：历史不进实时通道
        if self.state.restores.contains_key(&session) {
            self.on_restore_update(&session, notification.update);
            return;
        }
        // 载入失败或超时后 agent 可能还在推剩下的历史：空壳会话没有实时回合可归
        if self
            .state
            .sessions
            .get(&session)
            .is_some_and(|entry| entry.load == LoadState::NotLoaded && entry.active_turn.is_none())
        {
            return;
        }

        match notification.update {
            SessionUpdate::AgentMessageChunk(chunk) => {
                let Some(turn) = self.active_turn(&session) else {
                    return;
                };
                match &chunk.content {
                    AcpContent::Text(text) if !text.text.is_empty() => {
                        self.content_delta(
                            &session,
                            &turn,
                            ContentBlock::Text {
                                text: text.text.clone(),
                            },
                        );
                    }
                    AcpContent::Image(image) => {
                        if let Some(blob) = self.register_image(&session, image) {
                            self.content_delta(
                                &session,
                                &turn,
                                ContentBlock::Image {
                                    blob,
                                    call_id: None,
                                },
                            );
                        }
                    }
                    _ => {}
                }
            }
            SessionUpdate::AgentThoughtChunk(chunk) => {
                if !self.state.capabilities.contains(caps::CHAT_REASONING) {
                    return;
                }
                let Some(turn) = self.active_turn(&session) else {
                    return;
                };
                if let Some(text) = content::chunk_text(&chunk.content)
                    && !text.is_empty()
                {
                    let segment = match chunk.message_id {
                        Some(id) => id.to_string(),
                        None => {
                            let next = self
                                .state
                                .sessions
                                .get_mut(&session)
                                .map(|entry| {
                                    entry.thought_seq += 1;
                                    entry.thought_seq
                                })
                                .unwrap_or(0);
                            format!("thought-{next}")
                        }
                    };
                    self.content_delta(
                        &session,
                        &turn,
                        ContentBlock::Thinking {
                            segment,
                            text: text.to_owned(),
                            elapsed_ms: None,
                        },
                    );
                }
            }
            SessionUpdate::ToolCall(call) => {
                let Some(turn) = self.active_turn(&session) else {
                    return;
                };
                let blocks = self.apply_tool(&session, |tools, sink| tools.apply(call, sink));
                for block in blocks {
                    if self.block_allowed(&block) {
                        self.content_delta(&session, &turn, block);
                    }
                }
            }
            SessionUpdate::ToolCallUpdate(update) => {
                let Some(turn) = self.active_turn(&session) else {
                    return;
                };
                let blocks = self.apply_tool(&session, |tools, sink| tools.update(update, sink));
                for block in blocks {
                    if self.block_allowed(&block) {
                        self.content_delta(&session, &turn, block);
                    }
                }
            }
            SessionUpdate::Plan(plan) => {
                if !self.state.capabilities.contains(caps::TASKS_TODOS) {
                    return;
                }
                let todos = plan::todos(&plan);
                emit::session(&mut self.state, &self.writer, &session, now_ms(), |_| {
                    AdapterEvent::Todos {
                        session: session.clone(),
                        todos: todos.clone(),
                    }
                });
            }
            SessionUpdate::AvailableCommandsUpdate(update) => {
                let specs = commands::specs(&update.available_commands);
                if let Some(entry) = self.state.sessions.get_mut(&session) {
                    entry.commands = specs;
                }
            }
            SessionUpdate::CurrentModeUpdate(update) => {
                let mode = update.current_mode_id.to_string();
                let Some(entry) = self.state.sessions.get_mut(&session) else {
                    return;
                };
                if let Some(modes) = entry.modes.as_mut() {
                    modes.current_mode_id = update.current_mode_id;
                }
                entry.meta.agent = Some(mode);
                entry.meta.updated_at_ms = now_ms();
                let meta = entry.meta.clone();
                emit::session(&mut self.state, &self.writer, &session, now_ms(), |_| {
                    AdapterEvent::SessionUpdated { meta }
                });
            }
            SessionUpdate::ConfigOptionUpdate(update) => {
                self.apply_config_update(&session, update.config_options);
            }
            SessionUpdate::SessionInfoUpdate(update) => {
                let Some(title) = update.title.value().cloned() else {
                    return;
                };
                let Some(entry) = self.state.sessions.get_mut(&session) else {
                    return;
                };
                // 用户改过名字：agent 报回同一个标题才算采纳，别用旧标题覆盖
                if entry.title_pinned {
                    if entry.meta.title == title {
                        entry.title_pinned = false;
                    }
                    return;
                }
                if entry.meta.title == title {
                    return;
                }
                entry.meta.title = title;
                entry.meta.updated_at_ms = now_ms();
                entry.title_auto = false;
                let meta = entry.meta.clone();
                emit::session(&mut self.state, &self.writer, &session, now_ms(), |_| {
                    AdapterEvent::SessionUpdated { meta }
                });
            }
            SessionUpdate::UsageUpdate(update) => {
                if is_disabled(&self.disabled, caps::STATUS_FIELDS) {
                    return;
                }
                let mut wanted = vec![caps::STATUS_FIELDS];
                if update.cost.is_some() {
                    wanted.push(caps::STATUS_COST);
                }
                self.ensure_capabilities(&wanted);
                let mut fields = usage::fields(&update);
                if !self.state.capabilities.contains(caps::STATUS_COST) {
                    fields.retain(|field| field.id != "cost");
                }
                emit::session(&mut self.state, &self.writer, &session, now_ms(), |_| {
                    AdapterEvent::StatusFields {
                        session: session.clone(),
                        fields: fields.clone(),
                    }
                });
            }
            SessionUpdate::Notice(notice) => {
                let params = BTreeMap::from([
                    ("title".to_owned(), notice.title),
                    (
                        "description".to_owned(),
                        notice.description.unwrap_or_default(),
                    ),
                    (
                        "severity".to_owned(),
                        format!("{:?}", notice.severity).to_ascii_lowercase(),
                    ),
                ]);
                emit::session(&mut self.state, &self.writer, &session, now_ms(), |_| {
                    AdapterEvent::Notice {
                        session: Some(session.clone()),
                        code: "acp.notice".to_owned(),
                        params,
                    }
                });
            }
            _ => {}
        }
    }

    /// 配置项整组替换：刷新本会话当前值，必要时升级全局目录与能力
    fn apply_config_update(&mut self, session: &SessionId, mut options: Vec<SessionConfigOption>) {
        catalog::normalize(&mut options, &self.catalog_hints);
        let Some(entry) = self.state.sessions.get_mut(session) else {
            return;
        };
        entry.options = options;
        let catalog = catalog::build(entry.modes.as_ref(), &entry.options);
        let changed = entry.meta.model != catalog.model
            || entry.meta.agent != catalog.agent
            || entry.meta.effort != catalog.effort;
        entry.meta.model = catalog.model.clone();
        entry.meta.effort = catalog.effort.clone();
        if entry.modes.is_none() {
            entry.meta.agent = catalog.agent.clone();
        }
        if changed {
            entry.meta.updated_at_ms = now_ms();
            let meta = entry.meta.clone();
            emit::session(&mut self.state, &self.writer, session, now_ms(), |_| {
                AdapterEvent::SessionUpdated { meta }
            });
        }

        // 只有目录来源会话能改写全局目录；其他会话的差异只影响自己
        let source = self.state.catalog_session.clone();
        match source {
            Some(source) if &source == session => {
                let stored = self.state.catalog.get_or_insert_with(Default::default);
                if *stored != catalog {
                    *stored = catalog;
                    self.upgrade_catalog_capabilities();
                }
            }
            None if catalog.has_options() => {
                self.state.catalog = Some(catalog);
                self.state.catalog_session = Some(session.clone());
                self.upgrade_catalog_capabilities();
            }
            _ => {}
        }
    }

    fn active_turn(&self, session: &SessionId) -> Option<crate::protocol::TurnId> {
        self.state
            .sessions
            .get(session)
            .and_then(|entry| entry.active_turn.clone())
    }

    /// 能力被画像关掉时，对应内容块不发给前端
    pub(super) fn block_allowed(&self, block: &ContentBlock) -> bool {
        match block {
            ContentBlock::ToolCall { .. } | ContentBlock::ToolResult { .. } => {
                self.state.capabilities.contains(caps::CHAT_TOOLS)
            }
            ContentBlock::Diff { .. } => self.state.capabilities.contains(caps::CHAT_DIFF),
            ContentBlock::Image { .. } => self.images_enabled,
            ContentBlock::Thinking { .. } => self.state.capabilities.contains(caps::CHAT_REASONING),
            ContentBlock::Text { .. } => true,
        }
    }

    /// 工具内容里的图片需要落到会话缓存；借 `State` 的不同字段避免双重可变借用
    pub(super) fn apply_tool(
        &mut self,
        session: &SessionId,
        run: impl FnOnce(
            &mut crate::bridge::tool::ToolBook,
            &mut dyn FnMut(&agent_client_protocol_schema::v1::ImageContent) -> Option<BlobRef>,
        ) -> Vec<ContentBlock>,
    ) -> Vec<ContentBlock> {
        let images = self.images_enabled;
        let max_blob = self.blob_max_bytes;
        let State {
            sessions,
            blobs,
            blob_cache_bytes,
            ..
        } = &mut self.state;
        let Some(entry) = sessions.get_mut(session) else {
            return Vec::new();
        };
        let mut sink = |image: &agent_client_protocol_schema::v1::ImageContent| {
            if !images {
                return None;
            }
            blobs::store(blobs, *blob_cache_bytes, session, image, max_blob)
        };
        run(&mut entry.tools, &mut sink)
    }

    pub(super) fn register_image(
        &mut self,
        session: &SessionId,
        image: &agent_client_protocol_schema::v1::ImageContent,
    ) -> Option<BlobRef> {
        if !self.images_enabled {
            return None;
        }
        let cache = self.state.blob_cache_bytes;
        let max_blob = self.blob_max_bytes;
        blobs::store(&mut self.state.blobs, cache, session, image, max_blob)
    }

    fn content_delta(
        &mut self,
        session: &SessionId,
        turn: &crate::protocol::TurnId,
        block: ContentBlock,
    ) {
        let at = now_ms();
        emit::session(&mut self.state, &self.writer, session, at, |seq| {
            AdapterEvent::ContentDelta {
                session: session.clone(),
                turn: turn.clone(),
                seq,
                block: block.clone(),
            }
        });
    }
}
