//! agent-tui 适配器服务层：主循环、握手、分发与生命周期

mod blobs;
mod catalog;
mod clock;
mod emit;
mod incoming;
mod jobs;
mod probe;
mod replay;
mod request;
mod restore;
mod session;
mod state;
mod turn;
mod writer;

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::io::{self, BufRead};
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread;
use std::time::{Duration, Instant};

use agent_client_protocol_schema::v1::{
    AuthMethod, ImageContent, InitializeResponse, PromptResponse,
};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use crate::acp::{self, Connection, Error as AcpError, Incoming, SpawnSpec};
use crate::bridge::catalog::Hints;
use crate::profile::{SessionListSource, SessionRestore};
use crate::protocol::{
    AdapterError, AdapterEvent, AdapterInfo, BlobRef, CapabilitySet, ErrorCode, Frame,
    InitializeParams, InitializeResult, Limits, McpSupport, PromptDelivery, ProtocolVersion,
    RequestId, SessionId, TurnId, caps, decode_line, error_code, error_line, is_disabled, method,
    response_line,
};

use self::clock::now_ms;
use self::state::State;
use self::writer::Writer;

const TICK: Duration = Duration::from_millis(50);
/// 载入慢到这个点才挂起前端：一次快载入不该闪一个全屏框
const RESTORE_SUSPEND_AFTER: Duration = Duration::from_millis(900);
const ADAPTER_ID: &str = "acp";
const ADAPTER_NAME: &str = "ACP Bridge";

pub struct Config {
    pub spec: SpawnSpec,
    pub cwd: PathBuf,
    pub create_timeout: Duration,
    pub set_timeout: Duration,
    pub cancel_grace: Duration,
    pub permission_timeout: Duration,
    pub shutdown_grace: Duration,
    /// 恢复历史（`session/load` 回放）的预算
    pub load_timeout: Duration,
    /// 0 表示不设闸门
    pub max_concurrent_turns: usize,
    pub replay_max_events: usize,
    pub replay_max_bytes: usize,
    pub blob_max_bytes: u64,
    pub blob_cache_bytes: usize,
    pub disabled_capabilities: BTreeSet<String>,
    pub catalog_hints: Hints,
    pub session_list: SessionListSource,
    pub session_restore: SessionRestore,
    /// `session/list` 是否下发 cwd 作过滤条件
    pub session_list_cwd: bool,
    pub title_sync: bool,
    /// 握手后建临时会话探测目录，落地页无需等首个会话就能选模型
    pub catalog_probe: bool,
}

/// 启动 ACP 会话与控制面工作线程；握手失败直接退出，前端会看到进程结束
pub fn serve(config: Config) -> Result<(), Box<dyn std::error::Error>> {
    let (conn, incoming) = Connection::connect(&config.spec)?;
    let (response, raw) =
        match acp::init::initialize_raw(&conn, "acp2rsjp", env!("CARGO_PKG_VERSION")) {
            Ok(value) => value,
            Err(error) => {
                conn.kill();
                return Err(format!("agent handshake failed: {error}").into());
            }
        };
    let acp_caps = AcpCaps::from_init(&response, &raw);
    // 前端 attach 预算 30s；桥内待应答是 load 预算 + 5s，超了前端会先超时
    let attach_budget = config.load_timeout + Duration::from_secs(5);
    if attach_budget > Duration::from_secs(30) {
        eprintln!(
            "[acp] load timeout {:?} (+5s margin) exceeds the 30s attach budget; the frontend may time out first",
            config.load_timeout
        );
    }
    let auth_methods = auth_methods(&response);
    // 本地表一直在；问 agent 的列表要它真的支持 session/list
    let list = config.session_list == SessionListSource::Local || acp_caps.list;
    let capabilities = base_capabilities(
        &config.disabled_capabilities,
        list,
        acp_caps.image_prompt,
        config.max_concurrent_turns != 1,
    );

    let (writer, writer_handle) = writer::spawn()?;
    let (msg_tx, msg_rx) = mpsc::channel::<Msg>();
    spawn_shell_reader(msg_tx.clone());

    let acp_tx = msg_tx.clone();
    thread::spawn(move || {
        for message in incoming {
            if acp_tx.send(Msg::Acp(message)).is_err() {
                break;
            }
        }
    });

    let (control_tx, control_rx) = mpsc::channel();
    jobs::spawn(
        conn.clone(),
        control_rx,
        msg_tx.clone(),
        config.catalog_hints.clone(),
    );

    let mut server = Server {
        writer,
        state: State::new(
            capabilities.clone(),
            config.replay_max_events,
            config.replay_max_bytes,
            config.blob_cache_bytes,
        ),
        acp: conn,
        acp_caps,
        cwd: config.cwd,
        control: control_tx,
        msg_tx,
        pending_jobs: BTreeMap::new(),
        deferred_prompts: Vec::new(),
        deferred_loads: Vec::new(),
        restore_suspends: BTreeMap::new(),
        gated: VecDeque::new(),
        marker_seen: 0,
        next_job: 0,
        create_timeout: config.create_timeout,
        set_timeout: config.set_timeout,
        cancel_grace: config.cancel_grace,
        permission_timeout: config.permission_timeout,
        shutdown_grace: config.shutdown_grace,
        load_timeout: config.load_timeout,
        max_concurrent_turns: config.max_concurrent_turns,
        blob_max_bytes: config.blob_max_bytes,
        images_enabled: capabilities.contains(caps::CHAT_IMAGES),
        disabled: config.disabled_capabilities,
        catalog_hints: config.catalog_hints,
        session_list: config.session_list,
        session_restore: config.session_restore,
        session_list_cwd: config.session_list_cwd,
        unrestorable_reported: false,
        title_sync: config.title_sync,
        catalog_probe: config.catalog_probe,
        probe_started: false,
        auth_methods,
    };
    server.run(msg_rx);
    server.finish();
    let _ = writer_handle.join();
    Ok(())
}

pub(crate) enum Msg {
    Shell(String),
    ShellClosed,
    Acp(Incoming),
    JobDone(u64, jobs::JobResult),
}

pub(crate) struct Server {
    pub(super) writer: Writer,
    pub(super) state: State,
    pub(super) acp: Connection,
    pub(super) acp_caps: AcpCaps,
    pub(super) cwd: PathBuf,
    pub(super) control: Sender<(u64, jobs::Job)>,
    /// 提示线程结束后回送结果；每条提示线程各自持有一个克隆
    pub(super) msg_tx: Sender<Msg>,
    pub(super) pending_jobs: BTreeMap<u64, PendingJob>,
    /// prompt 响应先于最后几条 update 到达时，等入站标记追平再收尾
    pub(super) deferred_prompts: Vec<(u64, u64, Result<PromptResponse, AcpError>)>,
    /// load 响应先于最后几条回放更新到达：等标记追平再回 attach
    pub(super) deferred_loads: Vec<(u64, u64, Result<jobs::Restored, AcpError>)>,
    /// 慢载入占着前端的记账：载入起点与已发出的挂起 id
    pub(super) restore_suspends: BTreeMap<SessionId, RestoreSuspend>,
    /// 已受理但受并发闸门限制、尚未发出 ACP 提示的回合
    pub(super) gated: VecDeque<GatedTurn>,
    pub(super) marker_seen: u64,
    pub(super) next_job: u64,
    pub(super) create_timeout: Duration,
    pub(super) set_timeout: Duration,
    pub(super) cancel_grace: Duration,
    pub(super) permission_timeout: Duration,
    pub(super) shutdown_grace: Duration,
    /// 恢复历史的 ACP 预算；attach 的待应答上限在它之上再留余量
    pub(super) load_timeout: Duration,
    pub(super) max_concurrent_turns: usize,
    /// 单张图片上限；前端 initialize 后会再按 `limits.max_blob_bytes` 收紧
    pub(super) blob_max_bytes: u64,
    pub(super) images_enabled: bool,
    pub(super) disabled: BTreeSet<String>,
    pub(super) catalog_hints: Hints,
    /// `session.list` 的取数来源
    pub(super) session_list: SessionListSource,
    /// 从 agent 列表恢复会话的策略
    pub(super) session_restore: SessionRestore,
    /// `session/list` 是否带 cwd：有 agent 把 cwd 当 scope，游标和它不能同时出现
    pub(super) session_list_cwd: bool,
    /// “隐藏了不可恢复的会话”只提示一次，列表会被反复请求
    pub(super) unrestorable_reported: bool,
    pub(super) title_sync: bool,
    pub(super) catalog_probe: bool,
    /// 探测只开一次：重复 `initialize` 不重复建会话
    pub(super) probe_started: bool,
    pub(super) auth_methods: Vec<AuthMethodInfo>,
}

pub(crate) struct GatedTurn {
    pub(super) session: SessionId,
    pub(super) turn: TurnId,
    pub(super) text: String,
    pub(super) images: Vec<ImageContent>,
}

/// 一次载入的前端挂起：过阈值才发 suspend，收尾时按同一个 id 解除
pub(crate) struct RestoreSuspend {
    pub(super) since: Instant,
    /// 已发出的挂起 id；还没到阈值就是 `None`
    pub(super) id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AuthMethodInfo {
    pub(super) id: String,
    pub(super) name: String,
}

#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct AcpCaps {
    pub(crate) delete: bool,
    pub(crate) close: bool,
    pub(crate) title: bool,
    pub(crate) list: bool,
    /// `agentCapabilities.loadSession`：能回放历史
    pub(crate) load: bool,
    /// `sessionCapabilities.resume`：能恢复上下文但不回放
    pub(crate) resume: bool,
    /// `promptCapabilities.image`：提示里收得下图片块
    pub(crate) image_prompt: bool,
    /// `mcpCapabilities`：stdio 按规范必须支持，http/sse 看声明
    pub(crate) mcp: McpSupport,
}

impl AcpCaps {
    fn from_init(response: &InitializeResponse, raw: &Value) -> Self {
        let sessions = &response.agent_capabilities.session_capabilities;
        Self {
            delete: sessions.delete.is_some(),
            close: sessions.close.is_some(),
            list: sessions.list.is_some(),
            // title 仍是 unstable 字段，只能按原始 JSON 探测
            title: raw
                .pointer("/agentCapabilities/sessionCapabilities/title")
                .is_some_and(|value| !value.is_null()),
            load: response.agent_capabilities.load_session,
            resume: sessions.resume.is_some(),
            // promptCapabilities 也是 unstable 形状之外的原始字段，和 title 一样按 JSON 探测
            image_prompt: raw
                .pointer("/agentCapabilities/promptCapabilities/image")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            mcp: McpSupport {
                http: response.agent_capabilities.mcp_capabilities.http,
                sse: response.agent_capabilities.mcp_capabilities.sse,
            },
        }
    }
}

fn auth_methods(response: &InitializeResponse) -> Vec<AuthMethodInfo> {
    response
        .auth_methods
        .iter()
        .filter_map(|method| match method {
            AuthMethod::Agent(method) => Some(AuthMethodInfo {
                id: method.id.to_string(),
                name: method.name.clone(),
            }),
            // terminal 方法要求客户端直接跑交互式程序，桥没有终端可给
            _ => None,
        })
        .collect()
}

pub(super) enum PendingJob {
    Create {
        shell: RequestId,
        title: Option<String>,
        cwd: String,
        deadline: Instant,
    },
    /// 会话级切换；`shell` 为 `None` 表示建会话时顺手应用的选择，无需应答
    Set {
        shell: Option<RequestId>,
        session: SessionId,
        target: crate::bridge::catalog::Target,
        value: String,
        deadline: Instant,
    },
    /// ACP 的会话列表；逾期后迟到的结果直接丢弃
    List {
        shell: RequestId,
        deadline: Instant,
    },
    /// 会话载入；等待中的 attach 存在会话自己的 `load_waiters` 里
    Resume {
        session: SessionId,
        deadline: Instant,
    },
    /// 历史回放；比 resume 多等一段回放流
    Load {
        session: SessionId,
        deadline: Instant,
    },
    Prompt {
        session: SessionId,
        turn: TurnId,
    },
    /// 改名同步；只做尽力而为，不阻塞前端的应答
    Title {
        session: SessionId,
        title: String,
    },
}

pub(super) struct Reply {
    pub(super) result: Value,
    pub(super) after: Vec<After>,
}

impl Reply {
    pub(super) fn ok(result: Value) -> Self {
        Self {
            result,
            after: Vec::new(),
        }
    }

    pub(super) fn with(result: Value, after: Vec<After>) -> Self {
        Self { result, after }
    }
}

pub(super) enum After {
    Event {
        session: SessionId,
        event: AdapterEvent,
    },
    StartTurn {
        session: SessionId,
        turn: TurnId,
        text: String,
        delivery: PromptDelivery,
        images: Vec<ImageContent>,
        attachments: Vec<BlobRef>,
    },
}

pub(super) enum Dispatch {
    Reply(Reply),
    Defer,
    Exit(Result<Reply, Error>),
}

#[derive(Debug)]
pub(super) struct Error {
    code: i32,
    message: String,
    data: Option<Value>,
}

impl Error {
    pub(super) fn new(code: i32, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            data: None,
        }
    }

    pub(super) fn invalid_params(message: impl Into<String>) -> Self {
        Self::new(error_code::INVALID_PARAMS, message)
    }

    pub(super) fn method_not_found(method: &str) -> Self {
        Self::new(
            error_code::METHOD_NOT_FOUND,
            format!("unknown method `{method}`"),
        )
    }

    pub(super) fn business(error: AdapterError) -> Self {
        Self {
            code: error_code::BUSINESS_ERROR,
            message: error.message.clone(),
            data: Some(json!({ "error": error })),
        }
    }

    pub(super) fn capability(capability: &str, method: &str, session: Option<&SessionId>) -> Self {
        let error = AdapterError {
            code: ErrorCode::Protocol,
            message: format!("adapter does not support `{method}`: missing `{capability}`"),
            retryable: false,
            session: session.cloned(),
            turn: None,
        };
        Self {
            code: error_code::CAPABILITY_UNAVAILABLE,
            message: error.message.clone(),
            data: Some(json!({ "error": error })),
        }
    }

    fn line(&self, id: Option<&RequestId>) -> String {
        error_line(id, self.code, &self.message, self.data.clone())
    }
}

impl Server {
    fn run(&mut self, messages: Receiver<Msg>) {
        loop {
            match messages.recv_timeout(TICK) {
                Ok(Msg::Shell(line)) => {
                    if !self.on_shell_line(line) {
                        break;
                    }
                }
                Ok(Msg::ShellClosed) => break,
                Ok(Msg::Acp(message)) => {
                    if !self.on_incoming(message) {
                        break;
                    }
                }
                Ok(Msg::JobDone(id, result)) => self.on_job_done(id, result),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => break,
            }
            // 每处理一条消息都扫超时：持续 update 时 recv 不会进入 Timeout 分支
            self.tick();
        }
    }

    fn on_shell_line(&mut self, line: String) -> bool {
        let frame = match decode_line(&line) {
            Ok(frame) => frame,
            Err(error) => {
                self.writer
                    .send(error_line(None, error.code(), error.to_string(), None));
                return true;
            }
        };
        let Frame::Request { id, method, params } = frame else {
            return true;
        };
        match self.dispatch(&id, &method, params) {
            Ok(Dispatch::Reply(reply)) => self.reply(id, reply),
            Ok(Dispatch::Defer) => {}
            Ok(Dispatch::Exit(Ok(reply))) => {
                self.reply(id, reply);
                return false;
            }
            Ok(Dispatch::Exit(Err(error))) => {
                self.reply_error(id, error);
                return false;
            }
            Err(error) => self.reply_error(id, error),
        }
        true
    }

    fn dispatch(
        &mut self,
        id: &RequestId,
        method_name: &str,
        params: Value,
    ) -> Result<Dispatch, Error> {
        match method_name {
            method::INITIALIZE => self.initialize(params),
            method::SHUTDOWN => Ok(Dispatch::Exit(Ok(Reply::ok(Value::Null)))),
            method::SESSION_CREATE => self.session_create(id, params),
            method::SESSION_LIST => self.session_list(id, params),
            method::SESSION_ATTACH => self.session_attach(id, params),
            method::SESSION_INTERRUPT => self.session_interrupt(params),
            method::SESSION_RENAME => self.session_rename(params),
            method::SESSION_DELETE => self.session_delete(params),
            method::PROMPT => self.prompt(params),
            method::UI_RESPONSE => self.ui_response(params),
            method::UI_DISMISS => self.ui_dismiss(params),
            method::FLOW_PAUSE => self.flow_pause(params),
            method::FLOW_RESUME => self.flow_resume(params),
            method::MODELS_LIST => self.models_list(params),
            method::MODEL_SET => self.model_set(id, params),
            method::EFFORT_SET => self.effort_set(id, params),
            method::AGENTS_LIST => self.agents_list(params),
            method::AGENT_SET => self.agent_set(id, params),
            method::COMMANDS_LIST => self.commands_list(params),
            method::COMMAND_INVOKE => self.command_invoke(params),
            method::BLOB_GET => self.blob_get(params),
            method::BLOB_PUT => self.blob_put(params),
            method::SESSION_FORK => Err(Error::capability("sessions.fork", method_name, None)),
            method::SESSION_REWIND => Err(Error::capability("sessions.rewind", method_name, None)),
            method::SESSION_COMPACT => {
                Err(Error::capability("sessions.compact", method_name, None))
            }
            method::FILES_COMPLETE => Err(Error::capability("files.complete", method_name, None)),
            other => Err(Error::method_not_found(other)),
        }
    }

    fn initialize(&mut self, params: Value) -> Result<Dispatch, Error> {
        let params: InitializeParams = decode(params)?;
        if params.limits.max_blob_bytes > 0 {
            self.blob_max_bytes = self.blob_max_bytes.min(params.limits.max_blob_bytes);
        }
        let local = ProtocolVersion::CURRENT;
        if !local.is_compatible_with(params.protocol) {
            return Ok(Dispatch::Exit(Err(Error {
                code: error_code::INCOMPATIBLE_VERSION,
                message: format!(
                    "protocol major {} is not supported (need {})",
                    params.protocol.major, local.major
                ),
                data: Some(json!({ "peer": params.protocol, "local": local })),
            })));
        }
        if self.catalog_probe && !self.probe_started {
            self.probe_started = true;
            self.start_catalog_probe();
        }
        let result = InitializeResult {
            protocol: local,
            adapter: AdapterInfo {
                id: ADAPTER_ID.to_owned(),
                name: ADAPTER_NAME.to_owned(),
                version: env!("CARGO_PKG_VERSION").to_owned(),
            },
            capabilities: self.state.capabilities.clone(),
            // 前端按这个上限决定要不要取 blob，必须报收紧后的生效值
            limits: Limits {
                max_blob_bytes: self.blob_max_bytes,
                ..Limits::default()
            },
        };
        Ok(Dispatch::Reply(Reply::ok(to_value(&result))))
    }

    fn reply(&mut self, id: RequestId, reply: Reply) {
        self.writer.send(response_line(&id, &reply.result));
        self.run_after(reply.after);
    }

    fn reply_error(&mut self, id: RequestId, error: Error) {
        self.writer.send(error.line(Some(&id)));
    }

    fn run_after(&mut self, after: Vec<After>) {
        for item in after {
            match item {
                After::Event { session, event } => {
                    emit::session(&mut self.state, &self.writer, &session, now_ms(), |_| event);
                }
                After::StartTurn {
                    session,
                    turn,
                    text,
                    delivery,
                    images,
                    attachments,
                } => self.start_turn(session, turn, text, delivery, images, attachments),
            }
        }
    }

    fn on_job_done(&mut self, id: u64, result: jobs::JobResult) {
        match result {
            jobs::JobResult::NewSession(result) => self.on_create_done(id, result),
            jobs::JobResult::Probe(result) => self.on_probe_done(result),
            jobs::JobResult::Prompt(result, token) => {
                if token > self.marker_seen {
                    self.deferred_prompts.push((id, token, result));
                } else {
                    self.on_prompt_done(id, result);
                }
            }
            jobs::JobResult::Done(result) => self.on_set_done(id, result),
            jobs::JobResult::List(result) => self.on_list_done(id, result),
            jobs::JobResult::Resume(result) => self.on_resume_done(id, result),
            jobs::JobResult::Load(result) => {
                let marker = result.as_ref().map(|restored| restored.marker).unwrap_or(0);
                if marker > self.marker_seen {
                    self.deferred_loads.push((id, marker, result));
                } else {
                    self.on_load_done(id, result);
                }
            }
            jobs::JobResult::Title(result) => self.on_title_done(id, result),
        }
    }

    /// 入站标记追平：该响应之前的更新都已处理，可以安全收尾
    pub(super) fn on_marker(&mut self, token: u64) {
        self.marker_seen = self.marker_seen.max(token);
        while let Some(index) = self
            .deferred_prompts
            .iter()
            .position(|(_, token, _)| *token <= self.marker_seen)
        {
            let (job, _, result) = self.deferred_prompts.remove(index);
            self.on_prompt_done(job, result);
        }
        while let Some(index) = self
            .deferred_loads
            .iter()
            .position(|(_, token, _)| *token <= self.marker_seen)
        {
            let (job, _, result) = self.deferred_loads.remove(index);
            self.on_load_done(job, result);
        }
    }

    fn tick(&mut self) {
        self.expire_pending();
        self.expire_probe();
        self.expire_cancels();
        self.expire_requests();
        self.pump_gate();
        self.arm_restore_suspend();
    }

    fn finish(&mut self) {
        let code = self.acp.shutdown(self.shutdown_grace).or_else(|| {
            self.acp.kill();
            self.acp.exit_code()
        });
        emit::global(&self.writer, AdapterEvent::Exited { code });
        self.writer.stop();
    }

    /// 方法级能力前置：硬前置一并校验，避免禁用父节点后子能力仍放行
    fn require_cap(&self, capabilities: &[&str], method: &str) -> Result<(), Error> {
        for capability in capabilities {
            if !self.state.capabilities.contains(capability) {
                return Err(Error::capability(capability, method, None));
            }
        }
        Ok(())
    }
}

fn base_capabilities(
    disabled: &BTreeSet<String>,
    list: bool,
    image_prompt: bool,
    switch_running: bool,
) -> CapabilitySet {
    let capabilities = CapabilitySet::new()
        .with(caps::CHAT_STREAM)
        .with(caps::CHAT_REASONING)
        .with(caps::PROMPT_SEND)
        .with(caps::PROMPT_DELIVERY)
        .with(caps::CHAT_TOOLS)
        .with(caps::CHAT_DIFF)
        .with(caps::TASKS_TODOS)
        .with(caps::COMMANDS_INVOKE)
        .with(caps::COMMANDS_LIST)
        .with(caps::INTERACTION_APPROVALS)
        .with(caps::INTERACTION_QUESTIONS)
        .with(caps::INTERACTION_SUSPEND)
        .with(caps::CHAT_IMAGES)
        .with(caps::EVENTS_TIMESTAMP)
        .with(caps::SESSIONS_CREATE)
        .with(caps::SESSIONS_REPLAY)
        .with(caps::SESSIONS_PARK)
        .with(caps::SESSIONS_INTERRUPT)
        .with(caps::SESSIONS_INTERRUPT_KEEP_QUEUE)
        .with(caps::SESSIONS_TITLE)
        .with(caps::SESSIONS_DELETE)
        // stdio 是 ACP 规范强制，会话级集合恒声明；http/sse 在 mcp_servers 里收窄
        .with(caps::MCP_SESSION);
    // 图片提示要 agent 真的收得下；没声明就不给前端开图片粘贴
    let capabilities = if image_prompt {
        capabilities.with(caps::PROMPT_ATTACHMENTS)
    } else {
        capabilities
    };
    // 闸门放得下第二个回合才允许前端在运行中切会话；park 被禁用时一并撤回
    let capabilities = if switch_running && !is_disabled(disabled, caps::SESSIONS_PARK) {
        capabilities.with(caps::SESSIONS_SWITCH_RUNNING)
    } else {
        capabilities
    };
    let capabilities = if list {
        capabilities.with(caps::SESSIONS_LIST)
    } else {
        capabilities
    };
    capabilities.without(disabled)
}

impl Server {
    /// 补能力位并广播一次快照；没有变化就不发事件
    pub(super) fn ensure_capabilities(&mut self, ids: &[&str]) -> bool {
        let mut changed = false;
        for id in ids {
            if is_disabled(&self.disabled, id) {
                continue;
            }
            if !self.state.capabilities.contains(id) {
                self.state.capabilities.insert(*id);
                changed = true;
            }
        }
        if changed {
            emit::global(
                &self.writer,
                AdapterEvent::CapabilitiesChanged {
                    capabilities: self.state.capabilities.clone(),
                },
            );
        }
        changed
    }

    /// ACP 错误映射；需要登录时把可用的认证方法带进消息
    pub(super) fn map_acp_error(&self, error: &AcpError) -> AdapterError {
        let mut mapped = acp_error(error);
        if mapped.code == ErrorCode::Auth && !self.auth_methods.is_empty() {
            let methods = self
                .auth_methods
                .iter()
                .map(|method| method.id.as_str())
                .collect::<Vec<_>>()
                .join(", ");
            mapped.message = format!(
                "{}; log in once with `--probe --auth-method <id>` or `[auth] method`; serve never authenticates (available: {methods})",
                mapped.message
            );
        }
        mapped
    }

    /// 目录变化后按可兑现的部分升级能力：模型、agent、思考等级
    pub(super) fn upgrade_catalog_capabilities(&mut self) -> bool {
        let Some(catalog) = self.state.catalog.as_ref() else {
            return false;
        };
        let models_off = is_disabled(&self.disabled, caps::MODELS_LIST);
        let agents_off = is_disabled(&self.disabled, caps::AGENTS_LIST);
        let mut ids = Vec::new();
        if !models_off && !catalog.models.is_empty() {
            ids.push(caps::MODELS_LIST);
            ids.push(caps::MODELS_SWITCH);
        }
        if !models_off && !catalog.efforts.is_empty() && !catalog.models.is_empty() {
            ids.push(caps::MODELS_EFFORT);
        }
        if !agents_off && !catalog.agents.is_empty() {
            ids.push(caps::AGENTS_LIST);
            ids.push(caps::AGENTS_SWITCH);
        }
        self.ensure_capabilities(&ids)
    }
}

pub(super) fn decode<T: DeserializeOwned>(params: Value) -> Result<T, Error> {
    serde_json::from_value(params).map_err(|error| Error::invalid_params(error.to_string()))
}

pub(super) fn to_value<T: Serialize>(value: &T) -> Value {
    serde_json::to_value(value).expect("response serializes")
}

/// 从 agent 列表登记、但历史还没载入的会话
pub(super) fn not_loaded_error(session: &SessionId) -> Error {
    Error::business(AdapterError {
        code: ErrorCode::Protocol,
        message: "session history is not loaded yet".to_owned(),
        retryable: true,
        session: Some(session.clone()),
        turn: None,
    })
}

pub(super) fn unknown_session(session: &SessionId) -> Error {
    Error::business(AdapterError {
        code: ErrorCode::Protocol,
        message: format!("unknown session `{session}`"),
        retryable: false,
        session: Some(session.clone()),
        turn: None,
    })
}

pub(super) fn acp_error(error: &AcpError) -> AdapterError {
    let (code, message) = match error.rpc_parts() {
        Some((-32000, message, _)) => (ErrorCode::Auth, message.to_owned()),
        Some((-32800, message, _)) => (ErrorCode::Cancelled, message.to_owned()),
        Some((-32002, message, _)) => (ErrorCode::Internal, message.to_owned()),
        Some((_, message, _)) => (classify(message), message.to_owned()),
        None => (ErrorCode::Internal, error.to_string()),
    };
    AdapterError {
        code,
        message,
        retryable: false,
        session: None,
        turn: None,
    }
}

fn classify(message: &str) -> ErrorCode {
    let lower = message.to_ascii_lowercase();
    if lower.contains("rate") || lower.contains("quota") || lower.contains("429") {
        ErrorCode::RateLimit
    } else if lower.contains("context") || lower.contains("token limit") {
        ErrorCode::ContextOverflow
    } else {
        ErrorCode::Internal
    }
}

fn spawn_shell_reader(tx: Sender<Msg>) {
    thread::spawn(move || {
        let stdin = io::stdin();
        for line in stdin.lock().lines() {
            let Ok(line) = line else {
                break;
            };
            if tx.send(Msg::Shell(line)).is_err() {
                return;
            }
        }
        let _ = tx.send(Msg::ShellClosed);
    });
}
