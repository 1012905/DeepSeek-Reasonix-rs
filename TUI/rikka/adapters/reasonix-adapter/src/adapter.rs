use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

use crate::blobs::{BlobStore, PutError};
use crate::config::Config;
use crate::error::{AdapterError, ErrorCode};
use crate::host::{Endpoint, Host};
use crate::link;
use crate::protocol::{
    AdapterEvent, AdapterInfo, BlobGetParams, BlobGetResult, BlobPutParams, BlobPutResult,
    CapabilitySet, EffortSetParams, EventNotification, FlowPauseParams, FlowResumeParams,
    GoalClearParams, GoalPauseParams, GoalResumeParams, GoalSetParams, InitializeParams,
    InitializeResult, Limits, ManageSupportParams, Message, ModelSetParams, ModelsListParams,
    PermissionSetParams, PromptParams, ProtocolVersion, ProviderProbeParams, ProviderRemoveParams,
    ProviderSaveParams, ProviderSaveResult, ProviderSpec, ProvidersListParams, ProvidersListResult,
    RequestId, SessionAttachParams, SessionCompactParams, SessionCreateParams, SessionForkParams,
    SessionInterruptParams, SessionListParams, SessionListResult, SessionRewindParams,
    UiDismissParams, UiResponseParams, error_code,
};
use crate::reasonix::{Client, EventSink, Runtime, manage};
use serde_json::{Value, json};

/// Studio 运行状态：host 由谁提供。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkMode {
    /// host 是适配器自己 spawn 的。
    Owned,
    /// host 是 Studio GUI 的，通过进程 hook 连上。
    Hooked,
    /// Studio 出现后让位：自己的 host 已停，等待 hook 它的 host。
    Handover,
    /// Studio 退出后接管：等自己的 host 重新起来。
    Takeover,
}

/// supervisor 发给事件循环的信号；耗时扫描都在 supervisor 里做。
#[derive(Debug)]
pub enum LinkSignal {
    /// Owned 模式下检测到 Studio 出现。
    GuiAppeared,
    /// Hooked 模式下检测到 Studio 退出。
    GuiGone,
    /// Hooked 模式下 host 的 listener 已经不可达。GUI 的 helper 进程可能
    /// 还同名残留几秒，不能等它们退完才接管。
    HostLost,
    /// Handover 模式下 hook 成功。
    HookReady(Endpoint),
    /// Handover 超时仍连不上 Studio。
    HandoverFailed(String),
    /// Takeover 模式下重试启动自己的 host。
    Takeover,
}

/// 监督循环的 tick：接管要快，探测间隔不能按秒算。
const SUPERVISOR_TICK: Duration = Duration::from_millis(250);
/// 进程名检查保持一秒一次；host 探活每 tick 都做。
const GUI_TICK: Duration = Duration::from_secs(1);
/// Handover 下重试 hook 的间隔。
const HOOK_RETRY: Duration = Duration::from_secs(2);
/// 让位超过这个时间还没连上 Studio，就报一次错。
const HANDOVER_REPORT_AFTER: Duration = Duration::from_secs(30);
/// Takeover 下启动 host 失败后的重试间隔；成功启动后的完成轮询按 tick 走。
const TAKEOVER_RETRY: Duration = Duration::from_secs(3);
/// host 探活连续失败几次才算真的关了。
const HOST_PROBE_MISSES: u32 = 2;
/// 启动时 Studio 已在运行，等它的 host 握手完成的上限。TUI 的适配器握手
/// 超时是 10 秒，扫描本身也要时间，这里只留给重试。
const STARTUP_HOOK_WAIT: Duration = Duration::from_secs(5);

pub fn adapter_info() -> AdapterInfo {
    AdapterInfo {
        id: "reasonix".into(),
        name: "Reasonix Adapter".into(),
        version: env!("CARGO_PKG_VERSION").into(),
    }
}

pub const ADAPTER_LIMITS: Limits = Limits {
    max_inflight_events_per_session: 64,
    max_blob_bytes: 16 * 1024 * 1024,
};

/// 目标正文上限：宿主不设限，协议要求适配器先判
const MAX_GOAL_OBJECTIVE: usize = 4_000;
/// `blob.get` 单块上限：与前端的分块大小一致
const BLOB_CHUNK_BYTES: u32 = 256 * 1024;

/// 适配器实际实现的能力，必须与 [`Adapter`] 的分发面和宿主能力一致。
/// 宿主没有 rename/delete、agent 目录、命令与文件补全、下行图片与 diff，
/// 因此这些能力不声明，对应方法一律以 `-32011` 拒绝；上行附件走
/// `POST /attachments`，归 `prompt.attachments` 管
pub fn capabilities() -> CapabilitySet {
    CapabilitySet::new()
        .with("chat.stream")
        .with("chat.reasoning")
        .with("chat.tools")
        .with("prompt.send")
        .with("prompt.attachments")
        .with("prompt.delivery")
        .with("interaction.approvals")
        .with("interaction.permission")
        .with("interaction.questions")
        .with("interaction.plan_review")
        .with("interaction.suspend")
        .with("models.list")
        .with("models.switch")
        .with("models.effort")
        // 供应商管理：读 /providers、写 providerEdit 路由；模型元数据随供应商
        // 一起保存，所以不单独声明 models.edit / model.save
        .with("providers.list")
        .with("providers.edit")
        .with("providers.probe")
        .with("sessions.list")
        .with("sessions.create")
        .with("sessions.interrupt")
        .with("sessions.interrupt_keep_queue")
        .with("sessions.compact")
        .with("sessions.replay")
        .with("sessions.fork")
        .with("sessions.rewind")
        .with("sessions.park")
        .with("sessions.switch_running")
        .with("tasks.todos")
        .with("tasks.subagents")
        .with("status.fields")
        // 目标：宿主有 goal / goalStatus / goalRuntime 与 set/pause/resume；
        // 预算只来自宿主启动配置，不能按目标设，所以不声明 goal.budget
        .with("goal.state")
        .with("goal.control")
        .with("status.usage")
        .with("events.timestamp")
}

pub struct Request {
    pub id: RequestId,
    pub method: String,
    pub params: Value,
}

pub struct Adapter {
    config: Config,
    host: Option<Host>,
    runtime: Option<Runtime>,
    /// 上行附件字节：`blob.put` 收齐后 `prompt` 从这里取
    blobs: BlobStore,
    initialized: bool,
    shutdown: bool,
    exit_code: i32,
    event_tx: EventSink,
    link_tx: mpsc::Sender<LinkSignal>,
    link_mode: Arc<Mutex<LinkMode>>,
    supervisor: Option<JoinHandle<()>>,
    /// Hooked 模式下交给 supervisor 的探活客户端；切模式时清空。
    probe: Arc<Mutex<Option<Client>>>,
    /// host 已经明确丢失（listener 关了），接管不再被同名 GUI helper 挡住。
    host_lost: bool,
    /// 丢失时刻：接管成功后打一条总耗时日志，便于对照 TUI 的卡顿感。
    host_lost_at: Option<Instant>,
    /// 启动 host 失败后的冷却时间，避免每个 tick 都重试。
    takeover_retry_at: Instant,
    /// 后台启动自己的 host：握手可能等到 60 秒，不能卡住 stdio 事件循环。
    takeover: Option<JoinHandle<Result<Host, String>>>,
    takeover_reported: bool,
    /// 当前挂起 id 与文案；让位/接管期间前端显示加载圈
    suspend: Option<String>,
    suspend_text: String,
    next_suspend: u64,
    /// 最近一次 `providers.list` 的可见值。保存时拿它与草稿算差异，避免把
    /// 用户在表单打开后宿主自己发生的改动当成用户修改回写。
    providers_seen: Option<Vec<ProviderSpec>>,
}

impl Adapter {
    /// 返回适配器与 supervisor 信号接收端；初始化成功后信号才会产生。
    pub fn new(config: Config, event_tx: EventSink) -> (Self, mpsc::Receiver<LinkSignal>) {
        let (link_tx, link_rx) = mpsc::channel(4);
        (
            Self {
                config,
                host: None,
                runtime: None,
                blobs: BlobStore::new(ADAPTER_LIMITS.max_blob_bytes),
                initialized: false,
                shutdown: false,
                exit_code: 0,
                event_tx,
                link_tx,
                link_mode: Arc::new(Mutex::new(LinkMode::Owned)),
                supervisor: None,
                probe: Arc::new(Mutex::new(None)),
                host_lost: false,
                host_lost_at: None,
                takeover_retry_at: Instant::now(),
                takeover: None,
                takeover_reported: false,
                suspend: None,
                suspend_text: String::new(),
                next_suspend: 0,
                providers_seen: None,
            },
            link_rx,
        )
    }

    pub fn config(&self) -> &Config {
        &self.config
    }

    pub fn should_shutdown(&self) -> bool {
        self.shutdown
    }

    pub fn exit_code(&self) -> i32 {
        self.exit_code
    }

    pub async fn handle_request(&mut self, request: Request) -> Message {
        if self.shutdown {
            return Message::error(
                Some(request.id),
                error_code::INVALID_REQUEST,
                "adapter is shutting down",
                None,
            );
        }
        match request.method.as_str() {
            "initialize" => self.initialize(request).await,
            "shutdown" => self.shutdown_request(request).await,
            "session.list" => self.session_list(request).await,
            "session.create" => self.session_create(request).await,
            "session.attach" => self.session_attach(request).await,
            "prompt" => self.prompt(request).await,
            "session.interrupt" => self.interrupt(request).await,
            "session.compact" => self.compact(request).await,
            "session.rewind" => self.rewind(request).await,
            "session.fork" => self.fork(request).await,
            "models.list" => self.models_list(request).await,
            "manage.support" => self.manage_support(request).await,
            "providers.list" => self.providers_list(request).await,
            "provider.save" => self.provider_save(request).await,
            "provider.remove" => self.provider_remove(request).await,
            "provider.probe" => self.provider_probe(request).await,
            "model.save" => self.unavailable(request, "models.edit").await,
            "model.set" => self.model_set(request).await,
            "effort.set" => self.effort_set(request).await,
            "permission.set" => self.permission_set(request).await,
            "goal.set" => self.goal_set(request).await,
            "goal.pause" => self.goal_pause(request).await,
            "goal.resume" => self.goal_resume(request).await,
            "goal.clear" => self.goal_clear(request).await,
            "ui.response" => self.respond_request(request).await,
            "ui.dismiss" => self.dismiss_request(request).await,
            "flow.pause" => self.flow_pause(request).await,
            "flow.resume" => self.flow_resume(request).await,
            "session.rename" => self.unavailable(request, "sessions.title").await,
            "session.delete" => self.unavailable(request, "sessions.delete").await,
            "agents.list" => self.unavailable(request, "agents.list").await,
            "agent.set" => self.unavailable(request, "agents.switch").await,
            "commands.list" => self.unavailable(request, "commands.list").await,
            "command.invoke" => self.unavailable(request, "commands.invoke").await,
            "files.complete" => self.unavailable(request, "files.complete").await,
            "blob.get" => self.blob_get(request).await,
            "blob.put" => self.blob_put(request).await,
            _ => Message::error(
                Some(request.id),
                error_code::METHOD_NOT_FOUND,
                format!("unknown method `{}`", request.method),
                None,
            ),
        }
    }

    async fn initialize(&mut self, request: Request) -> Message {
        if self.initialized {
            return Message::error(
                Some(request.id),
                error_code::INVALID_REQUEST,
                "adapter is already initialized",
                None,
            );
        }
        let params: InitializeParams = match serde_json::from_value(request.params.clone()) {
            Ok(params) => params,
            Err(error) => {
                return Message::error(
                    Some(request.id),
                    error_code::INVALID_PARAMS,
                    format!("invalid initialize params: {error}"),
                    None,
                );
            }
        };
        if !params.protocol.is_compatible_with(ProtocolVersion::CURRENT) {
            self.shutdown = true;
            self.exit_code = 1;
            return Message::error(
                Some(request.id),
                error_code::INCOMPATIBLE_VERSION,
                format!(
                    "incompatible protocol: peer {:?}, local {:?}",
                    params.protocol,
                    ProtocolVersion::CURRENT
                ),
                Some(json!({ "peer": params.protocol, "local": ProtocolVersion::CURRENT })),
            );
        }

        let (host, runtime, mode) = match self.connect_at_startup().await {
            Ok(link) => link,
            Err(error) => {
                return business_error(
                    request.id,
                    AdapterError::new(ErrorCode::Internal, error, false),
                );
            }
        };
        let probe_client = runtime.client().clone();
        self.host = host;
        self.runtime = Some(runtime);
        self.providers_seen = None;
        set_mode(&self.link_mode, mode);
        if mode == LinkMode::Hooked {
            self.set_probe(probe_client);
        }
        self.initialized = true;
        if self.gui_link_enabled() {
            self.supervisor = Some(spawn_supervisor(
                Arc::clone(&self.link_mode),
                self.link_tx.clone(),
                Arc::clone(&self.probe),
            ));
        }
        let result = initialize_result(&params);
        self.blobs.set_max_blob_bytes(result.limits.max_blob_bytes);
        Message::response(
            request.id,
            serde_json::to_value(result).expect("initialize result is serializable"),
        )
    }

    /// 只有默认数据目录才跟 GUI 共用连接：显式 `--host-home` 是另一份数据，
    /// 让位过去只会把 TUI 的会话换成 GUI 的。
    fn gui_link_enabled(&self) -> bool {
        !self.config.no_gui_hook && self.config.host_home.is_none()
    }

    fn set_probe(&self, client: Client) {
        *self.probe.lock().unwrap_or_else(|error| error.into_inner()) = Some(client);
    }

    fn clear_probe(&self) {
        *self.probe.lock().unwrap_or_else(|error| error.into_inner()) = None;
    }

    /// 启动时的连接来源：Studio 在运行就 hook 它，否则自己 spawn host。
    async fn connect_at_startup(&self) -> Result<(Option<Host>, Runtime, LinkMode), String> {
        if self.gui_link_enabled() && link::gui_present() {
            let endpoint = wait_for_gui_host(STARTUP_HOOK_WAIT)
                .await
                .map_err(|error| {
                    format!("Studio is running but its host could not be reached: {error}")
                })?;
            let runtime = Runtime::connect(endpoint, self.event_tx.clone())
                .await
                .map_err(|error| format!("connect to the Studio host: {error}"))?;
            return Ok((None, runtime, LinkMode::Hooked));
        }
        let host = Host::start(&self.config).await?;
        let runtime = Runtime::connect(host.endpoint(), self.event_tx.clone())
            .await
            .map_err(|error| format!("connect to the spawned host: {error}"))?;
        Ok((Some(host), runtime, LinkMode::Owned))
    }

    /// 处理 supervisor 发现的 Studio 启停；切换连接时不重建会话投影。
    pub async fn handle_link_signal(&mut self, signal: LinkSignal) {
        match signal {
            LinkSignal::GuiAppeared => {
                tracing::info!("Studio appeared; yielding the host");
                self.abort_takeover();
                self.host_lost = false;
                self.host_lost_at = None;
                self.clear_probe();
                if let Some(mut host) = self.host.take() {
                    if let Some(runtime) = self.runtime.as_mut() {
                        runtime.detach_host().await;
                    }
                    tokio::spawn(async move { host.shutdown().await });
                }
                self.emit_global(AdapterEvent::Notice {
                    session: None,
                    code: "host.handover".into(),
                    params: BTreeMap::new(),
                });
                self.suspend_frontend("Reasonix Studio 已启动，正在切换连接…");
            }
            LinkSignal::GuiGone | LinkSignal::HostLost => {
                self.host_gone().await;
            }
            LinkSignal::HookReady(endpoint) => {
                let Some(runtime) = self.runtime.as_mut() else {
                    return;
                };
                let result = runtime.rebind(endpoint).await;
                let client = runtime.client().clone();
                match result {
                    Ok(()) => {
                        self.host_lost = false;
                        self.host_lost_at = None;
                        self.providers_seen = None;
                        self.set_probe(client);
                        self.takeover_reported = false;
                        self.emit_global(AdapterEvent::Notice {
                            session: None,
                            code: "host.attached".into(),
                            params: BTreeMap::new(),
                        });
                        self.resume_frontend();
                    }
                    Err(error) => {
                        set_mode(&self.link_mode, LinkMode::Handover);
                        self.clear_probe();
                        self.update_suspend("连接 Reasonix Studio 失败，正在重试…");
                        self.emit_global(AdapterEvent::Error {
                            error: AdapterError::new(
                                ErrorCode::Internal,
                                format!("attaching to the Studio host failed: {error}"),
                                true,
                            ),
                        });
                    }
                }
            }
            LinkSignal::HandoverFailed(message) => {
                self.update_suspend("正在等待 Reasonix Studio…");
                self.emit_global(AdapterEvent::Error {
                    error: AdapterError::new(
                        ErrorCode::Internal,
                        format!("Studio did not come up; waiting for it: {message}"),
                        true,
                    ),
                });
            }
            LinkSignal::Takeover => self.take_over().await,
        }
    }

    /// Studio 退出（或它的 host listener 先关）：立刻停旧订阅、起新 host，
    /// 不等同名 GUI helper 进程退完，也不等 supervisor 的下一个 3 秒重试。
    async fn host_gone(&mut self) {
        if self.host_lost || self.host.is_some() {
            return;
        }
        tracing::info!("Studio host lost; taking the host over");
        self.host_lost = true;
        self.host_lost_at = Some(Instant::now());
        self.takeover_retry_at = Instant::now();
        self.clear_probe();
        set_mode(&self.link_mode, LinkMode::Takeover);
        if let Some(runtime) = self.runtime.as_mut() {
            runtime.detach_host().await;
        }
        self.suspend_frontend("Reasonix Studio 已退出，正在切换内核…");
        self.take_over().await;
    }

    /// Studio 退出后接管：后台 spawn 自己的 host，就绪后再换连接。
    async fn take_over(&mut self) {
        if self.host.is_some() {
            return;
        }
        if !self.host_lost && link::gui_present() {
            // Studio 又出现了：回到让位流程，不制造第二个 host
            self.abort_takeover();
            set_mode(&self.link_mode, LinkMode::Handover);
            self.update_suspend("Reasonix Studio 已启动，正在切换连接…");
            return;
        }
        if Instant::now() < self.takeover_retry_at {
            return;
        }
        self.update_suspend("Reasonix Studio 已退出，正在切换内核…");
        let Some(task) = self.takeover.take() else {
            let config = self.config.clone();
            self.takeover = Some(tokio::spawn(async move { Host::start(&config).await }));
            return;
        };
        if !task.is_finished() {
            self.takeover = Some(task);
            return;
        }
        let host = match task.await {
            Ok(Ok(host)) => host,
            Ok(Err(error)) => {
                self.report_takeover_failure(error);
                self.takeover_retry_at = Instant::now() + TAKEOVER_RETRY;
                return;
            }
            Err(error) => {
                self.report_takeover_failure(format!("host start task failed: {error}"));
                self.takeover_retry_at = Instant::now() + TAKEOVER_RETRY;
                return;
            }
        };
        let rebind = match self.runtime.as_mut() {
            Some(runtime) => runtime.rebind(host.endpoint()).await,
            None => {
                self.report_takeover_failure("runtime is not connected".to_owned());
                self.takeover_retry_at = Instant::now() + TAKEOVER_RETRY;
                return;
            }
        };
        match rebind {
            Ok(()) => {
                self.host = Some(host);
                self.host_lost = false;
                self.providers_seen = None;
                if let Some(lost_at) = self.host_lost_at.take() {
                    tracing::info!(
                        elapsed_ms = lost_at.elapsed().as_millis(),
                        "Studio host takeover ready"
                    );
                }
                self.clear_probe();
                self.takeover_reported = false;
                set_mode(&self.link_mode, LinkMode::Owned);
                self.emit_global(AdapterEvent::Notice {
                    session: None,
                    code: "host.takeover".into(),
                    params: BTreeMap::new(),
                });
                self.resume_frontend();
            }
            Err(error) => {
                self.report_takeover_failure(format!("{error}"));
                self.takeover_retry_at = Instant::now() + TAKEOVER_RETRY;
                // 新 host 已经 boot 完但接不上；别把它留在后台占着 home
                tokio::spawn(async move {
                    let mut host = host;
                    host.shutdown().await;
                });
            }
        }
    }

    fn abort_takeover(&mut self) {
        if let Some(task) = self.takeover.take() {
            task.abort();
        }
    }

    fn report_takeover_failure(&mut self, message: String) {
        if self.takeover_reported {
            return;
        }
        self.takeover_reported = true;
        self.update_suspend("接管会话失败，正在重试…");
        self.emit_global(AdapterEvent::Error {
            error: AdapterError::new(
                ErrorCode::Internal,
                format!("taking the Studio host over failed: {message}"),
                true,
            ),
        });
    }

    /// 让前端进入挂起；已有挂起时只更新文案，不换 id
    fn suspend_frontend(&mut self, text: &str) {
        if self.suspend.is_none() {
            self.next_suspend = self.next_suspend.saturating_add(1);
            let id = format!("handover-{}", self.next_suspend);
            self.suspend = Some(id.clone());
            self.suspend_text = text.to_owned();
            self.emit_global(AdapterEvent::Suspend {
                id,
                title: Some("Reasonix Studio".to_owned()),
                text: text.to_owned(),
            });
            return;
        }
        self.update_suspend(text);
    }

    /// 更新挂起文案；同一句话不重复发，避免重试轮询反复重置前端加载圈
    fn update_suspend(&mut self, text: &str) {
        if self.suspend_text == text {
            return;
        }
        let Some(id) = self.suspend.clone() else {
            return;
        };
        self.suspend_text = text.to_owned();
        self.emit_global(AdapterEvent::Suspend {
            id,
            title: Some("Reasonix Studio".to_owned()),
            text: text.to_owned(),
        });
    }

    fn resume_frontend(&mut self) {
        let Some(id) = self.suspend.take() else {
            return;
        };
        self.suspend_text.clear();
        self.emit_global(AdapterEvent::Resume { id });
    }

    fn emit_global(&self, event: AdapterEvent) {
        self.event_tx.emit(EventNotification::global(event));
    }

    async fn session_list(&mut self, request: Request) -> Message {
        let Some(runtime) = &self.runtime else {
            return not_initialized(request.id);
        };
        let _: SessionListParams = match serde_json::from_value(request.params.clone()) {
            Ok(params) => params,
            Err(error) => return invalid_params(request.id, error),
        };
        match runtime.list_sessions().await {
            Ok(sessions) => Message::response(
                request.id,
                serde_json::to_value(SessionListResult { sessions })
                    .expect("session list is serializable"),
            ),
            Err(error) => business_error(request.id, error.adapter_error()),
        }
    }

    async fn session_create(&mut self, request: Request) -> Message {
        let Some(runtime) = &self.runtime else {
            return not_initialized(request.id);
        };
        let params: SessionCreateParams = match serde_json::from_value(request.params.clone()) {
            Ok(params) => params,
            Err(error) => return invalid_params(request.id, error),
        };
        match runtime.create_session(&params).await {
            Ok(result) => Message::response(
                request.id,
                serde_json::to_value(result).expect("session create result is serializable"),
            ),
            Err(error) => business_error(request.id, error.adapter_error()),
        }
    }

    async fn session_attach(&mut self, request: Request) -> Message {
        let Some(runtime) = &self.runtime else {
            return not_initialized(request.id);
        };
        let params: SessionAttachParams = match serde_json::from_value(request.params.clone()) {
            Ok(params) => params,
            Err(error) => return invalid_params(request.id, error),
        };
        match runtime.attach(&params).await {
            Ok(result) => Message::response(
                request.id,
                serde_json::to_value(result).expect("attach history is serializable"),
            ),
            Err(error) => business_error(request.id, error.adapter_error()),
        }
    }

    async fn prompt(&mut self, request: Request) -> Message {
        let Some(runtime) = &self.runtime else {
            return not_initialized(request.id);
        };
        let params: PromptParams = match serde_json::from_value(request.params.clone()) {
            Ok(params) => params,
            Err(error) => return invalid_params(request.id, error),
        };
        match runtime.prompt(&params, &self.blobs).await {
            Ok(result) => Message::response(
                request.id,
                serde_json::to_value(result).expect("prompt result is serializable"),
            ),
            Err(error) => business_error(request.id, error.adapter_error()),
        }
    }

    /// 收一块上行附件；`session` 必须是已附着的会话
    async fn blob_put(&mut self, request: Request) -> Message {
        let Some(runtime) = &self.runtime else {
            return not_initialized(request.id);
        };
        let params: BlobPutParams = match serde_json::from_value(request.params.clone()) {
            Ok(params) => params,
            Err(error) => return invalid_params(request.id, error),
        };
        if !runtime.has_session(&params.session) {
            return invalid_parameter(
                request.id,
                format!("unknown session `{}`", params.session.as_str()),
            );
        }
        match self.blobs.put(&params) {
            Ok(next) => Message::response(
                request.id,
                serde_json::to_value(BlobPutResult { next_offset: next })
                    .expect("blob put result is serializable"),
            ),
            Err(PutError::Invalid(message)) => invalid_parameter(request.id, message),
            Err(PutError::Rejected(message)) => business_error(
                request.id,
                AdapterError::new(ErrorCode::Protocol, message, false).in_session(&params.session),
            ),
        }
    }

    /// 回放附件缩略图时按块取已收齐的字节
    async fn blob_get(&mut self, request: Request) -> Message {
        let Some(runtime) = &self.runtime else {
            return not_initialized(request.id);
        };
        let params: BlobGetParams = match serde_json::from_value(request.params.clone()) {
            Ok(params) => params,
            Err(error) => return invalid_params(request.id, error),
        };
        if !runtime.has_session(&params.session) {
            return invalid_parameter(
                request.id,
                format!("unknown session `{}`", params.session.as_str()),
            );
        }
        let max_bytes = params.max_bytes.min(BLOB_CHUNK_BYTES) as usize;
        let Some((bytes, next)) = self.blobs.chunk(&params.blob, params.offset, max_bytes) else {
            return business_error(
                request.id,
                AdapterError::new(
                    ErrorCode::Protocol,
                    format!("unknown blob `{}`", params.blob),
                    false,
                )
                .in_session(&params.session),
            );
        };
        let result = BlobGetResult {
            bytes_b64: STANDARD.encode(bytes),
            next_offset: next,
        };
        Message::response(
            request.id,
            serde_json::to_value(result).expect("blob get result is serializable"),
        )
    }

    async fn interrupt(&mut self, request: Request) -> Message {
        let Some(runtime) = &self.runtime else {
            return not_initialized(request.id);
        };
        let params: SessionInterruptParams = match serde_json::from_value(request.params.clone()) {
            Ok(params) => params,
            Err(error) => return invalid_params(request.id, error),
        };
        match runtime.interrupt(&params).await {
            Ok(()) => Message::response(request.id, Value::Null),
            Err(error) => business_error(request.id, error.adapter_error()),
        }
    }

    async fn compact(&mut self, request: Request) -> Message {
        let Some(runtime) = &self.runtime else {
            return not_initialized(request.id);
        };
        let params: SessionCompactParams = match serde_json::from_value(request.params.clone()) {
            Ok(params) => params,
            Err(error) => return invalid_params(request.id, error),
        };
        match runtime.compact(&params).await {
            Ok(()) => Message::response(request.id, Value::Null),
            Err(error) => business_error(request.id, error.adapter_error()),
        }
    }

    async fn rewind(&mut self, request: Request) -> Message {
        let Some(runtime) = &self.runtime else {
            return not_initialized(request.id);
        };
        let params: SessionRewindParams = match serde_json::from_value(request.params.clone()) {
            Ok(params) => params,
            Err(error) => return invalid_params(request.id, error),
        };
        match runtime.rewind(&params).await {
            Ok(()) => Message::response(request.id, Value::Null),
            Err(error) => business_error(request.id, error.adapter_error()),
        }
    }

    async fn fork(&mut self, request: Request) -> Message {
        let Some(runtime) = &self.runtime else {
            return not_initialized(request.id);
        };
        let params: SessionForkParams = match serde_json::from_value(request.params.clone()) {
            Ok(params) => params,
            Err(error) => return invalid_params(request.id, error),
        };
        match runtime.fork(&params).await {
            Ok(result) => Message::response(
                request.id,
                serde_json::to_value(result).expect("session fork result is serializable"),
            ),
            Err(error) => business_error(request.id, error.adapter_error()),
        }
    }

    async fn models_list(&mut self, request: Request) -> Message {
        let Some(runtime) = &self.runtime else {
            return not_initialized(request.id);
        };
        let _: ModelsListParams = match serde_json::from_value(request.params.clone()) {
            Ok(params) => params,
            Err(error) => return invalid_params(request.id, error),
        };
        match runtime.list_models().await {
            Ok(result) => Message::response(
                request.id,
                serde_json::to_value(result).expect("model list is serializable"),
            ),
            Err(error) => business_error(request.id, error.adapter_error()),
        }
    }

    async fn manage_support(&mut self, request: Request) -> Message {
        let Some(runtime) = &self.runtime else {
            return not_initialized(request.id);
        };
        let _: ManageSupportParams = match serde_json::from_value(request.params.clone()) {
            Ok(params) => params,
            Err(error) => return invalid_params(request.id, error),
        };
        let protocols = match runtime.client().provider_protocols().await {
            Ok(protocols) => protocols,
            Err(error) => return business_error(request.id, error.adapter_error()),
        };
        Message::response(
            request.id,
            serde_json::to_value(manage::support(protocols))
                .expect("manage support is serializable"),
        )
    }

    async fn providers_list(&mut self, request: Request) -> Message {
        let Some(runtime) = &self.runtime else {
            return not_initialized(request.id);
        };
        let _: ProvidersListParams = match serde_json::from_value(request.params.clone()) {
            Ok(params) => params,
            Err(error) => return invalid_params(request.id, error),
        };
        let entries = match runtime.client().providers().await {
            Ok(entries) => entries,
            Err(error) => return business_error(request.id, error.adapter_error()),
        };
        let providers: Vec<ProviderSpec> = entries.iter().map(manage::map_provider).collect();
        self.providers_seen = Some(providers.clone());
        let result = ProvidersListResult { providers };
        Message::response(
            request.id,
            serde_json::to_value(result).expect("provider list is serializable"),
        )
    }

    async fn provider_save(&mut self, request: Request) -> Message {
        let Some(runtime) = &self.runtime else {
            return not_initialized(request.id);
        };
        let params: ProviderSaveParams = match serde_json::from_value(request.params.clone()) {
            Ok(params) => params,
            Err(error) => return invalid_params(request.id, error),
        };
        let client = runtime.client();
        let entries = match client.providers().await {
            Ok(entries) => entries,
            Err(error) => return business_error(request.id, error.adapter_error()),
        };
        let id = params.provider.id.trim();
        let base = manage::find(&entries, id);
        // 用最后一次列表（表单打开时）的可见值算差异；没有缓存才退回当前基底的映射
        let previous = self
            .providers_seen
            .as_ref()
            .and_then(|seen| seen.iter().find(|spec| spec.id == id))
            .cloned();
        let label_changed = manage::label_changed(base, previous.as_ref(), &params.provider);
        let body = match base {
            Some(base) => manage::merge_body(
                base,
                &previous.unwrap_or_else(|| manage::map_provider(base)),
                &params.provider,
                params.api_key.as_deref(),
            ),
            None => manage::create_body(&params.provider, params.api_key.as_deref()),
        };
        let saved = if base.is_some() {
            client.edit_provider(&body).await
        } else {
            client.create_provider(&body).await
        };
        if let Err(error) = saved {
            return business_error(request.id, error.adapter_error());
        }
        if base.is_none() && !id.is_empty() {
            // 新建路由不收逐模型声明；表单里改过就补一次 entry 级 edit
            if let Ok(created) = client.providers().await
                && let Some(created) = manage::find(&created, id)
            {
                let previous = manage::map_provider(created);
                if manage::needs_model_edit(&previous, &params.provider) {
                    let body = manage::merge_body(created, &previous, &params.provider, None);
                    if let Err(error) = client.edit_provider(&body).await {
                        return business_error(request.id, error.adapter_error());
                    }
                }
            }
        }
        if !id.is_empty() && label_changed {
            // 显示名单独一条路由，且按 entry 名成组；空串表示清掉
            if let Err(error) = client
                .rename_provider(&[id.to_owned()], params.provider.label.trim())
                .await
            {
                return business_error(request.id, error.adapter_error());
            }
        }
        let (provider, refreshed) = match client.providers().await {
            Ok(entries) => {
                let providers: Vec<ProviderSpec> =
                    entries.iter().map(manage::map_provider).collect();
                let provider = providers
                    .iter()
                    .find(|spec| spec.id == id)
                    .cloned()
                    .unwrap_or_else(|| saved_fallback(&params));
                (provider, Some(providers))
            }
            Err(_) => (saved_fallback(&params), None),
        };
        self.providers_seen = refreshed;
        Message::response(
            request.id,
            serde_json::to_value(ProviderSaveResult { provider })
                .expect("provider save result is serializable"),
        )
    }

    async fn provider_remove(&mut self, request: Request) -> Message {
        let Some(runtime) = &self.runtime else {
            return not_initialized(request.id);
        };
        let params: ProviderRemoveParams = match serde_json::from_value(request.params.clone()) {
            Ok(params) => params,
            Err(error) => return invalid_params(request.id, error),
        };
        match runtime.client().remove_provider(&params.id).await {
            Ok(()) => {
                if let Some(seen) = &mut self.providers_seen {
                    seen.retain(|spec| spec.id != params.id);
                }
                Message::response(request.id, Value::Null)
            }
            Err(error) => business_error(request.id, error.adapter_error()),
        }
    }

    async fn provider_probe(&mut self, request: Request) -> Message {
        let Some(runtime) = &self.runtime else {
            return not_initialized(request.id);
        };
        let params: ProviderProbeParams = match serde_json::from_value(request.params.clone()) {
            Ok(params) => params,
            Err(error) => return invalid_params(request.id, error),
        };
        let body = manage::probe_body(&params);
        match runtime.client().probe_provider(&body).await {
            Ok(got) => Message::response(
                request.id,
                serde_json::to_value(manage::map_probe(&params, &got))
                    .expect("provider probe is serializable"),
            ),
            Err(error) => business_error(request.id, error.adapter_error()),
        }
    }

    async fn model_set(&mut self, request: Request) -> Message {
        let Some(runtime) = &self.runtime else {
            return not_initialized(request.id);
        };
        let params: ModelSetParams = match serde_json::from_value(request.params.clone()) {
            Ok(params) => params,
            Err(error) => return invalid_params(request.id, error),
        };
        match runtime.set_model(&params).await {
            Ok(()) => Message::response(request.id, Value::Null),
            Err(error) => business_error(request.id, error.adapter_error()),
        }
    }

    async fn effort_set(&mut self, request: Request) -> Message {
        let Some(runtime) = &self.runtime else {
            return not_initialized(request.id);
        };
        let params: EffortSetParams = match serde_json::from_value(request.params.clone()) {
            Ok(params) => params,
            Err(error) => return invalid_params(request.id, error),
        };
        match runtime.set_effort(&params).await {
            Ok(()) => Message::response(request.id, Value::Null),
            Err(error) => business_error(request.id, error.adapter_error()),
        }
    }

    async fn permission_set(&mut self, request: Request) -> Message {
        let Some(runtime) = &self.runtime else {
            return not_initialized(request.id);
        };
        let params: PermissionSetParams = match serde_json::from_value(request.params.clone()) {
            Ok(params) => params,
            Err(error) => return invalid_params(request.id, error),
        };
        match runtime.set_permission(&params).await {
            Ok(()) => Message::response(request.id, Value::Null),
            Err(error) => business_error(request.id, error.adapter_error()),
        }
    }

    async fn goal_set(&mut self, request: Request) -> Message {
        let Some(runtime) = &self.runtime else {
            return not_initialized(request.id);
        };
        let params: GoalSetParams = match serde_json::from_value(request.params.clone()) {
            Ok(params) => params,
            Err(error) => return invalid_params(request.id, error),
        };
        // 预算是宿主启动配置，按目标设不了：带了就明说，别静默丢掉
        if params.token_budget.is_some() {
            return business_error(
                request.id,
                AdapterError::new(
                    ErrorCode::Protocol,
                    "reasonix goals use the host's configured budget, not a per-goal token budget",
                    false,
                )
                .in_session(&params.session),
            );
        }
        let objective = goal_objective(&params.objective);
        if objective.is_empty() {
            return invalid_parameter(request.id, "objective must not be empty");
        }
        if objective.chars().count() > MAX_GOAL_OBJECTIVE {
            return invalid_parameter(
                request.id,
                format!("objective must be at most {MAX_GOAL_OBJECTIVE} characters"),
            );
        }
        match runtime.set_goal(&params.session, objective).await {
            Ok(()) => Message::response(request.id, Value::Null),
            Err(error) => business_error(request.id, error.adapter_error()),
        }
    }

    async fn goal_pause(&mut self, request: Request) -> Message {
        let Some(runtime) = &self.runtime else {
            return not_initialized(request.id);
        };
        let params: GoalPauseParams = match serde_json::from_value(request.params.clone()) {
            Ok(params) => params,
            Err(error) => return invalid_params(request.id, error),
        };
        match runtime.pause_goal(&params.session).await {
            Ok(()) => Message::response(request.id, Value::Null),
            Err(error) => business_error(request.id, error.adapter_error()),
        }
    }

    async fn goal_resume(&mut self, request: Request) -> Message {
        let Some(runtime) = &self.runtime else {
            return not_initialized(request.id);
        };
        let params: GoalResumeParams = match serde_json::from_value(request.params.clone()) {
            Ok(params) => params,
            Err(error) => return invalid_params(request.id, error),
        };
        match runtime.resume_goal(&params.session).await {
            Ok(()) => Message::response(request.id, Value::Null),
            Err(error) => business_error(request.id, error.adapter_error()),
        }
    }

    async fn goal_clear(&mut self, request: Request) -> Message {
        let Some(runtime) = &self.runtime else {
            return not_initialized(request.id);
        };
        let params: GoalClearParams = match serde_json::from_value(request.params.clone()) {
            Ok(params) => params,
            Err(error) => return invalid_params(request.id, error),
        };
        match runtime.clear_goal(&params.session).await {
            Ok(()) => Message::response(request.id, Value::Null),
            Err(error) => business_error(request.id, error.adapter_error()),
        }
    }

    async fn respond_request(&mut self, request: Request) -> Message {
        let Some(runtime) = &self.runtime else {
            return not_initialized(request.id);
        };
        let params: UiResponseParams = match serde_json::from_value(request.params.clone()) {
            Ok(params) => params,
            Err(error) => return invalid_params(request.id, error),
        };
        match runtime.respond_request(&params).await {
            Ok(()) => Message::response(request.id, Value::Null),
            Err(error) => business_error(request.id, error.adapter_error()),
        }
    }

    async fn dismiss_request(&mut self, request: Request) -> Message {
        let Some(runtime) = &self.runtime else {
            return not_initialized(request.id);
        };
        let params: UiDismissParams = match serde_json::from_value(request.params.clone()) {
            Ok(params) => params,
            Err(error) => return invalid_params(request.id, error),
        };
        match runtime.dismiss_request(&params).await {
            Ok(()) => Message::response(request.id, Value::Null),
            Err(error) => business_error(request.id, error.adapter_error()),
        }
    }

    async fn flow_pause(&mut self, request: Request) -> Message {
        let Some(runtime) = &self.runtime else {
            return not_initialized(request.id);
        };
        let params: FlowPauseParams = match serde_json::from_value(request.params.clone()) {
            Ok(params) => params,
            Err(error) => return invalid_params(request.id, error),
        };
        runtime.pause_flow(&params.session);
        Message::response(request.id, Value::Null)
    }

    async fn flow_resume(&mut self, request: Request) -> Message {
        let Some(runtime) = &self.runtime else {
            return not_initialized(request.id);
        };
        let params: FlowResumeParams = match serde_json::from_value(request.params.clone()) {
            Ok(params) => params,
            Err(error) => return invalid_params(request.id, error),
        };
        match runtime.resume_flow(&params.session).await {
            Ok(()) => Message::response(request.id, Value::Null),
            Err(error) => business_error(request.id, error.adapter_error()),
        }
    }

    async fn unavailable(&mut self, request: Request, capability: &str) -> Message {
        if !self.initialized {
            return not_initialized(request.id);
        }
        let session = request
            .params
            .get("session")
            .and_then(Value::as_str)
            .filter(|session| !session.is_empty())
            .map(crate::protocol::SessionId::new);
        let mut error = AdapterError::new(
            ErrorCode::Protocol,
            format!("capability `{capability}` is not advertised"),
            false,
        );
        if let Some(session) = session {
            error = error.in_session(&session);
        }
        let response = crate::protocol::ResponseError::capability_unavailable(error);
        Message::Response {
            id: Some(request.id),
            result: None,
            error: Some(response),
        }
    }

    async fn shutdown_request(&mut self, request: Request) -> Message {
        self.abort_takeover();
        if let Some(supervisor) = self.supervisor.take() {
            supervisor.abort();
        }
        if let Some(mut runtime) = self.runtime.take() {
            runtime.shutdown().await;
        }
        if let Some(mut host) = self.host.take() {
            host.shutdown().await;
        }
        self.shutdown = true;
        Message::response(request.id, Value::Null)
    }
}

/// 启动时 Studio 已出现但 host 可能还在握手：轮询等它可连。
/// 单次 hook 要扫内存并逐个探活，必须用剩余预算包住，不能只检查间隔。
async fn wait_for_gui_host(timeout: Duration) -> Result<Endpoint, String> {
    let deadline = Instant::now() + timeout;
    let mut last = "no running Reasonix Studio host found".to_owned();
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(last);
        }
        match tokio::time::timeout(remaining, link::hook()).await {
            Ok(Ok(endpoint)) => return Ok(endpoint),
            Ok(Err(error)) => last = error,
            Err(_) => {
                return Err(format!(
                    "no Studio host became reachable within {} s: {last}",
                    timeout.as_secs()
                ));
            }
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(last);
        }
        tokio::time::sleep(remaining.min(Duration::from_secs(1))).await;
    }
}

fn read_mode(mode: &Arc<Mutex<LinkMode>>) -> LinkMode {
    *mode.lock().unwrap_or_else(|error| error.into_inner())
}

fn set_mode(mode: &Arc<Mutex<LinkMode>>, value: LinkMode) {
    *mode.lock().unwrap_or_else(|error| error.into_inner()) = value;
}

/// 时间点回退；平台时钟不够久时从现在开始。
fn due(interval: Duration) -> Instant {
    Instant::now()
        .checked_sub(interval)
        .unwrap_or_else(Instant::now)
}

/// Studio 启停的监督循环：进程探测与 token 扫描都在这里做，事件循环只处理
/// 已经确认的信号。Hooked 模式下额外用短超时探活 host：GUI 退出时 host 的
/// listener 会先关，Electron helper 还同名残留也没关系。
fn spawn_supervisor(
    mode: Arc<Mutex<LinkMode>>,
    tx: mpsc::Sender<LinkSignal>,
    probe: Arc<Mutex<Option<Client>>>,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        let mut seen = read_mode(&mode);
        let mut handover_since = Instant::now();
        let mut handover_reported = false;
        let mut last_hook = due(HOOK_RETRY);
        let mut last_gui = due(GUI_TICK);
        let mut host_misses = 0u32;
        loop {
            tokio::time::sleep(SUPERVISOR_TICK).await;
            let current = read_mode(&mode);
            if current != seen {
                if current == LinkMode::Handover {
                    handover_since = Instant::now();
                    handover_reported = false;
                    last_hook = due(HOOK_RETRY);
                }
                last_gui = due(GUI_TICK);
                host_misses = 0;
                seen = current;
            }
            match current {
                LinkMode::Owned => {
                    if last_gui.elapsed() < GUI_TICK {
                        continue;
                    }
                    last_gui = Instant::now();
                    // 只认真实的 GUI host：Electron helper 与主进程同名，
                    // 不能让它们把接管中的 host 又赶走
                    if link::host_present() {
                        set_mode(&mode, LinkMode::Handover);
                        if tx.send(LinkSignal::GuiAppeared).await.is_err() {
                            return;
                        }
                    }
                }
                LinkMode::Hooked => {
                    if last_gui.elapsed() >= GUI_TICK {
                        last_gui = Instant::now();
                        if !link::gui_present() {
                            set_mode(&mode, LinkMode::Takeover);
                            if tx.send(LinkSignal::GuiGone).await.is_err() {
                                return;
                            }
                            continue;
                        }
                    }
                    let client = probe
                        .lock()
                        .unwrap_or_else(|error| error.into_inner())
                        .clone();
                    if let Some(client) = client {
                        if client.alive().await {
                            host_misses = 0;
                        } else {
                            host_misses += 1;
                            if host_misses >= HOST_PROBE_MISSES {
                                set_mode(&mode, LinkMode::Takeover);
                                if tx.send(LinkSignal::HostLost).await.is_err() {
                                    return;
                                }
                            }
                        }
                    }
                }
                LinkMode::Handover => {
                    // 等的是 GUI 的 host，不是同名 helper 进程
                    if last_gui.elapsed() >= GUI_TICK {
                        last_gui = Instant::now();
                        if !link::host_present() {
                            set_mode(&mode, LinkMode::Takeover);
                            if tx.send(LinkSignal::HostLost).await.is_err() {
                                return;
                            }
                            continue;
                        }
                    }
                    if last_hook.elapsed() < HOOK_RETRY {
                        continue;
                    }
                    last_hook = Instant::now();
                    match link::hook().await {
                        Ok(endpoint) => {
                            set_mode(&mode, LinkMode::Hooked);
                            if tx.send(LinkSignal::HookReady(endpoint)).await.is_err() {
                                return;
                            }
                        }
                        Err(error) => {
                            if !handover_reported
                                && handover_since.elapsed() >= HANDOVER_REPORT_AFTER
                            {
                                handover_reported = true;
                                if tx.send(LinkSignal::HandoverFailed(error)).await.is_err() {
                                    return;
                                }
                            }
                        }
                    }
                }
                LinkMode::Takeover => {
                    // 成功启动的任务在事件循环里轮询；失败由 take_over 自己冷却
                    if tx.send(LinkSignal::Takeover).await.is_err() {
                        return;
                    }
                }
            }
        }
    })
}

fn initialize_result(params: &InitializeParams) -> InitializeResult {
    InitializeResult {
        protocol: ProtocolVersion::CURRENT,
        adapter: adapter_info(),
        capabilities: capabilities(),
        limits: Limits {
            max_inflight_events_per_session: params
                .limits
                .max_inflight_events_per_session
                .min(ADAPTER_LIMITS.max_inflight_events_per_session),
            max_blob_bytes: params
                .limits
                .max_blob_bytes
                .min(ADAPTER_LIMITS.max_blob_bytes),
        },
    }
}

fn not_initialized(id: RequestId) -> Message {
    business_error(
        id,
        AdapterError::new(ErrorCode::Protocol, "adapter is not initialized", false),
    )
}

/// 保存后宿主列表暂时读不到时，用请求里的内容回填；has_key 只按“这次有没有
/// 新密钥”与请求里的旧值合，绝不让密钥本身回显
fn saved_fallback(params: &ProviderSaveParams) -> crate::protocol::ProviderSpec {
    let mut provider = params.provider.clone();
    provider.id = provider.id.trim().to_owned();
    provider.label = provider.label.trim().to_owned();
    provider.has_key =
        params.api_key.as_deref().is_some_and(|key| !key.is_empty()) || provider.has_key;
    provider
}

fn invalid_params(id: RequestId, error: serde_json::Error) -> Message {
    Message::error(
        Some(id),
        error_code::INVALID_PARAMS,
        format!("invalid params: {error}"),
        None,
    )
}

fn invalid_parameter(id: RequestId, message: impl Into<String>) -> Message {
    Message::error(Some(id), error_code::INVALID_PARAMS, message.into(), None)
}

/// 成对引号是壳的输入习惯，不是目标正文的一部分：只剥整段被同一对引号包住的
fn goal_objective(text: &str) -> &str {
    let text = text.trim();
    for quote in ['"', '\''] {
        let Some(inner) = text
            .strip_prefix(quote)
            .and_then(|rest| rest.strip_suffix(quote))
        else {
            continue;
        };
        // 内部还留着同种引号说明裹的不是整段，比如 `"A" 与 "B"`
        if !inner.contains(quote) {
            return inner.trim();
        }
    }
    text
}

fn business_error(id: RequestId, error: AdapterError) -> Message {
    Message::error(
        Some(id),
        error_code::BUSINESS_ERROR,
        error.message.clone(),
        Some(json!({ "error": error })),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::ClientInfo;

    fn initialize_params(major: u16, client_limit: u32) -> InitializeParams {
        InitializeParams {
            protocol: ProtocolVersion { major, minor: 0 },
            client: ClientInfo {
                name: "test".into(),
                version: "0".into(),
            },
            limits: Limits {
                max_inflight_events_per_session: client_limit,
                max_blob_bytes: 32 * 1024 * 1024,
            },
        }
    }

    #[test]
    fn capabilities_are_the_implemented_surface() {
        let set = capabilities();
        assert!(set.contains("chat.stream"));
        assert!(set.contains("prompt.attachments"));
        assert!(set.contains("prompt.delivery"));
        assert!(set.contains("sessions.replay"));
        assert!(set.contains("sessions.fork"));
        assert!(set.contains("sessions.rewind"));
        assert!(set.contains("sessions.park"));
        assert!(set.contains("sessions.switch_running"));
        assert!(set.contains("status.usage"));
        assert!(set.contains("events.timestamp"));
        assert!(set.contains("interaction.suspend"));
        assert!(set.contains("goal.state"));
        assert!(set.contains("goal.control"));
        assert!(set.contains("providers.list"));
        assert!(set.contains("providers.edit"));
        assert!(set.contains("providers.probe"));
        assert!(!set.contains("models.edit"));
        assert!(!set.contains("goal.budget"));
        assert!(!set.contains("chat.images"));
        assert!(!set.contains("agents.list"));
        assert!(!set.contains("commands.list"));
        assert!(!set.contains("files.complete"));
        assert_eq!(set.len(), 34);
    }

    #[test]
    fn handover_suspend_updates_its_text_and_resumes_once() {
        let (sink, mut events) = EventSink::channel(8);
        let (mut adapter, _signals) = Adapter::new(
            Config {
                host_bin: std::path::PathBuf::from("host.exe"),
                host_home: None,
                no_gui_hook: true,
            },
            sink,
        );
        adapter.suspend_frontend("正在切换连接…");
        let first = events.try_recv().expect("first suspend");
        assert!(matches!(
            first.event,
            AdapterEvent::Suspend { ref id, ref text, .. }
                if id == "handover-1" && text == "正在切换连接…"
        ));
        // 同一句不重复发，避免重试轮询反复重置前端加载圈
        adapter.suspend_frontend("正在切换连接…");
        assert!(events.try_recv().is_err());
        adapter.update_suspend("正在等待…");
        let updated = events.try_recv().expect("updated suspend");
        assert!(matches!(
            updated.event,
            AdapterEvent::Suspend { ref id, ref text, .. }
                if id == "handover-1" && text == "正在等待…"
        ));
        adapter.resume_frontend();
        let resume = events.try_recv().expect("resume");
        assert!(matches!(
            resume.event,
            AdapterEvent::Resume { ref id } if id == "handover-1"
        ));
        adapter.resume_frontend();
        assert!(events.try_recv().is_err());
    }

    #[test]
    fn initialize_negotiates_limits_to_the_smaller_side() {
        let result = initialize_result(&initialize_params(2, 128));
        assert_eq!(
            result.limits.max_inflight_events_per_session,
            ADAPTER_LIMITS.max_inflight_events_per_session
        );
        assert_eq!(result.limits.max_blob_bytes, ADAPTER_LIMITS.max_blob_bytes);
        let result = initialize_result(&initialize_params(2, 16));
        assert_eq!(result.limits.max_inflight_events_per_session, 16);
    }

    #[test]
    fn every_declared_capability_has_its_hard_dependencies() {
        let set = capabilities();
        for (capability, required) in [
            ("prompt.attachments", "prompt.send"),
            ("prompt.delivery", "prompt.send"),
            ("models.switch", "models.list"),
            ("models.effort", "models.list"),
            ("providers.edit", "providers.list"),
            ("providers.probe", "providers.list"),
            ("sessions.switch_running", "sessions.park"),
            ("sessions.park", "sessions.replay"),
            ("sessions.fork", "sessions.park"),
            ("sessions.rewind", "sessions.replay"),
            ("sessions.interrupt_keep_queue", "sessions.interrupt"),
        ] {
            assert!(set.contains(capability), "{capability}");
            assert!(set.contains(required), "{capability} requires {required}");
        }
    }
}
