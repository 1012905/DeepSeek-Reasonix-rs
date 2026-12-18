//! 会话生命周期：创建、列表、附着回放、改名与删除

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use agent_client_protocol_schema::v1::{
    EnvVariable, HttpHeader, McpServer, McpServerHttp, McpServerSse, McpServerStdio,
    ResumeSessionResponse, SessionConfigOption, SessionInfo, SessionModeState,
};
use serde_json::{Value, json};

use crate::acp::Error as AcpError;
use crate::bridge::catalog;
use crate::bridge::tool::ToolBook;
use crate::profile::{SessionListSource, SessionRestore};
use crate::protocol::{
    AdapterEvent, AttachHistory, ErrorCode, McpServerSpec, McpSupport, McpTransport,
    RequestCancelReason, RequestId, SessionAttachParams, SessionCreateParams, SessionCreateResult,
    SessionDeleteParams, SessionId, SessionListParams, SessionListResult, SessionMeta,
    SessionRenameParams, SessionStatus, caps, error_code, method,
};

use super::clock::iso_ms;
use super::jobs::{self, Job};
use super::state::{AttachWait, LoadState, Restore, Session};
use super::{
    After, Dispatch, Error, PendingJob, RESTORE_SUSPEND_AFTER, Reply, RestoreSuspend, Server,
    decode, emit, not_loaded_error, now_ms, to_value, unknown_session,
};

/// 清单 → ACP 的 `McpServer`
///
/// `enabled = false` 的那条不下发：ACP 只有"连不连"这一维度，没有登而不连。
/// 前端下发的是整份清单，agent 没声明的传输跳过并记一行日志，别让一条远程
/// 服务器挡住建会话
fn mcp_servers(specs: &[McpServerSpec], support: McpSupport) -> Result<Vec<McpServer>, Error> {
    let mut seen = BTreeSet::new();
    let mut servers = Vec::new();
    for (index, spec) in specs.iter().enumerate() {
        let id = spec.id.trim();
        if id.is_empty() {
            return Err(Error::new(
                error_code::INVALID_PARAMS,
                format!("mcp[{index}] has no id"),
            ));
        }
        if !seen.insert(id.to_owned()) {
            return Err(Error::new(
                error_code::INVALID_PARAMS,
                format!("mcp server `{id}` is declared twice"),
            ));
        }
        if !spec.enabled {
            continue;
        }
        if !support.supports(spec.transport) {
            let transport = match spec.transport {
                McpTransport::Stdio => "stdio",
                McpTransport::Http => "http",
                McpTransport::Sse => "sse",
            };
            eprintln!("[acp] skipping mcp server `{id}`: agent does not accept {transport}");
            continue;
        }
        servers.push(match spec.transport {
            McpTransport::Stdio => {
                let command = spec.command.as_deref().unwrap_or("").trim();
                if command.is_empty() {
                    return Err(Error::new(
                        error_code::INVALID_PARAMS,
                        format!("mcp server `{id}` has no command"),
                    ));
                }
                McpServer::Stdio(
                    McpServerStdio::new(id, command)
                        .args(spec.args.clone())
                        .env(
                            spec.env
                                .iter()
                                .map(|(name, value)| EnvVariable::new(name.clone(), value.clone()))
                                .collect(),
                        ),
                )
            }
            McpTransport::Http | McpTransport::Sse => {
                let url = spec.url.as_deref().unwrap_or("").trim();
                if url.is_empty() {
                    return Err(Error::new(
                        error_code::INVALID_PARAMS,
                        format!("mcp server `{id}` has no url"),
                    ));
                }
                let headers: Vec<HttpHeader> = spec
                    .headers
                    .iter()
                    .map(|(name, value)| HttpHeader::new(name.clone(), value.clone()))
                    .collect();
                if spec.transport == McpTransport::Sse {
                    McpServer::Sse(McpServerSse::new(id, url).headers(headers))
                } else {
                    McpServer::Http(McpServerHttp::new(id, url).headers(headers))
                }
            }
        });
    }
    Ok(servers)
}

const DEFAULT_ATTACH_LIMIT: u32 = 100;
const MAX_ATTACH_LIMIT: u32 = 500;

impl Server {
    pub(super) fn session_create(
        &mut self,
        shell: &RequestId,
        params: Value,
    ) -> Result<Dispatch, Error> {
        let params: SessionCreateParams = decode(params)?;
        self.require_cap(&[caps::SESSIONS_CREATE], method::SESSION_CREATE)?;
        if params.model.is_some() {
            self.require_cap(&[caps::MODELS_LIST], method::SESSION_CREATE)?;
        }
        if params.agent.is_some() {
            self.require_cap(&[caps::AGENTS_LIST], method::SESSION_CREATE)?;
        }
        if params.effort.is_some() {
            self.require_cap(&[caps::MODELS_EFFORT], method::SESSION_CREATE)?;
        }
        // 会话级 MCP 集合：ACP 只在建会话与恢复时收，建完不能再改
        if !params.mcp.is_empty() {
            self.require_cap(&[caps::MCP_SESSION], method::SESSION_CREATE)?;
        }
        let mcp = mcp_servers(&params.mcp, self.acp_caps.mcp)?;
        let cwd = self.resolve_cwd(params.cwd.as_deref())?;
        let cwd_text = cwd.to_string_lossy().into_owned();

        // 探测会话与这次建会话的条件一致时直接接手，无 delete 能力的 agent 也不用留空会话
        let adopt = mcp.is_empty()
            && self
                .state
                .probe
                .as_ref()
                .is_some_and(|probe| probe.cwd == cwd);
        let overrides = jobs::Overrides {
            model: params.model,
            agent: params.agent,
            effort: params.effort,
        };
        self.next_job += 1;
        let job = self.next_job;
        self.pending_jobs.insert(
            job,
            PendingJob::Create {
                shell: shell.clone(),
                title: params.title.clone(),
                cwd: cwd_text,
                deadline: Instant::now() + self.create_timeout,
            },
        );
        let request = if adopt {
            let probe = self.state.probe.take().expect("probe checked above");
            Job::AdoptProbe {
                response: probe.response,
                overrides,
                timeout: self.create_timeout,
            }
        } else {
            Job::NewSession {
                cwd,
                overrides,
                timeout: self.create_timeout,
                mcp,
            }
        };
        if self.control.send((job, request)).is_err() {
            self.pending_jobs.remove(&job);
            return Err(Error::new(-32603, "ACP control worker is not running"));
        }
        Ok(Dispatch::Defer)
    }

    pub(super) fn on_create_done(
        &mut self,
        job: u64,
        result: Result<super::jobs::Created, AcpError>,
    ) {
        let Some(PendingJob::Create {
            shell, title, cwd, ..
        }) = self.pending_jobs.remove(&job)
        else {
            if let Ok(created) = result {
                self.close_orphan(created.response.session_id.to_string());
            }
            return;
        };

        match result {
            Ok(created) => {
                let super::jobs::Created { response, applied } = created;
                let mut modes = response.modes;
                let mut options = response.config_options.unwrap_or_default();
                catalog::normalize(&mut options, &self.catalog_hints);
                for (target, value) in &applied {
                    catalog::apply_current(&mut modes, &mut options, *target, value);
                }
                let directory = catalog::build(modes.as_ref(), &options);

                // agent 的 sessionId 也占本地 id 空间，跳过已经登记的 s-N
                let mut number = self.state.next_session + 1;
                while self
                    .state
                    .sessions
                    .contains_key(&SessionId::new(format!("s-{number}")))
                {
                    number += 1;
                }
                self.state.next_session = number;
                let session = SessionId::new(format!("s-{number}"));
                let acp = response.session_id.to_string();
                let title_auto = title.is_none();
                let meta = SessionMeta {
                    id: session.clone(),
                    title: title.unwrap_or_else(|| format!("Session {number}")),
                    cwd: Some(cwd),
                    status: SessionStatus::Idle,
                    updated_at_ms: now_ms(),
                    model: directory.model.clone(),
                    agent: directory.agent.clone(),
                    effort: directory.effort.clone(),
                };
                self.state.sessions.insert(
                    session.clone(),
                    Session {
                        meta: meta.clone(),
                        acp: acp.clone(),
                        load: LoadState::Ready,
                        load_waiters: Vec::new(),
                        active_turn: None,
                        prompt_inflight: false,
                        prompt_stale: false,
                        queued: Vec::new(),
                        title_auto,
                        title_pinned: false,
                        thought_seq: 0,
                        cancel: None,
                        cancel_deadline: None,
                        modes,
                        options,
                        tools: ToolBook::default(),
                        commands: Vec::new(),
                    },
                );
                self.state.acp_sessions.insert(acp, session.clone());
                self.state.seqs.insert(session.clone(), 0);
                let replay = self.state.new_replay();
                self.state.replay.insert(session.clone(), replay);

                // 目录以首个报告了选项的会话为准；什么都不报的会话不能占住这个位置
                if self.state.catalog.is_none() && directory.has_options() {
                    self.state.catalog = Some(directory);
                    self.state.catalog_session = Some(session.clone());
                    self.upgrade_catalog_capabilities();
                }

                let result = to_value(&SessionCreateResult {
                    session: meta.clone(),
                });
                self.reply(
                    shell,
                    Reply::with(
                        result,
                        vec![After::Event {
                            session,
                            event: AdapterEvent::SessionCreated { meta },
                        }],
                    ),
                );
            }
            Err(error) => {
                let mut mapped = if matches!(error, AcpError::Timeout(_)) {
                    crate::protocol::AdapterError {
                        code: ErrorCode::Protocol,
                        message: "agent did not create a session in time".to_owned(),
                        retryable: true,
                        session: None,
                        turn: None,
                    }
                } else {
                    self.map_acp_error(&error)
                };
                mapped.session = None;
                self.reply_error(shell, Error::business(mapped));
            }
        }
    }

    /// 建会话、切换与列表共用的超时扫描：桥内预算比前端的命令超时短
    pub(super) fn expire_pending(&mut self) {
        let now = Instant::now();
        let expired: Vec<u64> = self
            .pending_jobs
            .iter()
            .filter_map(|(job, pending)| match pending {
                PendingJob::Create { deadline, .. }
                | PendingJob::Set { deadline, .. }
                | PendingJob::List { deadline, .. }
                | PendingJob::Resume { deadline, .. }
                | PendingJob::Load { deadline, .. }
                    if *deadline <= now =>
                {
                    Some(*job)
                }
                _ => None,
            })
            .collect();
        for job in expired {
            match self.pending_jobs.remove(&job) {
                Some(PendingJob::Create { shell, .. }) => {
                    self.reply_error(
                        shell,
                        Error::business(crate::protocol::AdapterError {
                            code: ErrorCode::Protocol,
                            message: "agent did not create a session in time".to_owned(),
                            retryable: true,
                            session: None,
                            turn: None,
                        }),
                    );
                }
                Some(PendingJob::Set { shell, session, .. }) => {
                    let error = crate::protocol::AdapterError {
                        code: ErrorCode::Protocol,
                        message: "agent did not apply the change in time".to_owned(),
                        retryable: true,
                        session: Some(session.clone()),
                        turn: None,
                    };
                    match shell {
                        Some(shell) => self.reply_error(shell, Error::business(error)),
                        None => {
                            eprintln!("[acp] applying a session option timed out for `{session}`")
                        }
                    }
                }
                Some(PendingJob::Load { session, .. }) => {
                    let waiters = self.reset_restore(&session);
                    self.fail_restore(
                        &session,
                        waiters,
                        crate::protocol::AdapterError {
                            code: ErrorCode::Protocol,
                            message: "agent did not replay the session in time".to_owned(),
                            retryable: true,
                            session: Some(session.clone()),
                            turn: None,
                        },
                    );
                }
                Some(PendingJob::Resume { session, .. }) => {
                    let waiters = self
                        .state
                        .sessions
                        .get_mut(&session)
                        .map(|entry| {
                            entry.load = LoadState::NotLoaded;
                            std::mem::take(&mut entry.load_waiters)
                        })
                        .unwrap_or_default();
                    self.fail_restore(
                        &session,
                        waiters,
                        crate::protocol::AdapterError {
                            code: ErrorCode::Protocol,
                            message: "agent did not restore the session in time".to_owned(),
                            retryable: true,
                            session: Some(session.clone()),
                            turn: None,
                        },
                    );
                }
                Some(PendingJob::List { shell, .. }) => {
                    self.reply_error(
                        shell,
                        Error::business(crate::protocol::AdapterError {
                            code: ErrorCode::Protocol,
                            message: "agent did not list sessions in time".to_owned(),
                            retryable: true,
                            session: None,
                            turn: None,
                        }),
                    );
                }
                _ => {}
            }
        }
    }

    pub(super) fn session_list(
        &mut self,
        shell: &RequestId,
        params: Value,
    ) -> Result<Dispatch, Error> {
        let _: SessionListParams = decode(params)?;
        self.require_cap(&[caps::SESSIONS_LIST], method::SESSION_LIST)?;

        if self.session_list == SessionListSource::Local {
            let sessions = self
                .state
                .sessions
                .values()
                .map(|session| session.meta.clone())
                .collect();
            return Ok(Dispatch::Reply(Reply::ok(to_value(&SessionListResult {
                sessions,
            }))));
        }

        // agent 的列表可能慢，走控制面；预算与建会话共用前端的 10s
        self.next_job += 1;
        let job = self.next_job;
        let deadline = Instant::now() + self.create_timeout;
        self.pending_jobs.insert(
            job,
            PendingJob::List {
                shell: shell.clone(),
                deadline,
            },
        );
        if self
            .control
            .send((
                job,
                Job::ListSessions {
                    cwd: self.session_list_cwd.then(|| self.cwd.clone()),
                    deadline,
                },
            ))
            .is_err()
        {
            self.pending_jobs.remove(&job);
            return Err(Error::new(-32603, "ACP control worker is not running"));
        }
        Ok(Dispatch::Defer)
    }

    pub(super) fn on_list_done(&mut self, job: u64, result: Result<Vec<SessionInfo>, AcpError>) {
        // 逾期应答后迟到的结果直接丢；前端已经收到超时错误
        let Some(PendingJob::List { shell, .. }) = self.pending_jobs.remove(&job) else {
            return;
        };
        match result {
            Ok(sessions) => {
                let sessions = self.adopt_listed(sessions);
                self.reply(shell, Reply::ok(to_value(&SessionListResult { sessions })));
            }
            Err(AcpError::Timeout(_)) => {
                self.reply_error(
                    shell,
                    Error::business(crate::protocol::AdapterError {
                        code: ErrorCode::Protocol,
                        message: "agent did not list sessions in time".to_owned(),
                        retryable: true,
                        session: None,
                        turn: None,
                    }),
                );
            }
            Err(error) => {
                let mapped = self.map_acp_error(&error);
                self.reply_error(shell, Error::business(mapped));
            }
        }
    }

    /// agent 的列表直接当真相：本进程建过的沿用原 `s-N`，其余以 agent 的
    /// sessionId 登记成本地会话，attach / rename / delete 才找得到它
    fn adopt_listed(&mut self, sessions: Vec<SessionInfo>) -> Vec<SessionMeta> {
        // 没有载入手段的 agent，陌生会话点开必然失败，留着就是死链
        let restorable = self.session_restore == SessionRestore::Auto
            && (self.acp_caps.load || self.acp_caps.resume);
        let mut seen = BTreeSet::new();
        let mut hidden = 0usize;
        let mut metas = Vec::with_capacity(sessions.len());
        for info in sessions {
            let acp = info.session_id.to_string();
            // 探测会话还没被接手时不给前端看
            if self
                .state
                .probe
                .as_ref()
                .is_some_and(|probe| probe.acp == acp)
            {
                continue;
            }
            if !seen.insert(acp.clone()) {
                continue;
            }
            if let Some(local) = self.state.acp_sessions.get(&acp) {
                if let Some(meta) = self
                    .state
                    .sessions
                    .get(local)
                    .map(|entry| entry.meta.clone())
                {
                    metas.push(meta);
                }
                continue;
            }
            if !restorable {
                hidden += 1;
                continue;
            }
            metas.push(self.register_listed(acp, info));
        }
        if hidden > 0 && !self.unrestorable_reported {
            self.unrestorable_reported = true;
            eprintln!(
                "[acp] hid {hidden} listed session(s): the agent advertises neither session/load nor session/resume, or restore is off"
            );
        }
        metas
    }

    fn register_listed(&mut self, acp: String, info: SessionInfo) -> SessionMeta {
        let session = SessionId::new(acp.clone());
        if let Some(existing) = self.state.sessions.get(&session) {
            return existing.meta.clone();
        }
        let title_auto = info.title.is_none();
        let meta = SessionMeta {
            id: session.clone(),
            title: info.title.unwrap_or_else(|| acp.clone()),
            cwd: Some(info.cwd.to_string_lossy().into_owned()),
            status: SessionStatus::Idle,
            // agent 给了时间就用它；没给按刚活跃算，别让恢复出来的会话沉到底
            updated_at_ms: info
                .updated_at
                .as_deref()
                .map(iso_ms)
                .filter(|ms| *ms > 0)
                .unwrap_or_else(now_ms),
            model: None,
            agent: None,
            effort: None,
        };
        let replay = self.state.new_replay();
        self.state.sessions.insert(
            session.clone(),
            Session {
                meta: meta.clone(),
                acp: acp.clone(),
                load: LoadState::NotLoaded,
                load_waiters: Vec::new(),
                active_turn: None,
                prompt_inflight: false,
                prompt_stale: false,
                queued: Vec::new(),
                title_auto,
                title_pinned: false,
                thought_seq: 0,
                cancel: None,
                cancel_deadline: None,
                modes: None,
                options: Vec::new(),
                tools: ToolBook::default(),
                commands: Vec::new(),
            },
        );
        self.state.acp_sessions.insert(acp, session.clone());
        self.state.seqs.insert(session.clone(), 0);
        self.state.replay.insert(session, replay);
        meta
    }

    pub(super) fn session_attach(
        &mut self,
        shell: &RequestId,
        params: Value,
    ) -> Result<Dispatch, Error> {
        let params: SessionAttachParams = decode(params)?;
        let limit = match params.limit {
            Some(0) => {
                return Err(Error::invalid_params("limit must be greater than zero"));
            }
            Some(limit) => limit.min(MAX_ATTACH_LIMIT),
            None => DEFAULT_ATTACH_LIMIT,
        };
        let cursor = match params.cursor.as_deref() {
            None => 0,
            Some(cursor) => cursor
                .parse::<u64>()
                .map_err(|_| Error::invalid_params(format!("invalid cursor `{cursor}`")))?,
        };

        let Some(session) = self.state.sessions.get(&params.session) else {
            return Err(unknown_session(&params.session));
        };
        match session.load {
            LoadState::Ready => Ok(Dispatch::Reply(self.history_reply(
                &params.session,
                cursor,
                limit,
            ))),
            // 载入已经在跑：排在它后面，完成后按各自游标回页
            LoadState::Loading => {
                self.wait_for_history(shell, &params.session, cursor, limit);
                Ok(Dispatch::Defer)
            }
            // 集合只在真正要恢复时才用得上；已载入的会话收下也不看
            LoadState::NotLoaded => {
                if !params.mcp.is_empty() {
                    self.require_cap(&[caps::MCP_SESSION], method::SESSION_ATTACH)?;
                }
                let mcp = mcp_servers(&params.mcp, self.acp_caps.mcp)?;
                self.start_restore(shell, &params.session, cursor, limit, mcp)
            }
        }
    }

    /// 历史分页；截断时把 notice 挂在应答之后发，别让前端以为回放完整
    fn history_reply(&self, session: &SessionId, cursor: u64, limit: u32) -> Reply {
        let Some(entry) = self.state.sessions.get(session) else {
            return Reply::ok(Value::Null);
        };
        let meta = entry.meta.clone();
        let page = self
            .state
            .replay
            .get(session)
            .map(|replay| replay.page(cursor, limit as usize));
        let (events, next_cursor, truncated, dropped, first_seq) = match page {
            Some(page) => (
                page.events,
                page.next_cursor,
                page.truncated,
                page.dropped,
                page.first_seq,
            ),
            None => (Vec::new(), None, false, 0, None),
        };
        let after = if truncated {
            vec![After::Event {
                session: session.clone(),
                event: AdapterEvent::Notice {
                    session: Some(session.clone()),
                    code: "replay.truncated".to_owned(),
                    params: std::collections::BTreeMap::from([
                        ("dropped".to_owned(), dropped.to_string()),
                        (
                            "first_seq".to_owned(),
                            first_seq
                                .map(|seq| seq.to_string())
                                .unwrap_or_else(|| "none".to_owned()),
                        ),
                    ]),
                },
            }]
        } else {
            Vec::new()
        };
        Reply::with(
            to_value(&AttachHistory {
                session: meta,
                events,
                next_cursor,
            }),
            after,
        )
    }

    fn wait_for_history(
        &mut self,
        shell: &RequestId,
        session: &SessionId,
        cursor: u64,
        limit: u32,
    ) {
        if let Some(entry) = self.state.sessions.get_mut(session) {
            entry.load_waiters.push(AttachWait {
                shell: shell.clone(),
                cursor,
                limit,
            });
        }
    }

    /// attach 到未载入的会话：登记等待者后起一次载入
    fn start_restore(
        &mut self,
        shell: &RequestId,
        session: &SessionId,
        cursor: u64,
        limit: u32,
        mcp: Vec<McpServer>,
    ) -> Result<Dispatch, Error> {
        self.begin_restore(session, mcp)?;
        self.wait_for_history(shell, session, cursor, limit);
        Ok(Dispatch::Defer)
    }

    /// 起一次载入；attach 与“直接对空会话说话”共用，等待者各自登记
    pub(super) fn begin_restore(
        &mut self,
        session: &SessionId,
        mcp: Vec<McpServer>,
    ) -> Result<(), Error> {
        // load 能拿回历史，resume 只能恢复上下文；都没有就不该出现在列表里
        let restore = self.acp_caps.load;
        if !restore && !self.acp_caps.resume {
            return Err(not_loaded_error(session));
        }
        let fallback = self.cwd.clone();
        let Some(entry) = self.state.sessions.get_mut(session) else {
            return Err(unknown_session(session));
        };
        // 恢复要带会话自己的 cwd：agent 会核对它与建会话时记录的是否一致，
        // 列表里捡回来的会话可能属于别的目录
        let cwd = entry
            .meta
            .cwd
            .as_deref()
            .map(PathBuf::from)
            .unwrap_or(fallback);
        let acp = entry.acp.clone();
        entry.load = LoadState::Loading;

        let budget = if restore {
            self.load_timeout
        } else {
            self.set_timeout
        };
        let deadline = Instant::now() + budget;
        // 待应答比 ACP 调用多留余量：先让 worker 的专用错误回来
        let pending_deadline = if restore {
            deadline + Duration::from_secs(5)
        } else {
            deadline
        };
        self.next_job += 1;
        let job = self.next_job;
        let pending = if restore {
            self.state
                .restores
                .insert(session.clone(), Restore::default());
            PendingJob::Load {
                session: session.clone(),
                deadline: pending_deadline,
            }
        } else {
            PendingJob::Resume {
                session: session.clone(),
                deadline: pending_deadline,
            }
        };
        self.pending_jobs.insert(job, pending);
        // 恢复也要带上前端的会话级集合：建会话时注入过的那批，agent 侧不会替我们记住
        let request = if restore {
            Job::Load {
                acp_session: acp,
                cwd,
                deadline,
                mcp,
            }
        } else {
            Job::Resume {
                acp_session: acp,
                cwd,
                deadline,
                mcp,
            }
        };
        if self.control.send((job, request)).is_err() {
            self.pending_jobs.remove(&job);
            self.restore_suspends.remove(session);
            self.reset_restore(session);
            return Err(Error::new(-32603, "ACP control worker is not running"));
        }
        self.restore_suspends.insert(
            session.clone(),
            RestoreSuspend {
                since: Instant::now(),
                id: None,
            },
        );
        Ok(())
    }

    /// 慢载入到点挂起前端：全屏框只显示适配器文案，输入由前端全部吞掉
    pub(super) fn arm_restore_suspend(&mut self) {
        if !self.state.capabilities.contains(caps::INTERACTION_SUSPEND) {
            return;
        }
        let now = Instant::now();
        let due: Vec<SessionId> = self
            .restore_suspends
            .iter()
            .filter(|(_, pending)| {
                pending.id.is_none()
                    && now.saturating_duration_since(pending.since) >= RESTORE_SUSPEND_AFTER
            })
            .map(|(session, _)| session.clone())
            .collect();
        for session in due {
            let id = format!("restore:{session}");
            emit::global(
                &self.writer,
                AdapterEvent::Suspend {
                    id: id.clone(),
                    title: None,
                    text: "正在恢复会话历史，比预期慢，请稍等…".to_owned(),
                },
            );
            if let Some(pending) = self.restore_suspends.get_mut(&session) {
                pending.id = Some(id);
            }
        }
    }

    /// 载入收尾：挂起过就按同一个 id 解除，没到阈值就什么也不发
    fn settle_restore_suspend(&mut self, session: &SessionId) {
        let Some(pending) = self.restore_suspends.remove(session) else {
            return;
        };
        if let Some(id) = pending.id {
            emit::global(&self.writer, AdapterEvent::Resume { id });
        }
    }

    pub(super) fn on_resume_done(
        &mut self,
        job: u64,
        result: Result<ResumeSessionResponse, AcpError>,
    ) {
        let Some(PendingJob::Resume { session, .. }) = self.pending_jobs.remove(&job) else {
            return;
        };
        match result {
            Ok(response) => {
                let Some(waiters) = self.take_waiters(&session) else {
                    self.settle_restore_suspend(&session);
                    return;
                };
                // resume 也带回目录：恢复的会话要能显示和切换模型、agent 与等级
                self.merge_directory(&session, response.modes, response.config_options);
                // 首条应答带 notice：resume 不提供历史，界面别装作是从头开始
                self.reply_restored(&session, waiters, Some("resume"));
                self.start_next_queued(&session);
            }
            Err(error) => {
                let waiters = self.reset_restore(&session);
                let mapped = self.map_acp_error(&error);
                self.fail_restore(&session, waiters, mapped);
            }
        }
    }

    pub(super) fn on_load_done(&mut self, job: u64, result: Result<jobs::Restored, AcpError>) {
        let Some(PendingJob::Load { session, .. }) = self.pending_jobs.remove(&job) else {
            return;
        };
        match result {
            Ok(restored) => {
                // 标记已追平：回放通知都在这之前写进了回放
                self.finish_restore(&session);
                let Some(waiters) = self.take_waiters(&session) else {
                    self.settle_restore_suspend(&session);
                    return;
                };
                self.merge_directory(&session, restored.modes, restored.options);
                self.reply_restored(&session, waiters, None);
                self.start_next_queued(&session);
            }
            Err(error) => {
                let waiters = self.reset_restore(&session);
                let mapped = self.map_acp_error(&error);
                self.fail_restore(&session, waiters, mapped);
            }
        }
    }

    /// 载入成功：状态置为已载入并取走等待者
    fn take_waiters(&mut self, session: &SessionId) -> Option<Vec<AttachWait>> {
        self.state.sessions.get_mut(session).map(|entry| {
            entry.load = LoadState::Ready;
            std::mem::take(&mut entry.load_waiters)
        })
    }

    /// 载入失败：丢掉回放与序号，回到未载入，等待者可重试
    fn reset_restore(&mut self, session: &SessionId) -> Vec<AttachWait> {
        self.state.restores.remove(session);
        let replay = self.state.new_replay();
        self.state.replay.insert(session.clone(), replay);
        self.state.seqs.insert(session.clone(), 0);
        self.state
            .sessions
            .get_mut(session)
            .map(|entry| {
                entry.load = LoadState::NotLoaded;
                std::mem::take(&mut entry.load_waiters)
            })
            .unwrap_or_default()
    }

    /// load/resume 应答里的目录：恢复出来的会话要能显示与切换模型、agent 与等级
    fn merge_directory(
        &mut self,
        session: &SessionId,
        modes: Option<SessionModeState>,
        options: Option<Vec<SessionConfigOption>>,
    ) {
        let Some(entry) = self.state.sessions.get_mut(session) else {
            return;
        };
        if let Some(modes) = modes {
            entry.modes = Some(modes);
        }
        if let Some(mut options) = options {
            catalog::normalize(&mut options, &self.catalog_hints);
            entry.options = options;
        }
        let directory = catalog::build(entry.modes.as_ref(), &entry.options);
        entry.meta.model = directory.model.clone();
        entry.meta.agent = directory.agent.clone();
        entry.meta.effort = directory.effort.clone();
        // 首个报告了选项的恢复会话也能当目录来源
        if self.state.catalog.is_none() && directory.has_options() {
            self.state.catalog = Some(directory);
            self.state.catalog_session = Some(session.clone());
            self.upgrade_catalog_capabilities();
        }
    }

    /// 把等待中的 attach 按各自游标回页；`reason` 决定首条要不要带提示
    fn reply_restored(
        &mut self,
        session: &SessionId,
        waiters: Vec<AttachWait>,
        reason: Option<&str>,
    ) {
        let mut waiters = waiters.into_iter();
        if let Some(first) = waiters.next() {
            let mut reply = self.history_reply(session, first.cursor, first.limit);
            if let Some(reason) = reason {
                reply.after.push(After::Event {
                    session: session.clone(),
                    event: AdapterEvent::Notice {
                        session: Some(session.clone()),
                        code: "history.unavailable".to_owned(),
                        params: std::collections::BTreeMap::from([(
                            "reason".to_owned(),
                            reason.to_owned(),
                        )]),
                    },
                });
            }
            self.reply(first.shell, reply);
        }
        for wait in waiters {
            let reply = self.history_reply(session, wait.cursor, wait.limit);
            self.reply(wait.shell, reply);
        }
        self.settle_restore_suspend(session);
    }

    /// 载入失败：等待者拿原样错误，排队回合补失败记录，状态回未载入可重试
    fn fail_restore(
        &mut self,
        session: &SessionId,
        waiters: Vec<AttachWait>,
        error: crate::protocol::AdapterError,
    ) {
        for wait in waiters {
            self.reply_error(wait.shell, Error::business(error.clone()));
        }
        self.fail_queued(session, "session history could not be restored");
        self.settle_restore_suspend(session);
    }

    /// 放弃在途载入：等待者回未知会话，状态回未载入
    fn abandon_restore(&mut self, session: &SessionId) {
        let Some(entry) = self.state.sessions.get_mut(session) else {
            return;
        };
        entry.load = LoadState::NotLoaded;
        let waiters = std::mem::take(&mut entry.load_waiters);
        for wait in waiters {
            self.reply_error(wait.shell, unknown_session(session));
        }
        self.settle_restore_suspend(session);
    }

    pub(super) fn session_rename(&mut self, params: Value) -> Result<Dispatch, Error> {
        let params: SessionRenameParams = decode(params)?;
        self.require_cap(&[caps::SESSIONS_TITLE], method::SESSION_RENAME)?;
        let title = params.title.trim().to_owned();
        if title.is_empty() {
            return Err(Error::invalid_params("title must not be empty"));
        }
        let Some(session) = self.state.sessions.get_mut(&params.session) else {
            return Err(unknown_session(&params.session));
        };
        session.meta.title = title.clone();
        session.meta.updated_at_ms = now_ms();
        session.title_auto = false;
        // 用户改的名字优先于 agent 的自动标题；等 agent 报回同一个标题才解除
        session.title_pinned = true;
        let meta = session.meta.clone();
        let acp = session.acp.clone();

        if self.title_sync && self.acp_caps.title {
            self.request_title(params.session.clone(), acp, title);
        }

        Ok(Dispatch::Reply(Reply::with(
            Value::Null,
            vec![After::Event {
                session: params.session,
                event: AdapterEvent::SessionUpdated { meta },
            }],
        )))
    }

    pub(super) fn session_delete(&mut self, params: Value) -> Result<Dispatch, Error> {
        let params: SessionDeleteParams = decode(params)?;
        self.require_cap(&[caps::SESSIONS_DELETE], method::SESSION_DELETE)?;
        let Some((acp, prompt_inflight)) = self
            .state
            .sessions
            .get(&params.session)
            .map(|session| (session.acp.clone(), session.prompt_inflight))
        else {
            return Err(unknown_session(&params.session));
        };

        if prompt_inflight {
            let _ = self
                .acp
                .notify("session/cancel", json!({ "sessionId": acp.clone() }));
        }
        // 载入在途时删会话：等待者回未知会话；迟到的结果因为没有 pending 任务会被丢掉
        if self
            .state
            .sessions
            .get(&params.session)
            .is_some_and(|session| session.load == LoadState::Loading)
        {
            self.pending_jobs.retain(|_, pending| match pending {
                PendingJob::Resume { session, .. } | PendingJob::Load { session, .. } => {
                    *session != params.session
                }
                _ => true,
            });
            self.state.restores.remove(&params.session);
            self.abandon_restore(&params.session);
        }
        self.cancel_pending_session(&params.session, RequestCancelReason::SessionStopped, false);
        self.state.paused.remove(&params.session);
        self.state.outbox.remove(&params.session);
        emit::session(
            &mut self.state,
            &self.writer,
            &params.session,
            now_ms(),
            |_| AdapterEvent::SessionRemoved {
                session: params.session.clone(),
            },
        );
        self.state.sessions.remove(&params.session);
        self.state.acp_sessions.remove(&acp);
        self.state.replay.remove(&params.session);
        self.state.seqs.remove(&params.session);
        self.state.blobs.remove(&params.session);
        self.state.uploads.remove(&params.session);
        self.gated.retain(|turn| turn.session != params.session);
        self.reseed_catalog_after_delete(&params.session);

        if self.acp_caps.delete {
            self.request_delete(&acp);
        }
        Ok(Dispatch::Reply(Reply::ok(Value::Null)))
    }

    /// 目录来源被删除后换一个仍报告选项的会话接手；没有就清空，让下一个会话重建
    fn reseed_catalog_after_delete(&mut self, removed: &SessionId) {
        if self.state.catalog_session.as_ref() != Some(removed) {
            return;
        }
        let replacement = self.state.sessions.iter().find_map(|(id, session)| {
            let directory = catalog::build(session.modes.as_ref(), &session.options);
            directory.has_options().then(|| (id.clone(), directory))
        });
        match replacement {
            Some((id, directory)) => {
                self.state.catalog = Some(directory);
                self.state.catalog_session = Some(id);
            }
            None => {
                self.state.catalog = None;
                self.state.catalog_session = None;
            }
        }
        self.upgrade_catalog_capabilities();
    }

    pub(super) fn flow_pause(&mut self, params: Value) -> Result<Dispatch, Error> {
        let params: crate::protocol::FlowPauseParams = decode(params)?;
        if !self.state.sessions.contains_key(&params.session) {
            return Err(unknown_session(&params.session));
        }
        self.state.paused.insert(params.session);
        Ok(Dispatch::Reply(Reply::ok(Value::Null)))
    }

    pub(super) fn flow_resume(&mut self, params: Value) -> Result<Dispatch, Error> {
        let params: crate::protocol::FlowResumeParams = decode(params)?;
        if !self.state.sessions.contains_key(&params.session) {
            return Err(unknown_session(&params.session));
        }
        self.state.paused.remove(&params.session);
        emit::flush(&mut self.state, &self.writer, &params.session);
        Ok(Dispatch::Reply(Reply::ok(Value::Null)))
    }

    fn resolve_cwd(&self, cwd: Option<&str>) -> Result<PathBuf, Error> {
        let path = match cwd {
            Some(cwd) => {
                let path = PathBuf::from(cwd);
                if path.is_absolute() {
                    path
                } else {
                    self.cwd.join(path)
                }
            }
            None => self.cwd.clone(),
        };
        if !path.is_dir() {
            return Err(Error::invalid_params(format!(
                "cwd `{}` is not a directory",
                path.display()
            )));
        }
        Ok(path)
    }

    /// 迟到的建会话结果：本地已经放弃，尽力在 agent 侧关掉
    fn close_orphan(&mut self, acp_session: String) {
        if self.acp_caps.close {
            self.request_close(&acp_session);
        } else {
            eprintln!("[acp] late session `{acp_session}` has no owner");
        }
    }

    fn request_close(&mut self, acp_session: &str) {
        self.next_job += 1;
        let job = self.next_job;
        let _ = self.control.send((
            job,
            Job::Close {
                acp_session: acp_session.to_owned(),
            },
        ));
    }

    pub(super) fn request_delete(&mut self, acp_session: &str) {
        self.next_job += 1;
        let job = self.next_job;
        let _ = self.control.send((
            job,
            Job::Delete {
                acp_session: acp_session.to_owned(),
            },
        ));
    }

    /// 改名同步是尽力而为：本地已经改好，agent 的应答只用来对齐规范化后的标题
    fn request_title(&mut self, session: SessionId, acp_session: String, title: String) {
        self.next_job += 1;
        let job = self.next_job;
        self.pending_jobs.insert(
            job,
            PendingJob::Title {
                session,
                title: title.clone(),
            },
        );
        if self
            .control
            .send((job, Job::SetTitle { acp_session, title }))
            .is_err()
        {
            self.pending_jobs.remove(&job);
            eprintln!("[acp] title sync skipped: control worker is not running");
        }
    }

    pub(super) fn on_title_done(&mut self, id: u64, result: Result<String, AcpError>) {
        let Some(PendingJob::Title { session, title }) = self.pending_jobs.remove(&id) else {
            if let Err(error) = result {
                eprintln!("[acp] title result for an unknown job `{id}`: {error}");
            }
            return;
        };
        match result {
            Ok(stored) => {
                let stored = stored.trim();
                if stored.is_empty() {
                    return;
                }
                let updated = {
                    let Some(entry) = self.state.sessions.get_mut(&session) else {
                        return;
                    };
                    if !entry.title_pinned
                        || entry.meta.title != title
                        || entry.meta.title == stored
                    {
                        None
                    } else {
                        entry.meta.title = stored.to_owned();
                        entry.meta.updated_at_ms = now_ms();
                        Some(entry.meta.clone())
                    }
                };
                if let Some(meta) = updated {
                    emit::session(&mut self.state, &self.writer, &session, now_ms(), |_| {
                        AdapterEvent::SessionUpdated { meta }
                    });
                }
            }
            Err(error) => {
                let params =
                    std::collections::BTreeMap::from([("message".to_owned(), error.to_string())]);
                emit::session(&mut self.state, &self.writer, &session, now_ms(), |_| {
                    AdapterEvent::Notice {
                        session: Some(session.clone()),
                        code: "session.title_sync_failed".to_owned(),
                        params: params.clone(),
                    }
                });
            }
        }
    }
}
