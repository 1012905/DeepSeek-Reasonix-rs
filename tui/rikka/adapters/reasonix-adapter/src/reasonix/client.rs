use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use reqwest::header::{ACCEPT, COOKIE, ORIGIN};
use reqwest::header::{HOST, HeaderMap, HeaderValue};
use zeroize::Zeroizing;

use crate::host::Endpoint;
use crate::protocol::{
    GoalPhase, GoalProgress, GoalState, ModelSpec, PermissionMode, PermissionState, PromptDelivery,
    SessionCreateParams, SessionId, SessionMeta, SessionStatus, StatusField, StatusTone,
};

use super::Error;
use super::wire::{
    AttachmentWire, BranchAtWire, BranchReasonWire, CheckpointEntry, GoalControl, GoalRuntime,
    HistoryMessage, HistoryPage, InboxItemMeta, InboxSnapshot, ModelEntry, ModelsResponse,
    OpenRequest, ProtocolEntry, ProviderEntry, ProviderProbe, ReplayResponse, RewindPlanWire,
    RewindResultWire, RuntimeStatus, RuntimeView, SubagentRun, TodoWire, TreeWorkspace,
};

const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
/// 回退会把会话重写落盘，规模大时比普通请求慢；留出更宽的时间
const REWIND_TIMEOUT: Duration = Duration::from_secs(30);
/// 分叉要复制整段会话与检查点前缀，同样可能比普通请求慢
const FORK_TIMEOUT: Duration = Duration::from_secs(30);
/// 探活用短超时：host 退出时 listener 先关，连接会被立刻拒绝；只有 host
/// 卡住不响应时才需要等满这个时间。
const PROBE_TIMEOUT: Duration = Duration::from_millis(500);
/// 历史翻页的页大小与页数上限：一次 attach 把能拿到的历史都折进重放日志
const HISTORY_PAGE: u32 = 200;
const MAX_HISTORY_PAGES: usize = 50;

/// 壳保留的“跟随默认”档位 id；宿主用 `auto` 清空显式档位
const DEFAULT_EFFORT: &str = "default";
const AUTO_EFFORT: &str = "auto";

/// 完整历史：消息按 `msgIndex` 归并成时间正序
pub struct History {
    pub messages: Vec<HistoryMessage>,
    /// 最早一页的 `turnStartedAt`：历史从回合中间开始时用它给合成回合起头
    pub turn_started_at: Option<i64>,
}

/// 壳的会话 id 落在当前 host 上的身份：runtime id、持久路径与工作区根。
/// 换 host 后按路径重新打开，壳手里的会话 id 保持不变。
#[derive(Debug, Clone)]
pub(crate) struct SessionBinding {
    pub(crate) runtime_id: String,
    pub(crate) path: Option<String>,
    pub(crate) root: String,
}

#[derive(Clone)]
pub struct Client {
    http: reqwest::Client,
    endpoint: Endpoint,
    /// 壳会话 id → runtime id；路径会话打开后、跨 host 迁移后都记在这里
    bindings: Arc<Mutex<HashMap<String, SessionBinding>>>,
    /// list_sessions 记下的持久会话工作区根：session path → workspace root，
    /// resolve 开运行时要用它当 root
    session_roots: Arc<Mutex<HashMap<String, String>>>,
}

impl Client {
    pub fn new(endpoint: Endpoint) -> Result<Self, Error> {
        let http = reqwest::Client::builder()
            .no_proxy()
            .build()
            .map_err(Error::Http)?;
        Ok(Self {
            http,
            endpoint,
            bindings: Arc::new(Mutex::new(HashMap::new())),
            session_roots: Arc::new(Mutex::new(HashMap::new())),
        })
    }

    pub fn endpoint(&self) -> &Endpoint {
        &self.endpoint
    }

    /// host listener 是否还活着。只做 TCP 连接，不发 HTTP 请求：探活每
    /// 250 ms 一次，不能把 host 的请求日志刷满。host 退出时 `Shutdown`
    /// 一开始就关 listener，连接会被立刻拒绝。
    pub async fn alive(&self) -> bool {
        let Some(addr) = self.endpoint.origin.strip_prefix("http://") else {
            return false;
        };
        matches!(
            tokio::time::timeout(PROBE_TIMEOUT, tokio::net::TcpStream::connect(addr)).await,
            Ok(Ok(_))
        )
    }

    pub async fn runtimes(&self) -> Result<Vec<RuntimeView>, Error> {
        let response = self
            .http
            .get(format!("{}/runtimes", self.endpoint.origin))
            .headers(self.headers())
            .timeout(REQUEST_TIMEOUT)
            .send()
            .await?;
        ensure_success(response)
            .await?
            .json()
            .await
            .map_err(Error::from)
    }

    pub async fn status(&self, runtime_id: &str) -> Result<RuntimeStatus, Error> {
        let runtime_id = &self.resolve(runtime_id).await?;
        let response = self
            .http
            .get(format!(
                "{}/rt/{}/status",
                self.endpoint.origin,
                url_path_segment(runtime_id)
            ))
            .headers(self.headers())
            .timeout(REQUEST_TIMEOUT)
            .send()
            .await?;
        ensure_success(response)
            .await?
            .json()
            .await
            .map_err(Error::from)
    }

    /// `GET /tree`：内核的持久会话树（工作区 → 会话）。拿不到就当没有
    pub async fn tree(&self) -> Result<Vec<TreeWorkspace>, Error> {
        let response = self
            .http
            .get(format!("{}/tree", self.endpoint.origin))
            .headers(self.headers())
            .timeout(REQUEST_TIMEOUT)
            .send()
            .await?;
        ensure_success(response)
            .await?
            .json()
            .await
            .map_err(Error::from)
    }

    /// 会话列表 = 持久会话树 + 活 runtime。树里的会话如果已有 runtime 开着
    /// （`runtimeId`），就按那个 runtime 出（活状态、模型都在 status 里），
    /// id 优先沿用壳已在用的路径 id；没开过的以会话路径当 id，attach 时再
    /// 由 resolve 按路径打开。树上没有的 runtime（从没存过盘的新对话）单独补上
    pub async fn list_sessions(&self) -> Result<Vec<SessionMeta>, Error> {
        let tree = self.tree().await.unwrap_or_default();
        let runtimes = self.runtimes().await?;
        let statuses =
            futures_util::future::join_all(runtimes.iter().map(|runtime| self.status(&runtime.id)))
                .await;
        let mut live = Vec::with_capacity(runtimes.len());
        for (runtime, status) in runtimes.into_iter().zip(statuses) {
            if let Err(error) = &status {
                tracing::warn!(runtime = %runtime.id, %error, "runtime status unavailable");
            }
            live.push((runtime, status.ok()));
        }

        let reverse: HashMap<String, String> = {
            let bindings = self
                .bindings
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            let mut reverse = HashMap::new();
            for (shell_id, binding) in bindings.iter() {
                // 同一个 runtime 既有路径 id 又有 runtime id 时，列表优先用路径
                match reverse.entry(binding.runtime_id.clone()) {
                    Entry::Vacant(entry) => {
                        entry.insert(shell_id.clone());
                    }
                    Entry::Occupied(mut entry) => {
                        if is_path(shell_id) {
                            entry.insert(shell_id.clone());
                        }
                    }
                }
            }
            reverse
        };

        let mut sessions = Vec::new();
        let mut listed = Vec::new();
        for workspace in &tree {
            for entry in &workspace.sessions {
                if entry.archived || entry.path.is_empty() {
                    continue;
                }
                if let Some(runtime_id) = entry.runtime_id.as_deref().filter(|id| !id.is_empty())
                    && let Some((runtime, status)) =
                        live.iter().find(|(runtime, _)| runtime.id == runtime_id)
                {
                    let root = if entry.workspace_root.is_empty() {
                        workspace.root.clone()
                    } else {
                        entry.workspace_root.clone()
                    };
                    // 活着的树上会话也会在接管后以路径 id 被点到；把它的
                    // 工作区根一并记下，别让 attach 退回 session 父目录。
                    self.session_roots
                        .lock()
                        .unwrap_or_else(|error| error.into_inner())
                        .insert(entry.path.clone(), root.clone());
                    let mut meta = map_session(runtime.clone(), status.clone()).await;
                    if let Some(shell_id) = reverse.get(runtime_id) {
                        meta.id = SessionId::new(shell_id.clone());
                    } else {
                        // 树上已有持久路径的会话一律用路径当壳 id：runtime id
                        // 只在本次 host 进程内有效，换 host 后旧列表里的 rN
                        // 会让 attach 落到不存在的会话上。
                        meta.id = SessionId::new(entry.path.clone());
                    }
                    listed.push(runtime_id.to_owned());
                    sessions.push(meta);
                    continue;
                }
                let root = if entry.workspace_root.is_empty() {
                    workspace.root.clone()
                } else {
                    entry.workspace_root.clone()
                };
                self.session_roots
                    .lock()
                    .unwrap_or_else(|error| error.into_inner())
                    .insert(entry.path.clone(), root.clone());
                sessions.push(SessionMeta {
                    id: SessionId::new(entry.path.clone()),
                    title: if entry.title.is_empty() {
                        entry.name.clone()
                    } else {
                        entry.title.clone()
                    },
                    cwd: Some(root),
                    status: SessionStatus::Idle,
                    updated_at_ms: entry.last_active_at.max(0) as u64,
                    model: None,
                    agent: None,
                    effort: None,
                    permission: None,
                });
            }
        }
        for (runtime, status) in live {
            if listed.contains(&runtime.id) {
                continue;
            }
            let runtime_id = runtime.id.clone();
            let mut meta = map_session(runtime, status).await;
            if let Some(shell_id) = reverse.get(&runtime_id) {
                meta.id = SessionId::new(shell_id.clone());
            }
            sessions.push(meta);
        }
        Ok(sessions)
    }

    /// 壳手里的会话 id 有两种形状：活 runtime 的 `r<序号>`（不含路径分隔符）
    /// 和持久会话的绝对路径。已绑定过的 id 直接命中当前 host 的 runtime；路径
    /// id 先按路径开运行时——内核对已在跑的会话返回原 runtime——再换 runtime
    /// id 走 /rt 通道
    async fn resolve(&self, session: &str) -> Result<String, Error> {
        let bound = {
            self.bindings
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .get(session)
                .map(|binding| binding.runtime_id.clone())
        };
        if let Some(runtime_id) = bound {
            return Ok(runtime_id);
        }
        if !is_path(session) {
            return Ok(session.to_owned());
        }
        // 没记下工作区根时把空 root 交给宿主：宿主会按已列出的会话或
        // 会话自身的 workspace_root 解析，和桌面端打开同一条会话的做法一致。
        // 不能拿 session 文件的父目录当 root——那会把会话分配到另一个
        // project 的 session dir 里，宿主随后拒绝或读不到它。
        let root = self
            .session_roots
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .get(session)
            .cloned()
            .unwrap_or_default();
        let view = self.open_session(session, &root, Some(session)).await?;
        Ok(view.id)
    }

    /// 在新 host 上按持久路径（或仅工作区根）重新打开壳会话，并把壳 id 绑到
    /// 返回的 runtime。`path` 为空表示尚未落盘的新会话。
    pub(crate) async fn open_session(
        &self,
        session: &str,
        root: &str,
        path: Option<&str>,
    ) -> Result<RuntimeView, Error> {
        let view = self
            .open_runtime(&OpenRequest {
                root: root.to_owned(),
                model: None,
                session_path: path.map(str::to_owned),
                agent_composition: None,
            })
            .await?;
        let path = view
            .session_path
            .clone()
            .or_else(|| path.map(str::to_owned))
            .or_else(|| is_path(session).then(|| session.to_owned()));
        self.bind_session(session, &view.id, root, path.as_deref());
        Ok(view)
    }

    pub(crate) fn session_bindings(&self) -> Vec<(String, SessionBinding)> {
        self.bindings
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .iter()
            .map(|(session, binding)| (session.clone(), binding.clone()))
            .collect()
    }

    /// 记下壳会话 id 在当前 host 上对应的 runtime，换 host 时据此重新打开。
    /// 有持久路径时顺带记下路径的工作区根，之后按路径 attach 不用再猜。
    pub(crate) fn bind_session(
        &self,
        session: &str,
        runtime_id: &str,
        root: &str,
        path: Option<&str>,
    ) {
        self.bindings
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .insert(
                session.to_owned(),
                SessionBinding {
                    runtime_id: runtime_id.to_owned(),
                    path: path.map(str::to_owned),
                    root: root.to_owned(),
                },
            );
        if let Some(path) = path {
            self.session_roots
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .insert(path.to_owned(), root.to_owned());
        }
    }

    /// 分叉只拿到新会话路径、还没建 runtime：先记下它属于哪个工作区，
    /// 壳随后 attach 时 `resolve` 才能按正确的根打开
    pub(crate) fn remember_session_root(&self, path: &str, root: &str) {
        if path.is_empty() || root.is_empty() {
            return;
        }
        self.session_roots
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .insert(path.to_owned(), root.to_owned());
    }

    pub async fn session_snapshot(
        &self,
        session: &str,
    ) -> Result<(SessionMeta, Option<RuntimeStatus>), Error> {
        let runtime_id = self.resolve(session).await?;
        let runtime = self
            .runtimes()
            .await?
            .into_iter()
            .find(|runtime| runtime.id == runtime_id)
            .ok_or_else(|| Error::Status {
                status: 404,
                body: format!("runtime {runtime_id} not found"),
                code: Some("request.not_found".into()),
            })?;
        let status = self.status(&runtime_id).await.ok();
        let path = status
            .as_ref()
            .and_then(|status| status.session_path.clone())
            .or_else(|| runtime.session_path.clone())
            .or_else(|| is_path(session).then(|| session.to_owned()));
        let root = runtime.root.clone();
        let mut meta = map_session(runtime, status.clone()).await;
        // 以路径 id 挂上的会话，元信息仍以壳认识的 id 发布
        if runtime_id != session {
            meta.id = SessionId::new(session);
        }
        let root = meta
            .cwd
            .clone()
            .filter(|cwd| !cwd.is_empty())
            .unwrap_or(root);
        self.bind_session(session, &runtime_id, &root, path.as_deref());
        Ok((meta, status))
    }

    async fn open_runtime(&self, body: &OpenRequest) -> Result<RuntimeView, Error> {
        let response = self
            .http
            .post(format!("{}/runtimes", self.endpoint.origin))
            .headers(self.headers())
            .timeout(REQUEST_TIMEOUT)
            .json(body)
            .send()
            .await?;
        ensure_success(response)
            .await?
            .json()
            .await
            .map_err(Error::from)
    }

    pub async fn create_runtime(&self, params: &SessionCreateParams) -> Result<RuntimeView, Error> {
        let root = params.cwd.clone().unwrap_or_else(|| {
            std::env::current_dir()
                .unwrap_or_else(|_| std::path::PathBuf::from("."))
                .to_string_lossy()
                .into_owned()
        });
        let body = OpenRequest {
            root,
            model: params.model.clone(),
            session_path: None,
            agent_composition: params.agent.clone(),
        };
        let view = self.open_runtime(&body).await?;
        self.bind_session(&view.id, &view.id, &view.root, view.session_path.as_deref());
        Ok(view)
    }

    pub async fn history_page(
        &self,
        runtime_id: &str,
        cursor: Option<&str>,
        limit: Option<u32>,
    ) -> Result<HistoryPage, Error> {
        let runtime_id = &self.resolve(runtime_id).await?;
        let mut url = format!(
            "{}/rt/{}/history/page",
            self.endpoint.origin,
            url_path_segment(runtime_id)
        );
        let mut query = Vec::new();
        if let Some(cursor) = cursor {
            query.push(format!("cursor={}", url_path_segment(cursor)));
        }
        if let Some(limit) = limit {
            query.push(format!("limit={limit}"));
        }
        if !query.is_empty() {
            url.push('?');
            url.push_str(&query.join("&"));
        }
        let response = self
            .http
            .get(url)
            .headers(self.headers())
            .timeout(REQUEST_TIMEOUT)
            .send()
            .await?;
        ensure_success(response)
            .await?
            .json()
            .await
            .map_err(Error::from)
    }

    /// 取全部历史页并按 `msgIndex` 归并；宿主的分页方向不参与判断
    pub async fn history(&self, runtime_id: &str) -> Result<History, Error> {
        let mut messages = Vec::new();
        let mut start: Option<(i64, Option<i64>)> = None;
        let mut cursor: Option<String> = None;
        for _ in 0..MAX_HISTORY_PAGES {
            let page = self
                .history_page(runtime_id, cursor.as_deref(), Some(HISTORY_PAGE))
                .await?;
            if let Some(first) = page.messages.first()
                && start.is_none_or(|(index, _)| first.msg_index < index)
            {
                start = Some((first.msg_index, page.turn_started_at));
            }
            messages.extend(page.messages);
            match page.next_cursor {
                Some(next) if cursor.as_deref() != Some(next.as_str()) => cursor = Some(next),
                _ => break,
            }
        }
        messages.sort_by_key(|message| message.msg_index);
        messages.dedup_by_key(|message| message.msg_index);
        Ok(History {
            messages,
            turn_started_at: start.and_then(|(_, at)| at),
        })
    }

    pub async fn replay(
        &self,
        runtime_id: &str,
        last_event_id: Option<u64>,
    ) -> Result<ReplayResponse, Error> {
        let runtime_id = &self.resolve(runtime_id).await?;
        let mut url = format!(
            "{}/rt/{}/events/replay",
            self.endpoint.origin,
            url_path_segment(runtime_id)
        );
        if let Some(last_event_id) = last_event_id {
            url.push_str(&format!("?lastEventId={last_event_id}"));
        }
        let response = self
            .http
            .get(url)
            .headers(self.headers())
            .timeout(REQUEST_TIMEOUT)
            .send()
            .await?;
        ensure_success(response)
            .await?
            .json()
            .await
            .map_err(Error::from)
    }

    pub async fn submit(&self, runtime_id: &str, text: &str) -> Result<(), Error> {
        let runtime_id = &self.resolve(runtime_id).await?;
        let response = self
            .http
            .post(format!(
                "{}/rt/{}/submit",
                self.endpoint.origin,
                url_path_segment(runtime_id)
            ))
            .headers(self.headers())
            .timeout(REQUEST_TIMEOUT)
            .json(&serde_json::json!({ "input": text }))
            .send()
            .await?;
        ensure_success(response).await.map(|_| ())
    }

    pub async fn enqueue(&self, runtime_id: &str, text: &str, intent: &str) -> Result<(), Error> {
        let runtime_id = &self.resolve(runtime_id).await?;
        let response = self
            .http
            .post(format!(
                "{}/rt/{}/inbox/items",
                self.endpoint.origin,
                url_path_segment(runtime_id)
            ))
            .headers(self.headers())
            .timeout(REQUEST_TIMEOUT)
            .json(&serde_json::json!({ "input": text, "intent": intent }))
            .send()
            .await?;
        ensure_success(response).await.map(|_| ())
    }

    pub async fn cancel(&self, runtime_id: &str) -> Result<(), Error> {
        let runtime_id = &self.resolve(runtime_id).await?;
        let response = self
            .http
            .post(format!(
                "{}/rt/{}/cancel",
                self.endpoint.origin,
                url_path_segment(runtime_id)
            ))
            .headers(self.headers())
            .timeout(REQUEST_TIMEOUT)
            .json(&serde_json::json!({}))
            .send()
            .await?;
        ensure_success(response).await.map(|_| ())
    }

    /// 运行时 inbox 的待投递项。打断要不要清队列靠它，不声明并不影响普通流程
    pub async fn inbox_items(&self, runtime_id: &str) -> Result<Vec<InboxItemMeta>, Error> {
        let runtime_id = &self.resolve(runtime_id).await?;
        let response = self
            .http
            .get(format!(
                "{}/rt/{}/inbox",
                self.endpoint.origin,
                url_path_segment(runtime_id)
            ))
            .headers(self.headers())
            .timeout(REQUEST_TIMEOUT)
            .send()
            .await?;
        let snapshot: InboxSnapshot = ensure_success(response)
            .await?
            .json()
            .await
            .map_err(Error::from)?;
        Ok(snapshot.items)
    }

    /// 删除运行时 inbox 的一条待投递项；宿主成功时回 204
    pub async fn delete_inbox_item(&self, runtime_id: &str, id: &str) -> Result<(), Error> {
        let runtime_id = &self.resolve(runtime_id).await?;
        let response = self
            .http
            .delete(format!(
                "{}/rt/{}/inbox/items/{}",
                self.endpoint.origin,
                url_path_segment(runtime_id),
                url_path_segment(id)
            ))
            .headers(self.headers())
            .timeout(REQUEST_TIMEOUT)
            .send()
            .await?;
        ensure_success(response).await.map(|_| ())
    }

    pub async fn prompt(
        &self,
        runtime_id: &str,
        text: &str,
        delivery: PromptDelivery,
    ) -> Result<(), Error> {
        match delivery {
            PromptDelivery::Steer => {
                if self.status(runtime_id).await?.running {
                    self.enqueue(runtime_id, text, "steer").await
                } else {
                    self.submit(runtime_id, text).await
                }
            }
            PromptDelivery::FollowUp => self.enqueue(runtime_id, text, "followup").await,
            PromptDelivery::Interrupt => {
                self.cancel(runtime_id).await?;
                self.submit(runtime_id, text).await
            }
        }
    }

    /// 上行附件先落宿主盘，换一个能写进正文的 `@` 引用
    pub async fn upload_attachment(&self, mime: &str, bytes: &[u8]) -> Result<String, Error> {
        let response = self
            .http
            .post(format!("{}/attachments", self.endpoint.origin))
            .headers(self.headers())
            .timeout(REQUEST_TIMEOUT)
            .json(&serde_json::json!({ "mime": mime, "data": STANDARD.encode(bytes) }))
            .send()
            .await?;
        let wire: AttachmentWire = ensure_success(response)
            .await?
            .json()
            .await
            .map_err(Error::from)?;
        let reference = wire.reference.trim();
        if reference.is_empty() {
            return Err(Error::Refused {
                status: None,
                message: "the host returned an empty attachment reference".into(),
            });
        }
        Ok(reference.to_owned())
    }

    pub async fn models(&self) -> Result<Vec<ModelSpec>, Error> {
        let response = self
            .http
            .get(format!("{}/models?answers=all", self.endpoint.origin))
            .headers(self.headers())
            .timeout(REQUEST_TIMEOUT)
            .send()
            .await?;
        let result: ModelsResponse = ensure_success(response)
            .await?
            .json()
            .await
            .map_err(Error::from)?;
        Ok(result.models.into_iter().map(map_model).collect())
    }

    /// `GET /providers`：配置里的 entry 列表；读取不需要 providerEdit
    pub async fn providers(&self) -> Result<Vec<ProviderEntry>, Error> {
        let response = self
            .http
            .get(format!("{}/providers", self.endpoint.origin))
            .headers(self.headers())
            .timeout(REQUEST_TIMEOUT)
            .send()
            .await?;
        ensure_success(response)
            .await?
            .json()
            .await
            .map_err(Error::from)
    }

    /// `GET /providers/protocols`：表单的协议选项
    pub async fn provider_protocols(&self) -> Result<Vec<ProtocolEntry>, Error> {
        let response = self
            .http
            .get(format!("{}/providers/protocols", self.endpoint.origin))
            .headers(self.headers())
            .timeout(REQUEST_TIMEOUT)
            .send()
            .await?;
        ensure_success(response)
            .await?
            .json()
            .await
            .map_err(Error::from)
    }

    /// `POST /providers`：新建一条 entry
    pub async fn create_provider(&self, body: &serde_json::Value) -> Result<(), Error> {
        self.post_empty(&format!("{}/providers", self.endpoint.origin), body.clone())
            .await
    }

    /// `POST /providers/edit`：按 entry 局部合并；没发的字段保持宿主原值
    pub async fn edit_provider(&self, body: &serde_json::Value) -> Result<(), Error> {
        self.post_empty(
            &format!("{}/providers/edit", self.endpoint.origin),
            body.clone(),
        )
        .await
    }

    /// `POST /providers/display-name`：按 entry 名改显示名，空串表示清掉
    pub async fn rename_provider(&self, names: &[String], display_name: &str) -> Result<(), Error> {
        self.post_empty(
            &format!("{}/providers/display-name", self.endpoint.origin),
            serde_json::json!({ "names": names, "displayName": display_name }),
        )
        .await
    }

    /// `POST /providers/remove`：宿主对已不存在的 entry 也回 204
    pub async fn remove_provider(&self, name: &str) -> Result<(), Error> {
        self.post_empty(
            &format!("{}/providers/remove", self.endpoint.origin),
            serde_json::json!({ "name": name }),
        )
        .await
    }

    /// `POST /providers/probe`：只探测，不落配置
    pub async fn probe_provider(&self, body: &serde_json::Value) -> Result<ProviderProbe, Error> {
        self.post_json(
            &format!("{}/providers/probe", self.endpoint.origin),
            body.clone(),
        )
        .await
    }

    pub async fn set_model(&self, runtime_id: &str, model: &str) -> Result<(), Error> {
        let runtime_id = &self.resolve(runtime_id).await?;
        self.post_empty(
            &format!(
                "{}/rt/{}/model",
                self.endpoint.origin,
                url_path_segment(runtime_id)
            ),
            serde_json::json!({ "ref": model }),
        )
        .await
    }

    pub async fn set_effort(&self, runtime_id: &str, effort: &str) -> Result<(), Error> {
        let runtime_id = &self.resolve(runtime_id).await?;
        let effort = if effort == DEFAULT_EFFORT {
            AUTO_EFFORT
        } else {
            effort
        };
        self.post_empty(
            &format!(
                "{}/rt/{}/effort",
                self.endpoint.origin,
                url_path_segment(runtime_id)
            ),
            serde_json::json!({ "effort": effort }),
        )
        .await
    }

    /// `POST /rt/<id>/tool-approval-mode`：只改当前会话的权限档位，宿主回 204。
    /// 档位只认 `readOnly` / `dontAsk` / `ask` / `auto` / `yolo`
    pub async fn set_tool_approval_mode(&self, session: &str, mode: &str) -> Result<(), Error> {
        let runtime_id = &self.resolve(session).await?;
        self.post_empty(
            &format!(
                "{}/rt/{}/tool-approval-mode",
                self.endpoint.origin,
                url_path_segment(runtime_id)
            ),
            serde_json::json!({ "mode": mode }),
        )
        .await
    }

    /// 设置或清空目标；空串即清空，宿主会同时退出 plan 模式
    pub async fn set_goal(&self, session: &str, objective: &str) -> Result<(), Error> {
        let runtime_id = &self.resolve(session).await?;
        self.post_empty(
            &format!(
                "{}/rt/{}/goal",
                self.endpoint.origin,
                url_path_segment(runtime_id)
            ),
            serde_json::json!({ "goal": objective }),
        )
        .await
    }

    /// 暂停 running 的目标；宿主没动目标时 `changed` 为 false
    pub async fn pause_goal(&self, session: &str) -> Result<bool, Error> {
        let runtime_id = &self.resolve(session).await?;
        let control: GoalControl = self
            .post_json(
                &format!(
                    "{}/rt/{}/goal/pause",
                    self.endpoint.origin,
                    url_path_segment(runtime_id)
                ),
                serde_json::json!({}),
            )
            .await?;
        Ok(control.changed)
    }

    /// 恢复 blocked/stopped 的目标；恢复不自己开回合，等下一句话再续
    pub async fn resume_goal(&self, session: &str) -> Result<bool, Error> {
        let runtime_id = &self.resolve(session).await?;
        let control: GoalControl = self
            .post_json(
                &format!(
                    "{}/rt/{}/goal/resume",
                    self.endpoint.origin,
                    url_path_segment(runtime_id)
                ),
                serde_json::json!({}),
            )
            .await?;
        Ok(control.changed)
    }

    pub async fn compact(&self, runtime_id: &str) -> Result<(), Error> {
        let runtime_id = &self.resolve(runtime_id).await?;
        self.post_empty(
            &format!(
                "{}/rt/{}/compact",
                self.endpoint.origin,
                url_path_segment(runtime_id)
            ),
            serde_json::json!({}),
        )
        .await
    }

    /// 会话的检查点列表：turn 与 msgIndex 的对应关系只在这里拿
    pub async fn checkpoints(&self, runtime_id: &str) -> Result<Vec<CheckpointEntry>, Error> {
        let runtime_id = &self.resolve(runtime_id).await?;
        let response = self
            .http
            .get(format!(
                "{}/rt/{}/checkpoints",
                self.endpoint.origin,
                url_path_segment(runtime_id)
            ))
            .headers(self.headers())
            .timeout(REQUEST_TIMEOUT)
            .send()
            .await?;
        ensure_rewind_success(response)
            .await?
            .json()
            .await
            .map_err(Error::from)
    }

    /// 只预演对话回退：不改会话，拿到 plan 供 commit 使用
    pub async fn prepare_rewind(
        &self,
        runtime_id: &str,
        turn: i64,
        scope: &str,
    ) -> Result<RewindPlanWire, Error> {
        let runtime_id = &self.resolve(runtime_id).await?;
        let response = self
            .http
            .post(format!(
                "{}/rt/{}/rewind/prepare",
                self.endpoint.origin,
                url_path_segment(runtime_id)
            ))
            .headers(self.headers())
            .timeout(REWIND_TIMEOUT)
            .json(&serde_json::json!({ "turn": turn, "scope": scope }))
            .send()
            .await?;
        ensure_rewind_success(response)
            .await?
            .json()
            .await
            .map_err(Error::from)
    }

    pub async fn commit_rewind(
        &self,
        runtime_id: &str,
        plan_id: &str,
    ) -> Result<RewindResultWire, Error> {
        let runtime_id = &self.resolve(runtime_id).await?;
        let response = self
            .http
            .post(format!(
                "{}/rt/{}/rewind/commit",
                self.endpoint.origin,
                url_path_segment(runtime_id)
            ))
            .headers(self.headers())
            .timeout(REWIND_TIMEOUT)
            .json(&serde_json::json!({ "planId": plan_id }))
            .send()
            .await?;
        ensure_rewind_success(response)
            .await?
            .json()
            .await
            .map_err(Error::from)
    }

    /// 在指定回合末尾分叉；宿主只回新会话路径，源会话仍在自己的 runtime 里
    pub async fn branch_at(
        &self,
        runtime_id: &str,
        turn: i64,
        name: &str,
    ) -> Result<String, Error> {
        let runtime_id = &self.resolve(runtime_id).await?;
        let response = self
            .http
            .post(format!(
                "{}/rt/{}/branch/at",
                self.endpoint.origin,
                url_path_segment(runtime_id)
            ))
            .headers(self.headers())
            .timeout(FORK_TIMEOUT)
            .json(&serde_json::json!({ "turn": turn, "name": name }))
            .send()
            .await?;
        let wire: BranchAtWire = ensure_branch_success(response)
            .await?
            .json()
            .await
            .map_err(Error::from)?;
        if wire.path.trim().is_empty() {
            return Err(Error::InvalidParam(
                "the host returned an empty branch path".into(),
            ));
        }
        Ok(wire.path)
    }

    pub async fn approve(
        &self,
        runtime_id: &str,
        id: &str,
        allow: bool,
        session: bool,
        persist: bool,
    ) -> Result<(), Error> {
        let runtime_id = &self.resolve(runtime_id).await?;
        self.post_empty(
            &format!(
                "{}/rt/{}/approve",
                self.endpoint.origin,
                url_path_segment(runtime_id)
            ),
            serde_json::json!({ "id": id, "allow": allow, "session": session, "persist": persist }),
        )
        .await
    }

    pub async fn answer(
        &self,
        runtime_id: &str,
        id: &str,
        answers: Option<serde_json::Value>,
        engage: bool,
    ) -> Result<(), Error> {
        let runtime_id = &self.resolve(runtime_id).await?;
        let mut body = serde_json::Map::new();
        body.insert("id".into(), serde_json::Value::String(id.to_owned()));
        if engage {
            body.insert("engage".into(), serde_json::Value::Bool(true));
        } else if let Some(answers) = answers {
            body.insert("answers".into(), answers);
        }
        self.post_empty(
            &format!(
                "{}/rt/{}/answer",
                self.endpoint.origin,
                url_path_segment(runtime_id)
            ),
            serde_json::Value::Object(body),
        )
        .await
    }

    pub async fn todos(&self, runtime_id: &str) -> Result<Vec<TodoWire>, Error> {
        let runtime_id = &self.resolve(runtime_id).await?;
        let response = self
            .http
            .get(format!(
                "{}/rt/{}/todos",
                self.endpoint.origin,
                url_path_segment(runtime_id)
            ))
            .headers(self.headers())
            .timeout(REQUEST_TIMEOUT)
            .send()
            .await?;
        ensure_success(response)
            .await?
            .json()
            .await
            .map_err(Error::from)
    }

    pub async fn subagents(&self, runtime_id: &str) -> Result<Vec<SubagentRun>, Error> {
        let runtime_id = &self.resolve(runtime_id).await?;
        let response = self
            .http
            .get(format!(
                "{}/rt/{}/subagents",
                self.endpoint.origin,
                url_path_segment(runtime_id)
            ))
            .headers(self.headers())
            .timeout(REQUEST_TIMEOUT)
            .send()
            .await?;
        ensure_success(response)
            .await?
            .json()
            .await
            .map_err(Error::from)
    }

    async fn post_json<T: serde::de::DeserializeOwned>(
        &self,
        url: &str,
        body: serde_json::Value,
    ) -> Result<T, Error> {
        let response = self
            .http
            .post(url)
            .headers(self.headers())
            .timeout(REQUEST_TIMEOUT)
            .json(&body)
            .send()
            .await?;
        ensure_success(response)
            .await?
            .json()
            .await
            .map_err(Error::from)
    }

    async fn post_empty(&self, url: &str, body: serde_json::Value) -> Result<(), Error> {
        let response = self
            .http
            .post(url)
            .headers(self.headers())
            .timeout(REQUEST_TIMEOUT)
            .json(&body)
            .send()
            .await?;
        ensure_success(response).await.map(|_| ())
    }

    pub async fn events(
        &self,
        runtime_id: &str,
        last_event_id: Option<u64>,
    ) -> Result<reqwest::Response, Error> {
        let runtime_id = &self.resolve(runtime_id).await?;
        let url = format!(
            "{}/rt/{}/events",
            self.endpoint.origin,
            url_path_segment(runtime_id)
        );
        let mut headers = self.headers();
        headers.insert(ACCEPT, HeaderValue::from_static("text/event-stream"));
        if let Some(last_event_id) = last_event_id {
            headers.insert(
                "last-event-id",
                HeaderValue::from_str(&last_event_id.to_string())
                    .expect("event id is decimal ascii"),
            );
        }
        let response =
            tokio::time::timeout(REQUEST_TIMEOUT, self.http.get(url).headers(headers).send())
                .await
                .map_err(|_| Error::Sse("event stream connect timed out".into()))??;
        ensure_success(response).await
    }

    fn headers(&self) -> HeaderMap {
        let mut headers = HeaderMap::new();
        if let Ok(host) = HeaderValue::from_str(
            self.endpoint
                .origin
                .strip_prefix("http://")
                .unwrap_or(&self.endpoint.origin),
        ) {
            headers.insert(HOST, host);
        }
        if let Ok(origin) = HeaderValue::from_str(&self.endpoint.origin) {
            headers.insert(ORIGIN, origin);
        }
        let cookie = Zeroizing::new(format!("reasonix_token={}", self.endpoint.token.as_str()));
        if let Ok(value) = HeaderValue::from_str(cookie.as_str()) {
            headers.insert(COOKIE, value);
        }
        headers
    }
}

async fn ensure_success(response: reqwest::Response) -> Result<reqwest::Response, Error> {
    let status = response.status();
    if status.is_success() {
        return Ok(response);
    }
    let body = response.text().await.unwrap_or_default();
    let code = serde_json::from_str::<serde_json::Value>(&body)
        .ok()
        .and_then(|value| {
            value
                .get("code")
                .and_then(|code| code.as_str().map(str::to_owned))
        });
    Err(Error::Status {
        status: status.as_u16(),
        body,
        code,
    })
}

/// 回退接口的拒绝是给人看的纯文本（`writeErr`），按业务错误透出；
/// 认证与限流仍保留原来的分类，免得把登录问题说成回退失败
async fn ensure_rewind_success(response: reqwest::Response) -> Result<reqwest::Response, Error> {
    match ensure_success(response).await {
        Ok(response) => Ok(response),
        Err(Error::Status { status, body, code }) if !matches!(status, 401 | 403 | 429) => {
            let message = if body.trim().is_empty() {
                code.unwrap_or_else(|| format!("rewind request failed with http {status}"))
            } else {
                body.trim().to_owned()
            };
            Err(Error::Refused {
                status: Some(status),
                message,
            })
        }
        Err(error) => Err(error),
    }
}

/// 分叉拒绝是 `Reason` JSON（`code` 分类、`error` 原文），取原文当业务错误；
/// 认证与限流仍保留原来的分类
async fn ensure_branch_success(response: reqwest::Response) -> Result<reqwest::Response, Error> {
    match ensure_success(response).await {
        Ok(response) => Ok(response),
        Err(Error::Status { status, body, code }) if !matches!(status, 401 | 403 | 429) => {
            let message = serde_json::from_str::<BranchReasonWire>(&body)
                .ok()
                .map(|reason| reason.message.trim().to_owned())
                .filter(|message| !message.is_empty())
                .or_else(|| (!body.trim().is_empty()).then(|| body.trim().to_owned()))
                .unwrap_or_else(|| {
                    code.unwrap_or_else(|| format!("branch request failed with http {status}"))
                });
            Err(Error::Refused {
                status: Some(status),
                message,
            })
        }
        Err(error) => Err(error),
    }
}

fn map_model(entry: ModelEntry) -> ModelSpec {
    let label = entry
        .model_short
        .clone()
        .filter(|label| !label.is_empty())
        .unwrap_or_else(|| entry.model.clone());
    let description = entry
        .display_name
        .clone()
        .filter(|name| !name.is_empty())
        .or_else(|| (!entry.provider.is_empty()).then(|| entry.provider.clone()));
    let mut efforts = entry.efforts;
    if !efforts.is_empty() && !efforts.iter().any(|level| level == DEFAULT_EFFORT) {
        efforts.insert(0, DEFAULT_EFFORT.into());
    }
    ModelSpec {
        id: entry.reference,
        label,
        provider: (!entry.provider.is_empty()).then(|| entry.provider.clone()),
        description,
        is_default: entry.default,
        efforts,
        context_window: None,
        max_output_tokens: None,
        input: vec!["text".to_owned()],
    }
}

/// 宿主的权限档位：顺序从最保守到最放行（宿主 `--permission-mode` 的低到高），
/// 也是选择器的展示顺序
const PERMISSION_MODES: &[(&str, &str)] = &[
    ("readOnly", "Read only"),
    ("dontAsk", "Don't ask"),
    ("ask", "Ask"),
    ("auto", "Auto"),
    ("yolo", "YOLO"),
];

/// 当前档位与全部可选档位；宿主没报时返回 `None`，状态行与选择器都不出现
pub(crate) fn permission_state(mode: &str) -> Option<PermissionState> {
    let mode = mode.trim();
    if mode.is_empty() {
        return None;
    }
    Some(PermissionState {
        mode: mode.to_owned(),
        modes: PERMISSION_MODES
            .iter()
            .map(|(id, label)| PermissionMode {
                id: (*id).to_owned(),
                label: (*label).to_owned(),
                description: None,
            })
            .collect(),
    })
}

pub(crate) fn status_fields(status: &RuntimeStatus) -> Vec<StatusField> {
    let mut fields = vec![
        StatusField {
            id: "context".into(),
            label: "context".into(),
            value: format!("{}/{}", status.used, status.window),
            tone: StatusTone::Accent,
            priority: 80,
        },
        StatusField {
            id: "cache".into(),
            label: "cache".into(),
            value: format!("hit {} / miss {}", status.cache_hit, status.cache_miss),
            tone: StatusTone::Dim,
            priority: 20,
        },
    ];
    if !status.preset.is_empty() {
        fields.push(StatusField {
            id: "preset".into(),
            label: "preset".into(),
            value: status.preset.clone(),
            tone: StatusTone::Normal,
            priority: 60,
        });
    }
    fields
}

/// 宿主的 goal 是一条正文加一份状态：正文就是身份，状态与账目给出阶段和
/// 进度。完成时宿主会把正文和 `goalRuntime` 一起清掉，只能借上一份快照把
/// “完成”交给壳；否则 active→null 会被当成用户清除，既不提醒也不留芯片。
pub(crate) fn goal_state(
    status: &RuntimeStatus,
    previous: Option<&GoalState>,
) -> Option<GoalState> {
    let objective = status.goal.trim();
    if objective.is_empty() {
        if status.goal_status != "complete" {
            return None;
        }
        let previous = previous?;
        return Some(GoalState {
            id: previous.id.clone(),
            objective: previous.objective.clone(),
            phase: GoalPhase::Complete,
            label: None,
            reason: None,
            // 宿主把账目和正文一起清掉，完成态只能沿用停下前的最后一份
            progress: previous.progress,
        });
    }
    let runtime = status.goal_runtime.as_ref();
    let phase = goal_phase(status, runtime);
    Some(GoalState {
        id: format!("goal-{:016x}", fnv1a(objective)),
        objective: objective.to_owned(),
        phase,
        label: None,
        reason: goal_reason(phase, runtime),
        progress: runtime.map(|runtime| GoalProgress::Budget {
            tokens_used: runtime.tokens_used,
            // 上限来自宿主启动配置，wire 上本来就不给
            token_budget: None,
            time_used_s: (runtime.work_duration_ms >= 1000)
                .then_some(runtime.work_duration_ms / 1000),
        }),
    })
}

fn goal_phase(status: &RuntimeStatus, runtime: Option<&GoalRuntime>) -> GoalPhase {
    match status.goal_status.as_str() {
        // 用户按 /goal pause 时宿主记的是 blocked + manual，语义上就是暂停
        "blocked"
            if runtime.and_then(|runtime| runtime.stop_cause.as_deref()) == Some("manual") =>
        {
            GoalPhase::Paused
        }
        "blocked" => GoalPhase::Blocked,
        // 取消或宿主停机后目标还在，可以 resume
        "stopped" => GoalPhase::Paused,
        "complete" => GoalPhase::Complete,
        _ => GoalPhase::Active,
    }
}

fn goal_reason(phase: GoalPhase, runtime: Option<&GoalRuntime>) -> Option<String> {
    let runtime = runtime?;
    match phase {
        GoalPhase::Paused if runtime.stop_cause.as_deref() == Some("manual") => {
            Some("paused by user".to_owned())
        }
        GoalPhase::Blocked => {
            let last = runtime
                .last_reason
                .as_deref()
                .map(str::trim)
                .filter(|text| !text.is_empty());
            match runtime
                .stop_cause
                .as_deref()
                .filter(|cause| !cause.is_empty())
            {
                // 报告自己判受阻时没有 stopCause，lastReason 就是判词
                None => last.map(str::to_owned),
                // 评估器与旧版停滞的 lastReason 带具体原因，拼在固定说法后面
                Some("evaluator_unavailable" | "goal_stuck") => {
                    let text = stop_cause_text(runtime.stop_cause.as_deref().unwrap_or_default());
                    Some(last.map_or_else(|| text.to_owned(), |reason| format!("{text}: {reason}")))
                }
                // 预算、等用户这些停因下 lastReason 还是上一轮的话，不能拿来当停因
                Some(cause) => Some(stop_cause_text(cause).to_owned()),
            }
        }
        _ => None,
    }
}

fn stop_cause_text(cause: &str) -> &str {
    match cause {
        "budget_spend" => "the token budget was spent",
        "goal_stuck" => "the goal stopped making progress",
        "evaluator_unavailable" => "the completion evaluator was unavailable",
        "await_user" => "waiting for your answer",
        other => other,
    }
}

fn fnv1a(text: &str) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for byte in text.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

pub(crate) async fn map_session(
    runtime: RuntimeView,
    status: Option<RuntimeStatus>,
) -> SessionMeta {
    let (title, session_status, cwd, model, effort, permission, session_path) = match status {
        Some(status) => (
            if status.label.is_empty() {
                runtime.name
            } else {
                status.label
            },
            if status.running {
                SessionStatus::Working
            } else {
                SessionStatus::Idle
            },
            if !status.workspace_root.is_empty() {
                status.workspace_root
            } else if !runtime.root.is_empty() {
                runtime.root
            } else {
                status.cwd
            },
            status.model_ref,
            status.effort.filter(|effort| {
                !effort.is_empty() && effort != DEFAULT_EFFORT && effort != AUTO_EFFORT
            }),
            permission_state(&status.tool_approval_mode),
            status.session_path.or(runtime.session_path),
        ),
        None => (
            runtime.name,
            SessionStatus::Error,
            runtime.root,
            None,
            None,
            None,
            runtime.session_path,
        ),
    };
    SessionMeta {
        id: SessionId::new(runtime.id),
        title,
        cwd: Some(cwd),
        status: session_status,
        updated_at_ms: modified_at_ms(session_path.as_deref()).await,
        model,
        agent: None,
        effort,
        permission,
    }
}

fn is_path(session: &str) -> bool {
    session.contains('/') || session.contains('\\')
}

async fn modified_at_ms(path: Option<&str>) -> u64 {
    let Some(path) = path else {
        return 0;
    };
    tokio::fs::metadata(path)
        .await
        .ok()
        .and_then(|metadata| metadata.modified().ok())
        .and_then(|modified| modified.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or(0)
}

fn url_path_segment(value: &str) -> String {
    value
        .bytes()
        .flat_map(|byte| {
            if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
                vec![byte as char]
            } else {
                format!("%{byte:02X}").chars().collect()
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::SessionStatus;
    use zeroize::Zeroizing;

    fn status_with_goal(goal: &str) -> RuntimeStatus {
        RuntimeStatus {
            label: String::new(),
            running: false,
            effort: None,
            model_ref: None,
            workspace_root: String::new(),
            cwd: String::new(),
            session_path: None,
            preset: String::new(),
            tool_approval_mode: String::new(),
            goal: goal.to_owned(),
            goal_status: "running".into(),
            goal_runtime: None,
            used: 0,
            window: 0,
            cache_hit: 0,
            cache_miss: 0,
        }
    }

    fn status_with_phase(goal: &str, status: &str, runtime: Option<GoalRuntime>) -> RuntimeStatus {
        RuntimeStatus {
            goal_status: status.into(),
            goal_runtime: runtime,
            ..status_with_goal(goal)
        }
    }

    fn runtime(stop_cause: Option<&str>, last_reason: Option<&str>) -> GoalRuntime {
        GoalRuntime {
            tokens_used: 12_300,
            work_duration_ms: 252_000,
            stop_cause: stop_cause.map(str::to_owned),
            last_reason: last_reason.map(str::to_owned),
        }
    }

    #[test]
    fn a_goal_line_becomes_an_active_snapshot_with_a_stable_id() {
        let goal = goal_state(&status_with_goal("收掉契约"), None).expect("goal snapshot");
        assert_eq!(goal.phase, GoalPhase::Active);
        assert_eq!(goal.objective, "收掉契约");
        // 同一行文字每次刷新都是同一个 id：快照覆盖而不是新建
        let again = goal_state(&status_with_goal("收掉契约"), None).expect("goal snapshot");
        assert_eq!(goal.id, again.id);
        // 改一行字就是新目标
        let next = goal_state(&status_with_goal("换个目标"), None).expect("goal snapshot");
        assert_ne!(goal.id, next.id);
        // 老宿主没有账目，进度留空
        assert!(goal.progress.is_none());
    }

    #[test]
    fn the_host_ledger_becomes_budget_progress() {
        let goal = goal_state(
            &status_with_phase("收掉契约", "running", Some(runtime(None, None))),
            None,
        )
        .expect("goal snapshot");
        assert_eq!(goal.phase, GoalPhase::Active);
        assert_eq!(
            goal.progress,
            Some(GoalProgress::Budget {
                tokens_used: 12_300,
                token_budget: None,
                time_used_s: Some(252),
            })
        );
    }

    #[test]
    fn a_user_pause_reads_as_paused_not_blocked() {
        // 用户按 /goal pause 时宿主记 blocked + manual，词面是受阻、语义是暂停
        let goal = goal_state(
            &status_with_phase("收掉契约", "blocked", Some(runtime(Some("manual"), None))),
            None,
        )
        .expect("goal snapshot");
        assert_eq!(goal.phase, GoalPhase::Paused);
        assert_eq!(goal.reason.as_deref(), Some("paused by user"));
    }

    #[test]
    fn a_host_block_keeps_the_reason_it_has() {
        let goal = goal_state(
            &status_with_phase(
                "收掉契约",
                "blocked",
                Some(runtime(Some("goal_stuck"), Some("测试一直没有通过"))),
            ),
            None,
        )
        .expect("goal snapshot");
        assert_eq!(goal.phase, GoalPhase::Blocked);
        assert_eq!(
            goal.reason.as_deref(),
            Some("the goal stopped making progress: 测试一直没有通过")
        );
    }

    #[test]
    fn a_budget_pause_does_not_reuse_the_last_continuation_reason() {
        // lastReason 还是上一轮的话；停因是预算，不能把旧话当成本次原因
        let goal = goal_state(
            &status_with_phase(
                "收掉契约",
                "blocked",
                Some(runtime(Some("budget_spend"), Some("继续下一步"))),
            ),
            None,
        )
        .expect("goal snapshot");
        assert_eq!(goal.phase, GoalPhase::Blocked);
        assert_eq!(goal.reason.as_deref(), Some("the token budget was spent"));
    }

    #[test]
    fn a_blocked_goal_without_a_reason_falls_back_to_its_cause() {
        let goal = goal_state(
            &status_with_phase(
                "收掉契约",
                "blocked",
                Some(runtime(Some("budget_spend"), None)),
            ),
            None,
        )
        .expect("goal snapshot");
        assert_eq!(goal.phase, GoalPhase::Blocked);
        assert_eq!(goal.reason.as_deref(), Some("the token budget was spent"));
    }

    #[test]
    fn a_stopped_goal_stays_visible_as_paused() {
        let goal = goal_state(
            &status_with_phase("收掉契约", "stopped", Some(runtime(None, None))),
            None,
        )
        .expect("goal snapshot");
        assert_eq!(goal.phase, GoalPhase::Paused);
        assert!(goal.reason.is_none());
    }

    #[test]
    fn a_completed_goal_reuses_the_last_objective() {
        let previous = goal_state(
            &status_with_phase("收掉契约", "running", Some(runtime(None, None))),
            None,
        )
        .expect("goal snapshot");
        // 宿主完成时把正文与账目一起清掉，只剩状态
        let done = goal_state(&status_with_phase("", "complete", None), Some(&previous))
            .expect("completed snapshot");
        assert_eq!(done.id, previous.id);
        assert_eq!(done.objective, "收掉契约");
        assert_eq!(done.phase, GoalPhase::Complete);
        // 账目跟着上一份快照保留，弹窗还能看到完成时用了多少
        assert_eq!(done.progress, previous.progress);
    }

    #[test]
    fn completion_without_a_previous_snapshot_clears() {
        // 适配器重启后新 attach 拿不到正文，也就补不出完成态
        assert!(goal_state(&status_with_phase("", "complete", None), None).is_none());
    }

    #[test]
    fn an_empty_goal_line_clears_the_snapshot() {
        let previous = goal_state(&status_with_goal("收掉契约"), None).expect("goal snapshot");
        assert!(goal_state(&status_with_goal(""), None).is_none());
        assert!(goal_state(&status_with_goal("   "), Some(&previous)).is_none());
        // 状态行里不再重复目标：它已经升成快照
        assert!(
            status_fields(&status_with_goal("收掉契约"))
                .iter()
                .all(|field| field.id != "goal")
        );
    }

    #[tokio::test]
    async fn maps_runtime_and_status_to_session_meta() {
        let runtime = RuntimeView {
            id: "r1".into(),
            root: "C:\\work".into(),
            name: "fallback".into(),
            session_path: None,
            read_only: false,
        };
        let status = RuntimeStatus {
            label: "demo".into(),
            running: true,
            effort: Some("high".into()),
            model_ref: Some("deepseek".into()),
            workspace_root: "C:\\work".into(),
            cwd: "C:\\work".into(),
            session_path: None,
            preset: "balanced".into(),
            tool_approval_mode: "ask".into(),
            goal: String::new(),
            goal_status: String::new(),
            goal_runtime: None,
            used: 10,
            window: 100,
            cache_hit: 1,
            cache_miss: 2,
        };
        let session = map_session(runtime, Some(status)).await;
        assert_eq!(session.id.as_str(), "r1");
        assert_eq!(session.title, "demo");
        assert_eq!(session.status, SessionStatus::Working);
        assert_eq!(session.model.as_deref(), Some("deepseek"));
        assert_eq!(session.effort.as_deref(), Some("high"));

        let runtime = RuntimeView {
            id: "r2".into(),
            root: "C:\\work".into(),
            name: "fallback".into(),
            session_path: None,
            read_only: false,
        };
        let session = map_session(runtime, None).await;
        assert_eq!(session.title, "fallback");
        assert_eq!(session.status, SessionStatus::Error);
    }

    #[tokio::test]
    async fn map_session_prefers_workspace_root_over_session_dir() {
        let runtime = RuntimeView {
            id: "r1".into(),
            root: "C:\\ws".into(),
            name: "pane".into(),
            session_path: None,
            read_only: false,
        };
        let status: RuntimeStatus = serde_json::from_value(serde_json::json!({
            "label": "",
            "running": false,
            "cwd": "C:\\Users\\r\\AppData\\Roaming\\reasonix\\sessions",
            "workspaceRoot": "C:\\ws"
        }))
        .unwrap();
        let meta = map_session(runtime, Some(status)).await;
        assert_eq!(meta.cwd.as_deref(), Some("C:\\ws"));
    }

    #[tokio::test]
    async fn probe_tracks_the_listener() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let origin = format!("http://{}", listener.local_addr().expect("addr"));
        let client = Client::new(Endpoint {
            origin,
            token: Zeroizing::new("secret".into()),
            pid: None,
        })
        .expect("client");
        assert!(client.alive().await);
        drop(listener);
        assert!(!client.alive().await);
    }

    #[test]
    fn client_accepts_a_loopback_endpoint() {
        let endpoint = Endpoint {
            origin: "http://127.0.0.1:5281".into(),
            token: Zeroizing::new("secret".into()),
            pid: None,
        };
        assert!(Client::new(endpoint).is_ok());
    }
}
