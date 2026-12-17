//! Reply correlation: typed adapter replies settle the commands that asked for them.

use std::collections::BTreeSet;

use tui_model::{
    AdapterReply, AdapterReplyEnvelope, BlobChunk, BlobPutAck, PromptDelivery, SessionId,
};

use super::{
    AttachEnd, CommandKind, EventOrigin, FeedbackSend, Shell, ShellChange, ShellError,
    timeout_error,
};

impl Shell {
    pub fn apply_reply(&mut self, reply: AdapterReplyEnvelope) -> ShellChange {
        let command = reply.id;
        let Some(pending) = self.pending_commands.remove(&command) else {
            return self.shell_failure(ShellError::ReplyMismatch);
        };
        let mut change = ShellChange::default();
        // 目录级技能目录失败：清掉在途标记，`requested` 留着不再自动重试。
        // 只认当前那一份请求，换目录后迟到的失败不能把新的标记清掉
        if matches!(
            &reply.reply,
            AdapterReply::Failed(_) | AdapterReply::TimedOut(_)
        ) && let CommandKind::Skills { session: None, .. } = &pending.kind
            && self.state.dir_skills.request == Some(command)
        {
            self.state.dir_skills.request = None;
        }
        if matches!(&pending.kind, CommandKind::Manage) {
            return ShellChange {
                manage: Some(reply.reply),
                ..ShellChange::default()
            };
        }
        match (pending.kind, reply.reply) {
            (CommandKind::List { known }, AdapterReply::SessionList(sessions)) => {
                let mut listed = BTreeSet::new();
                for meta in sessions {
                    listed.insert(meta.id.clone());
                    self.upsert_meta(meta);
                }
                // The reply replaces the set as it stood when the command was
                // sent; sessions that appeared meanwhile are not judged by it.
                for session in known.difference(&listed) {
                    self.drop_session(session);
                }
            }
            (CommandKind::Models, AdapterReply::ModelList(models)) => {
                self.state.models = models;
                self.state.models_loaded = true;
                self.state.models_loading = false;
            }
            (CommandKind::Models, AdapterReply::Failed(error)) => {
                self.state.models_loading = false;
                self.state.models_loaded = true;
                change.merge(self.adapter_failure(error));
            }
            (CommandKind::Models, AdapterReply::TimedOut(method)) => {
                self.state.models_loading = false;
                self.state.models_loaded = true;
                change.merge(self.adapter_failure(timeout_error(&method)));
            }
            (CommandKind::Agents, AdapterReply::AgentList(agents)) => {
                self.state.agents = agents;
                self.state.agents_loaded = true;
                self.state.agents_loading = false;
            }
            (CommandKind::Agents, AdapterReply::Failed(error)) => {
                self.state.agents_loading = false;
                self.state.agents_loaded = true;
                change.merge(self.adapter_failure(error));
            }
            (CommandKind::Agents, AdapterReply::TimedOut(method)) => {
                self.state.agents_loading = false;
                self.state.agents_loaded = true;
                change.merge(self.adapter_failure(timeout_error(&method)));
            }
            (CommandKind::Create, AdapterReply::SessionCreated(meta)) => {
                change.created = Some(meta.id.clone());
                self.upsert_meta(meta);
            }
            (
                CommandKind::Attach { session },
                AdapterReply::History {
                    session: meta,
                    events,
                    next_cursor,
                },
            ) => {
                if meta.id != session {
                    change.merge(self.shell_failure(ShellError::ReplyMismatch));
                } else if !self.attach_page_is_current(&session, command) {
                    // 新一轮 attach 已经接管，这一页属于被换掉的那一轮：整页作废
                } else if !self.is_watched(&session) {
                    // 收页时已经没人看这段历史：不落投影、不续页，留待下次从头补
                    self.upsert_meta(meta);
                    change.merge(self.finish_attach(&session, AttachEnd::Abandoned));
                } else {
                    self.upsert_meta(meta);
                    for event in events {
                        let replay = self.apply_sequenced(
                            session.clone(),
                            event.seq,
                            event.at_ms,
                            event.event,
                            false,
                            EventOrigin::Replay,
                        );
                        change.merge(replay);
                    }
                    if let Some(cursor) = next_cursor {
                        if self.attaching.contains_key(&session) {
                            let next = self.send_attach(session.clone(), Some(cursor.clone()));
                            if let Some(state) = self.attaching.get_mut(&session) {
                                state.cursor = Some(cursor);
                                state.page = next.id;
                            }
                            change.commands.push(next);
                        } else {
                            change.merge(self.shell_failure(ShellError::ReplyMismatch));
                        }
                    } else {
                        change.merge(self.finish_attach(&session, AttachEnd::Done));
                    }
                }
            }
            (CommandKind::Attach { session }, AdapterReply::Failed(error)) => {
                if self.attach_page_is_current(&session, command) {
                    change.merge(self.adapter_failure(error));
                    change.merge(self.finish_attach(&session, AttachEnd::Failed));
                }
            }
            (CommandKind::Attach { session }, AdapterReply::TimedOut(method)) => {
                if self.attach_page_is_current(&session, command) {
                    change.merge(self.adapter_failure(timeout_error(&method)));
                    change.merge(self.finish_attach(&session, AttachEnd::Failed));
                }
            }
            (CommandKind::Fork { session }, AdapterReply::SessionCreated(meta)) => {
                self.forks.remove(&session);
                change.created = Some(meta.id.clone());
                self.upsert_meta(meta);
            }
            (CommandKind::Fork { session }, AdapterReply::Failed(error)) => {
                self.forks.remove(&session);
                change.merge(self.adapter_failure(error));
            }
            (CommandKind::Fork { session }, AdapterReply::TimedOut(method)) => {
                self.forks.remove(&session);
                change.merge(self.adapter_failure(timeout_error(&method)));
            }
            (CommandKind::Rewind { session }, AdapterReply::Done) => {
                self.rewinds.remove(&session);
            }
            (CommandKind::Rewind { session }, AdapterReply::Failed(error)) => {
                self.rewinds.remove(&session);
                change.merge(self.adapter_failure(error));
            }
            (CommandKind::Rewind { session }, AdapterReply::TimedOut(method)) => {
                self.rewinds.remove(&session);
                change.merge(self.adapter_failure(timeout_error(&method)));
            }
            (
                CommandKind::Prompt {
                    session,
                    delivery,
                    text,
                    feedback,
                },
                AdapterReply::PromptAccepted(turn),
            ) => {
                // 自动回灌是宿主自己的续跑，不进排队镜像；只有真正排队的 follow_up 入列
                if feedback.is_none() && delivery == PromptDelivery::FollowUp {
                    self.enqueue_prompt(&session, turn, text, delivery);
                }
            }
            (
                CommandKind::Prompt {
                    session,
                    feedback: Some(feedback),
                    ..
                },
                AdapterReply::Failed(error),
            ) => {
                self.rollback_feedback(&session, &feedback);
                change.merge(self.adapter_failure(error));
            }
            (
                CommandKind::Prompt {
                    session,
                    feedback: Some(feedback),
                    ..
                },
                AdapterReply::TimedOut(method),
            ) => {
                self.rollback_feedback(&session, &feedback);
                change.merge(self.adapter_failure(timeout_error(&method)));
            }
            (CommandKind::Invoke, AdapterReply::CommandOutput(output)) => {
                self.state.last_command_output = output;
            }
            // 技能触发的回合由适配器随后的事件开；应答只认领了 id
            (CommandKind::Skill { .. }, AdapterReply::SkillInvoked(_)) => {}
            // 技能没送达：正文还给前端，目录可能过期，顺手重拉一份
            (CommandKind::Skill { session }, AdapterReply::Failed(error)) => {
                change.merge(self.adapter_failure(error));
                change.skill_rejected = Some(session.clone());
                if let Ok(Some(request)) = self.refresh_skills(&session) {
                    change.commands.push(request);
                }
            }
            (CommandKind::SetModel, AdapterReply::Done) => {}
            (CommandKind::SetModel, AdapterReply::Failed(error)) => {
                change.merge(self.adapter_failure(error));
            }
            (CommandKind::SetModel, AdapterReply::TimedOut(method)) => {
                change.merge(self.adapter_failure(timeout_error(&method)));
            }
            (CommandKind::SetAgent, AdapterReply::Done) => {}
            (CommandKind::SetAgent, AdapterReply::Failed(error)) => {
                change.merge(self.adapter_failure(error));
            }
            (CommandKind::SetAgent, AdapterReply::TimedOut(method)) => {
                change.merge(self.adapter_failure(timeout_error(&method)));
            }
            (CommandKind::SetPermission, AdapterReply::Done) => {}
            (CommandKind::SetPermission, AdapterReply::Failed(error)) => {
                change.merge(self.adapter_failure(error));
            }
            (CommandKind::SetPermission, AdapterReply::TimedOut(method)) => {
                change.merge(self.adapter_failure(timeout_error(&method)));
            }
            (CommandKind::SetEffort, AdapterReply::Done) => {}
            (CommandKind::SetEffort, AdapterReply::Failed(error)) => {
                change.merge(self.adapter_failure(error));
            }
            (CommandKind::SetEffort, AdapterReply::TimedOut(method)) => {
                change.merge(self.adapter_failure(timeout_error(&method)));
            }
            (CommandKind::Commands { session }, AdapterReply::CommandList(commands)) => {
                if let Some(entry) = self.state.sessions.get_mut(&session) {
                    entry.commands = commands;
                    entry.commands_loaded = true;
                } else {
                    change.merge(self.shell_failure(ShellError::UnknownSession));
                }
            }
            (
                CommandKind::Skills {
                    session: Some(session),
                },
                AdapterReply::SkillList(skills),
            ) => {
                if let Some(entry) = self.state.sessions.get_mut(&session) {
                    entry.skills = skills;
                    entry.skills_loaded = true;
                } else {
                    change.merge(self.shell_failure(ShellError::UnknownSession));
                }
            }
            (CommandKind::Skills { session: None, .. }, AdapterReply::SkillList(skills)) => {
                // 只认当前这一份请求：换目录后迟到的旧回包直接丢
                if self.state.dir_skills.request == Some(command) {
                    self.state.dir_skills.skills = skills;
                    self.state.dir_skills.request = None;
                }
            }
            (CommandKind::Complete { session, query }, AdapterReply::FileCompletions(items)) => {
                if let Some(entry) = self.state.sessions.get_mut(&session) {
                    if entry.completion_request == Some(command) {
                        entry.completions = items;
                        entry.completion_query = Some(query);
                    }
                } else {
                    change.merge(self.shell_failure(ShellError::UnknownSession));
                }
            }
            (
                CommandKind::Blob {
                    session,
                    blob,
                    offset,
                    max_bytes,
                },
                AdapterReply::BlobChunk { bytes, next_offset },
            ) => {
                let expected = offset.checked_add(bytes.len() as u64);
                let contiguous = next_offset
                    .map(|next| expected == Some(next) && next > offset)
                    .unwrap_or(true);
                let fits_request = bytes.len() as u64 <= u64::from(max_bytes);
                if contiguous && fits_request {
                    change.blob = Some(BlobChunk {
                        session,
                        blob,
                        offset,
                        bytes,
                        next_offset,
                    });
                } else {
                    change.merge(self.shell_failure(ShellError::ReplyMismatch));
                }
            }
            (
                CommandKind::BlobPut {
                    session,
                    blob,
                    offset,
                    bytes_len,
                },
                AdapterReply::BlobPut { next_offset },
            ) => {
                let expected = offset.checked_add(bytes_len);
                let contiguous = next_offset
                    .map(|next| expected == Some(next) && next > offset)
                    .unwrap_or(true);
                if contiguous {
                    change.blob_put = Some(BlobPutAck {
                        session,
                        blob,
                        offset,
                        next_offset,
                    });
                } else {
                    change.merge(self.shell_failure(ShellError::ReplyMismatch));
                }
            }
            (
                CommandKind::Respond { session, request }
                | CommandKind::Dismiss { session, request },
                AdapterReply::Done,
            ) => {
                if let Some(entry) = self.state.sessions.get_mut(&session)
                    && let Some(pending) = entry.pending_requests.get_mut(&request)
                {
                    pending.responding = false;
                }
            }
            (
                CommandKind::Respond { session, request }
                | CommandKind::Dismiss { session, request },
                AdapterReply::Failed(error),
            ) => {
                if let Some(entry) = self.state.sessions.get_mut(&session)
                    && let Some(pending) = entry.pending_requests.get_mut(&request)
                {
                    pending.responding = false;
                }
                change.merge(self.adapter_failure(error));
            }
            (
                CommandKind::Respond { session, request }
                | CommandKind::Dismiss { session, request },
                AdapterReply::TimedOut(method),
            ) => {
                if let Some(entry) = self.state.sessions.get_mut(&session)
                    && let Some(pending) = entry.pending_requests.get_mut(&request)
                {
                    pending.responding = false;
                }
                change.merge(self.adapter_failure(timeout_error(&method)));
            }
            (
                CommandKind::Interrupt {
                    session,
                    keep_queue,
                },
                AdapterReply::Done,
            ) => {
                // 应答即适配器已经处理完队列：不留队列的打断要让镜像跟上
                if !keep_queue {
                    self.clear_queue(&session);
                }
            }
            (
                CommandKind::Compact
                | CommandKind::Goal
                | CommandKind::Rename
                | CommandKind::Delete,
                AdapterReply::Done,
            ) => {}
            // 注入面：失败与超时留在注入面上就地显示，不进 `last_error`
            (CommandKind::Inject, reply) => {
                change.merge(self.settle_inject(reply));
            }
            (_, AdapterReply::Failed(error)) => {
                change.merge(self.adapter_failure(error));
            }
            (_, AdapterReply::TimedOut(method)) => {
                change.merge(self.adapter_failure(timeout_error(&method)));
            }
            _ => {
                change.merge(self.shell_failure(ShellError::ReplyMismatch));
            }
        }
        change
    }

    /// 注入面应答落地：投影写进 `state.inject`，失败写进 `inject.error`。
    /// 注入是显式动作，失败就地显示在注入面上，不弹全局提示
    fn settle_inject(&mut self, reply: AdapterReply) -> ShellChange {
        let inject = &mut self.state.inject;
        inject.inflight = inject.inflight.saturating_sub(1);
        match reply {
            AdapterReply::McpList(rows) | AdapterReply::McpApplied(rows) => {
                inject.mcp_state = rows;
                inject.error = None;
            }
            AdapterReply::SkillSaved(_) | AdapterReply::Done => inject.error = None,
            AdapterReply::Failed(error) => inject.error = Some(error),
            AdapterReply::TimedOut(method) => inject.error = Some(timeout_error(&method)),
            _ => {
                return ShellChange {
                    last_error: Some(ShellError::ReplyMismatch),
                    ..ShellChange::default()
                };
            }
        }
        ShellChange::default()
    }

    /// 回灌提示词没送出去：退还预占的轮次，撤销等待标记，落款回到回合末尾
    fn rollback_feedback(&mut self, session: &SessionId, feedback: &FeedbackSend) {
        let Some(entry) = self.state.sessions.get_mut(session) else {
            return;
        };
        entry.rcip_rounds = entry.rcip_rounds.saturating_sub(1);
        if let Some(projection) = entry.projection.as_mut() {
            projection.clear_awaiting(&feedback.awaiting);
        }
    }
}
