//! 发现面：命令/技能目录、文件补全与附件字节读写。

use tui_model::{AdapterCommand, AdapterRequest, BLOB_CHUNK_BYTES, SessionId, caps};

use super::super::{CommandKind, Shell, ShellError};

impl Shell {
    /// 同一会话的命令目录请求还在途：回包前再附着一次也不重复发
    fn commands_in_flight(&self, session: &SessionId) -> bool {
        self.pending_commands.values().any(|pending| {
            matches!(
                &pending.kind,
                CommandKind::Commands { session: target } if target == session
            )
        })
    }

    /// 技能目录与命令目录同理
    fn skills_in_flight(&self, session: &SessionId) -> bool {
        self.pending_commands.values().any(|pending| {
            matches!(
                &pending.kind,
                CommandKind::Skills { session: Some(target), .. } if target == session
            )
        })
    }

    /// 命令目录每会话拉一次：附着时补；已拉过或还在途都不重复请求
    pub fn ensure_commands(
        &mut self,
        session: &SessionId,
    ) -> Result<Option<AdapterRequest>, ShellError> {
        self.require(caps::COMMANDS_LIST)?;
        self.require_session(session)?;
        if self
            .state
            .sessions
            .get(session)
            .is_some_and(|entry| entry.commands_loaded)
            || self.commands_in_flight(session)
        {
            return Ok(None);
        }
        Ok(Some(self.start_command(
            CommandKind::Commands {
                session: session.clone(),
            },
            AdapterCommand::ListCommands {
                session: session.clone(),
            },
        )))
    }

    /// 技能目录与命令目录同一条规则：每会话拉一次，在途不重复发
    pub fn ensure_skills(
        &mut self,
        session: &SessionId,
    ) -> Result<Option<AdapterRequest>, ShellError> {
        self.require(caps::SKILLS_LIST)?;
        self.require_session(session)?;
        if self
            .state
            .sessions
            .get(session)
            .is_some_and(|entry| entry.skills_loaded)
            || self.skills_in_flight(session)
        {
            return Ok(None);
        }
        Ok(Some(self.start_command(
            CommandKind::Skills {
                session: Some(session.clone()),
            },
            AdapterCommand::ListSkills {
                session: Some(session.clone()),
                cwd: None,
            },
        )))
    }

    /// 强制重取技能目录：裸 `/skill` 进入列举时刷新，旧列表先顶上。
    /// 在途仍不重发，否则一次列举会叠出两页一样的回包
    pub fn refresh_skills(
        &mut self,
        session: &SessionId,
    ) -> Result<Option<AdapterRequest>, ShellError> {
        self.require(caps::SKILLS_LIST)?;
        self.require_session(session)?;
        if self.skills_in_flight(session) {
            return Ok(None);
        }
        Ok(Some(self.start_command(
            CommandKind::Skills {
                session: Some(session.clone()),
            },
            AdapterCommand::ListSkills {
                session: Some(session.clone()),
                cwd: None,
            },
        )))
    }

    /// 目录级技能目录：落地页与没有会话的屏按 cwd 取。
    /// 已为该目录请求过就不再发（失败后要等强制刷新）；换目录则让新请求顶掉旧的，
    /// 旧请求的回复按命令 id 丢弃
    pub fn ensure_dir_skills(
        &mut self,
        cwd: Option<String>,
    ) -> Result<Option<AdapterRequest>, ShellError> {
        self.require(caps::SKILLS_LIST)?;
        if !self.state.dir_skills.stale(cwd.as_deref()) {
            return Ok(None);
        }
        Ok(Some(self.list_dir_skills(cwd)))
    }

    /// 强制重取目录级技能目录：裸 `/skill` 进入列举时刷新，旧列表先顶上
    pub fn refresh_dir_skills(
        &mut self,
        cwd: Option<String>,
    ) -> Result<Option<AdapterRequest>, ShellError> {
        self.require(caps::SKILLS_LIST)?;
        if self.state.dir_skills.request.is_some() {
            return Ok(None);
        }
        Ok(Some(self.list_dir_skills(cwd)))
    }

    fn list_dir_skills(&mut self, cwd: Option<String>) -> AdapterRequest {
        // 换目录时旧列表先清掉，新回包到之前不拿别的目录顶替
        self.state.dir_skills.retarget(cwd.as_deref());
        let request = self.start_command(
            CommandKind::Skills { session: None },
            AdapterCommand::ListSkills { session: None, cwd },
        );
        self.state.dir_skills.request = Some(request.id);
        request
    }

    pub fn complete_files(
        &mut self,
        session: &SessionId,
        query: String,
        limit: Option<u32>,
    ) -> Result<AdapterRequest, ShellError> {
        self.require(caps::FILES_COMPLETE)?;
        self.require_session(session)?;
        let request = self.start_command(
            CommandKind::Complete {
                session: session.clone(),
                query: query.clone(),
            },
            AdapterCommand::CompleteFiles {
                session: session.clone(),
                query,
                limit,
            },
        );
        if let Some(entry) = self.state.sessions.get_mut(session) {
            entry.completion_request = Some(request.id);
        }
        Ok(request)
    }

    /// Requests one blob chunk. Zero asks for the default chunk size; values
    /// above the wire limit are clamped so no reply can outgrow it.
    ///
    /// 门有两扇：下行图片归 `chat.images`，用户附件的回显与重放归
    /// `prompt.attachments`，任一可用就能读回字节
    pub fn get_blob(
        &mut self,
        session: &SessionId,
        blob: &str,
        offset: u64,
        max_bytes: u32,
    ) -> Result<AdapterRequest, ShellError> {
        if !self.state.has(caps::CHAT_IMAGES) && !self.state.has(caps::PROMPT_ATTACHMENTS) {
            return Err(ShellError::CapabilityUnavailable(caps::CHAT_IMAGES));
        }
        self.require_session(session)?;
        let max_bytes = if max_bytes == 0 {
            BLOB_CHUNK_BYTES
        } else {
            max_bytes.min(BLOB_CHUNK_BYTES)
        };
        Ok(self.start_command(
            CommandKind::Blob {
                session: session.clone(),
                blob: blob.to_owned(),
                offset,
                max_bytes,
            },
            AdapterCommand::GetBlob {
                session: session.clone(),
                blob: blob.to_owned(),
                offset,
                max_bytes,
            },
        ))
    }

    /// 推一块附件字节。`blob` 由前端按内容分配，整份收齐后 `prompt` 才能引用
    pub fn put_blob(
        &mut self,
        session: &SessionId,
        blob: tui_model::BlobRef,
        offset: u64,
        bytes: Vec<u8>,
    ) -> Result<AdapterRequest, ShellError> {
        self.require(caps::PROMPT_ATTACHMENTS)?;
        self.require_session(session)?;
        let bytes_len = bytes.len() as u64;
        Ok(self.start_command(
            CommandKind::BlobPut {
                session: session.clone(),
                blob: blob.id.clone(),
                offset,
                bytes_len,
            },
            AdapterCommand::PutBlob {
                session: session.clone(),
                blob: blob.id,
                mime: blob.mime,
                size: blob.size,
                sha256: blob.sha256,
                name: blob.name,
                offset,
                bytes,
            },
        ))
    }
}
