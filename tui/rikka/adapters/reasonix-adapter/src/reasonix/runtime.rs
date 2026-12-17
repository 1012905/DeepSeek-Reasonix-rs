use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use tokio::sync::Mutex as AsyncMutex;
use tokio::sync::mpsc::{self, UnboundedSender};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use crate::blobs::BlobStore;
use crate::host::Endpoint;
use crate::process;
use crate::protocol::{
    AdapterEvent, AttachHistory, BlobRef, EffortSetParams, EventNotification, ModelSetParams,
    ModelsListResult, PermissionSetParams, PromptDelivery, PromptParams, PromptResult,
    RequestCancelReason, Seq, SessionAttachParams, SessionCompactParams, SessionCreateParams,
    SessionCreateResult, SessionForkParams, SessionForkResult, SessionId, SessionInterruptParams,
    SessionMeta, SessionRewindParams, SessionStatus, TurnId, UiDismissParams, UiRequest,
    UiResponseParams,
};

use serde_json::Value;

use super::Error;
use super::client::{
    Client, History, SessionBinding, goal_state, map_session, permission_state, status_fields,
};
use super::event_sink::EventSink;
use super::projection::{
    PendingRequest, ProjectionState, fold_history, map_live, map_subagents, map_todos, now_ms,
    turn_index,
};
use super::sse;
use super::wire::{RuntimeStatus, SubagentRun, TodoWire};

/// `session.attach` 未给 limit 时的页大小
const DEFAULT_ATTACH_LIMIT: u32 = 200;
const MAX_ATTACH_LIMIT: u32 = 500;
const REBUILD_ATTEMPTS: u32 = 3;
/// 接管时等旧 host 自己退出的上限；超时就结束进程，别让新 host 等 lease。
const OLD_HOST_EXIT_WAIT: Duration = Duration::from_secs(2);

struct Subscription {
    shutdown: CancellationToken,
    task: JoinHandle<()>,
    refresh: JoinHandle<()>,
}

struct RebuildData {
    meta: SessionMeta,
    status: Option<RuntimeStatus>,
    watermark: u64,
    history: History,
    todos: Vec<TodoWire>,
    subagents: Vec<SubagentRun>,
}

pub struct Runtime {
    client: Client,
    shutdown: CancellationToken,
    states: Arc<Mutex<HashMap<String, ProjectionState>>>,
    subscriptions: Arc<AsyncMutex<HashMap<String, Subscription>>>,
    lifecycle: Arc<AsyncMutex<()>>,
    event_sink: EventSink,
    gap_tx: UnboundedSender<String>,
    gap_handle: JoinHandle<()>,
    /// 提前停订阅时记下要重建的会话：rebind 不能只看当前 subscriptions。
    rebuild_sessions: Vec<String>,
    /// 分叉出来、还没 attach 的会话：源会话已知的附件引用先存着，折叠历史时带进去
    fork_attachment_refs: Mutex<HashMap<String, Vec<(String, BlobRef)>>>,
    /// 旧 host 的收尾任务：等它退出或到点结束，再让新 host 打开会话。
    lease_release: Option<JoinHandle<bool>>,
}

fn approval_verdict(value: &Value) -> (bool, bool, bool) {
    let choice = value
        .as_str()
        .or_else(|| value.get("option").and_then(Value::as_str))
        .unwrap_or("deny");
    match choice {
        "allow" | "once" => (true, false, false),
        "session" => (true, true, false),
        "persist" | "always" => (true, true, true),
        _ => (false, false, false),
    }
}

fn selected_value(value: &Value) -> Vec<String> {
    if let Some(option) = value.as_str() {
        vec![option.to_owned()]
    } else if let Some(option) = value.get("option").and_then(Value::as_str) {
        vec![option.to_owned()]
    } else if let Some(values) = value.as_array() {
        values
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect()
    } else {
        Vec::new()
    }
}

fn form_answers(value: &Value) -> Value {
    let Some(values) = value.as_object() else {
        return serde_json::json!([]);
    };
    let answers = values
        .iter()
        .map(|(question, value)| {
            let mut answer = serde_json::Map::new();
            answer.insert("QuestionID".into(), Value::String(question.clone()));
            answer.insert("Selected".into(), serde_json::json!(selected_value(value)));
            if value.is_object() {
                answer.insert("Value".into(), value.clone());
            }
            Value::Object(answer)
        })
        .collect::<Vec<_>>();
    serde_json::json!(answers)
}

/// 给带截止时间的请求挂一个收尾定时器；请求先被应答或取消时它只做一次查空
fn arm_request_expiry(
    session: &SessionId,
    request: &UiRequest,
    states: Arc<Mutex<HashMap<String, ProjectionState>>>,
    event_sink: EventSink,
) {
    let Some(expires_at_ms) = request.expires_at_ms else {
        return;
    };
    let deadline = Duration::from_millis(expires_at_ms.saturating_sub(now_ms()));
    let request_id = request.id.clone();
    let session = session.clone();
    tokio::spawn(async move {
        tokio::time::sleep(deadline).await;
        let notifications = {
            let mut states = states.lock().unwrap_or_else(|error| error.into_inner());
            let Some(state) = states.get_mut(session.as_str()) else {
                return;
            };
            if state.take_pending(&request_id).is_none() {
                return;
            }
            let mut notifications = vec![state.notification(AdapterEvent::RequestCancelled {
                session: session.clone(),
                request: request_id,
                reason: RequestCancelReason::Timeout,
            })];
            if let Some(status) = state.restore_status() {
                notifications.push(status);
            }
            notifications
        };
        for notification in notifications {
            event_sink.emit(notification);
        }
    });
}

/// 附件引用拼在正文尾部：宿主按 `@路径` 把图挂到这一条输入上
fn with_references(text: &str, references: &[String]) -> String {
    let references = references.join(" ");
    if text.trim().is_empty() {
        references
    } else {
        format!("{} {}", text.trim_end(), references)
    }
}

/// 串行刷新会话快照；触发器容量只有 1，刷新期间的新信号最多留一个
async fn refresh_loop(
    mut todo_rx: mpsc::Receiver<()>,
    mut status_rx: mpsc::Receiver<()>,
    shutdown: CancellationToken,
    client: Client,
    runtime_id: String,
    states: Arc<Mutex<HashMap<String, ProjectionState>>>,
    event_sink: EventSink,
) {
    loop {
        tokio::select! {
            _ = shutdown.cancelled() => return,
            Some(()) = todo_rx.recv() => {
                while todo_rx.try_recv().is_ok() {}
                let todos = tokio::select! {
                    _ = shutdown.cancelled() => return,
                    result = client.todos(&runtime_id) => result,
                };
                let Ok(todos) = todos else {
                    continue;
                };
                let notification = {
                    let mut states = states.lock().unwrap_or_else(|error| error.into_inner());
                    let state = states.entry(runtime_id.clone()).or_default();
                    state.notification(AdapterEvent::Todos {
                        session: SessionId::new(runtime_id.clone()),
                        todos: map_todos(todos),
                    })
                };
                event_sink.emit(notification);
            }
            Some(()) = status_rx.recv() => {
                while status_rx.try_recv().is_ok() {}
                let status = tokio::select! {
                    _ = shutdown.cancelled() => return,
                    result = client.status(&runtime_id) => result,
                };
                let Ok(status) = status else {
                    continue;
                };
                let notifications = {
                    let mut states = states.lock().unwrap_or_else(|error| error.into_inner());
                    let session = SessionId::new(runtime_id.clone());
                    let state = states.entry(runtime_id.clone()).or_default();
                    let goal = goal_state(&status, state.goal());
                    let mut events =
                        state.apply_status_snapshot(&session, status_fields(&status), goal);
                    // 权限档位也跟这次 /status 对齐：宿主自己改档时状态行不能停在旧值
                    events.extend(
                        state.adopt_permission(permission_state(&status.tool_approval_mode)),
                    );
                    events
                };
                for notification in notifications {
                    event_sink.emit(notification);
                }
            }
        }
    }
}

impl Runtime {
    pub async fn connect(endpoint: Endpoint, event_sink: EventSink) -> Result<Self, Error> {
        let client = Client::new(endpoint)?;
        client.runtimes().await?;
        let shutdown = CancellationToken::new();
        let states = Arc::new(Mutex::new(HashMap::new()));
        let subscriptions = Arc::new(AsyncMutex::new(HashMap::new()));
        let lifecycle = Arc::new(AsyncMutex::new(()));
        let (gap_tx, gap_rx) = mpsc::unbounded_channel();
        event_sink.on_overflow(gap_tx.clone());
        let gap_handle = tokio::spawn(gap_loop(
            gap_rx,
            shutdown.clone(),
            client.clone(),
            states.clone(),
            subscriptions.clone(),
            lifecycle.clone(),
            event_sink.clone(),
            gap_tx.clone(),
        ));
        Ok(Self {
            client,
            shutdown,
            states,
            subscriptions,
            lifecycle,
            event_sink,
            gap_tx,
            gap_handle,
            rebuild_sessions: Vec::new(),
            fork_attachment_refs: Mutex::new(HashMap::new()),
            lease_release: None,
        })
    }

    pub async fn list_sessions(&self) -> Result<Vec<SessionMeta>, Error> {
        self.client.list_sessions().await
    }

    pub async fn list_models(&self) -> Result<ModelsListResult, Error> {
        let models = self.client.models().await?;
        Ok(ModelsListResult { models })
    }

    fn session_snapshot_events(
        &self,
        session: &SessionId,
        meta: SessionMeta,
        status: Option<RuntimeStatus>,
    ) -> Vec<EventNotification> {
        let mut states = self
            .states
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let state = states.entry(session.as_str().to_owned()).or_default();
        let meta = state.adopt_meta(meta);
        let mut events = vec![state.notification(AdapterEvent::SessionUpdated { meta })];
        if let Some(status) = status {
            let goal = goal_state(&status, state.goal());
            events.extend(state.apply_status_snapshot(session, status_fields(&status), goal));
        }
        events
    }

    pub async fn set_model(&self, params: &ModelSetParams) -> Result<(), Error> {
        self.client
            .set_model(params.session.as_str(), &params.model)
            .await?;
        let (meta, status) = self
            .client
            .session_snapshot(params.session.as_str())
            .await?;
        for notification in self.session_snapshot_events(&params.session, meta, status) {
            self.event_sink.emit(notification);
        }
        Ok(())
    }

    pub async fn set_effort(&self, params: &EffortSetParams) -> Result<(), Error> {
        self.client
            .set_effort(params.session.as_str(), &params.effort)
            .await?;
        let (meta, status) = self
            .client
            .session_snapshot(params.session.as_str())
            .await?;
        for notification in self.session_snapshot_events(&params.session, meta, status) {
            self.event_sink.emit(notification);
        }
        Ok(())
    }

    pub async fn set_permission(&self, params: &PermissionSetParams) -> Result<(), Error> {
        self.client
            .set_tool_approval_mode(params.session.as_str(), &params.mode)
            .await?;
        let (meta, status) = self
            .client
            .session_snapshot(params.session.as_str())
            .await?;
        for notification in self.session_snapshot_events(&params.session, meta, status) {
            self.event_sink.emit(notification);
        }
        Ok(())
    }

    pub async fn set_goal(&self, session: &SessionId, objective: &str) -> Result<(), Error> {
        self.client.set_goal(session.as_str(), objective).await?;
        self.refresh_session(session).await;
        Ok(())
    }

    pub async fn pause_goal(&self, session: &SessionId) -> Result<(), Error> {
        if !self.client.pause_goal(session.as_str()).await? {
            return Err(Error::Refused {
                status: None,
                message: "there is no running goal to pause".into(),
            });
        }
        self.refresh_session(session).await;
        Ok(())
    }

    pub async fn resume_goal(&self, session: &SessionId) -> Result<(), Error> {
        if !self.client.resume_goal(session.as_str()).await? {
            return Err(Error::Refused {
                status: None,
                message: "there is no paused goal to resume".into(),
            });
        }
        self.refresh_session(session).await;
        Ok(())
    }

    pub async fn clear_goal(&self, session: &SessionId) -> Result<(), Error> {
        {
            let states = self
                .states
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            let has_goal = states
                .get(session.as_str())
                .is_some_and(|state| state.goal().is_some());
            if !has_goal {
                return Err(Error::Refused {
                    status: None,
                    message: "there is no goal to clear".into(),
                });
            }
        }
        self.client.set_goal(session.as_str(), "").await?;
        self.refresh_session(session).await;
        Ok(())
    }

    /// 目标控制已经落到宿主，快照刷不到只降级：别把一次生效的设置判成失败
    async fn refresh_session(&self, session: &SessionId) {
        match self.client.session_snapshot(session.as_str()).await {
            Ok((meta, status)) => {
                for notification in self.session_snapshot_events(session, meta, status) {
                    self.event_sink.emit(notification);
                }
            }
            Err(error) => tracing::warn!(
                session = session.as_str(),
                %error,
                "goal control applied but the snapshot could not be refreshed"
            ),
        }
    }

    pub async fn compact(&self, params: &SessionCompactParams) -> Result<(), Error> {
        if params.delivery == PromptDelivery::Interrupt {
            self.client.cancel(params.session.as_str()).await?;
        }
        self.client.compact(params.session.as_str()).await
    }

    /// 对话回退：只删对话，不动文件。壳传的 `at` 就是投影里的
    /// `turn:<msgIndex>`，宿主 checkpoints 的 `msgIndex` 是同一个下标，
    /// 用它换出宿主回合号再走 prepare/commit
    pub async fn rewind(&self, params: &SessionRewindParams) -> Result<(), Error> {
        let _lifecycle = self.lifecycle.lock().await;
        let session = params.session.as_str();
        let boundary = turn_index(&params.at)
            .ok_or_else(|| Error::InvalidParam(format!("unknown turn `{}`", params.at.as_str())))?;
        {
            let states = self
                .states
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            let state = states
                .get(session)
                .ok_or_else(|| Error::InvalidParam("session is not attached".into()))?;
            if !state.is_folded() {
                return Err(Error::InvalidParam(
                    "session history is not fully loaded".into(),
                ));
            }
            if state.has_pending() || state.current_turn().is_some() {
                return Err(Error::InvalidParam(
                    "cannot rewind while the session is running".into(),
                ));
            }
            if !state.has_meta() {
                return Err(Error::InvalidParam("session is not attached".into()));
            }
        }
        let preflight = self.client.status(session).await?;
        if preflight.running {
            return Err(Error::InvalidParam(
                "cannot rewind while the session is running".into(),
            ));
        }
        let checkpoints = self.client.checkpoints(session).await?;
        let turn = checkpoints
            .iter()
            .filter(|checkpoint| checkpoint.msg_index == boundary && checkpoint.turn >= 0)
            .map(|checkpoint| checkpoint.turn)
            .min()
            .ok_or_else(|| {
                Error::InvalidParam(format!(
                    "turn `{}` has no checkpoint and cannot be rewound",
                    params.at.as_str()
                ))
            })?;
        let plan = self
            .client
            .prepare_rewind(session, turn, "conversation")
            .await?;
        if plan.turn != turn {
            return Err(Error::InvalidParam(
                "the host prepared a rewind for a different turn".into(),
            ));
        }
        if !plan.can_conversation {
            return Err(Error::Refused {
                status: None,
                message: if plan.disabled_reason.is_empty() {
                    "conversation rewind is unavailable for this turn".into()
                } else {
                    plan.disabled_reason
                },
            });
        }
        if plan.requires_confirmation {
            return Err(Error::InvalidParam(
                "rewind requires a confirmation this adapter cannot show".into(),
            ));
        }
        let result = match self.client.commit_rewind(session, &plan.plan_id).await {
            Ok(result) => result,
            Err(error) => {
                // 传输中断或 5xx 也可能会话已经改完、只是 Snapshot 失败：
                // 重拉历史，别让投影停在宿主已经不认的旧对话上
                if error.maybe_applied() {
                    let _ = self.gap_tx.send(session.to_owned());
                }
                return Err(error);
            }
        };
        if !result.ok || !result.conversation_ok {
            return Err(Error::Refused {
                status: None,
                message: if result.error.is_empty() {
                    "the host did not apply the rewind".into()
                } else {
                    result.error
                },
            });
        }
        // context/cache 跟着对话走，前置快照已经过期。取不到就退回它，
        // 别让一次状态查询把已经落盘的回退变成失败
        let status = match self.client.status(session).await {
            Ok(status) => status,
            Err(error) => {
                tracing::warn!(%error, "rewind status refresh failed");
                preflight
            }
        };
        {
            let mut states = self
                .states
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            let Some(state) = states.get_mut(session) else {
                return Err(Error::InvalidParam("session is not attached".into()));
            };
            let notifications = state.rewind(
                &params.session,
                &params.at,
                boundary,
                status_fields(&status),
            );
            // 持着会话锁投递，别让 live 帧插到截断和 session_rewound 之间
            for notification in notifications {
                self.event_sink.emit(notification);
            }
        }
        Ok(())
    }

    /// 分叉：把 `at` 回合末尾（含该回合）之前复制成新会话，源会话不动。
    /// 不要求空闲：运行中的会话仍可分叉更早的已完成回合，正在跑的回合
    /// 由宿主拒绝；`at` 仍是 `turn:<msgIndex>`，用 checkpoints 换宿主回合号
    pub async fn fork(&self, params: &SessionForkParams) -> Result<SessionForkResult, Error> {
        let _lifecycle = self.lifecycle.lock().await;
        let session = params.session.as_str();
        let boundary = turn_index(&params.at)
            .ok_or_else(|| Error::InvalidParam(format!("unknown turn `{}`", params.at.as_str())))?;
        let (source, source_refs) = {
            let states = self
                .states
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            let state = states
                .get(session)
                .ok_or_else(|| Error::InvalidParam("session is not attached".into()))?;
            if !state.has_meta() {
                return Err(Error::InvalidParam("session is not attached".into()));
            }
            (
                state
                    .meta()
                    .cloned()
                    .ok_or_else(|| Error::InvalidParam("session is not attached".into()))?,
                state.attachment_refs(),
            )
        };
        let checkpoints = self.client.checkpoints(session).await?;
        let turn = checkpoints
            .iter()
            .filter(|checkpoint| checkpoint.msg_index == boundary && checkpoint.turn >= 0)
            .map(|checkpoint| checkpoint.turn)
            .min()
            .ok_or_else(|| {
                Error::InvalidParam(format!(
                    "turn `{}` has no checkpoint and cannot be forked",
                    params.at.as_str()
                ))
            })?;
        let title = source.title.trim();
        let name = if title.is_empty() {
            "fork".to_owned()
        } else {
            format!("{title} · fork")
        };
        let root = source
            .cwd
            .clone()
            .filter(|root| !root.is_empty())
            .or_else(|| {
                self.client
                    .session_bindings()
                    .into_iter()
                    .find_map(|(id, binding)| (id == session).then_some(binding.root))
            })
            .unwrap_or_default();
        let path = self.client.branch_at(session, turn, &name).await?;
        self.client.remember_session_root(&path, &root);
        if !source_refs.is_empty() {
            self.fork_attachment_refs
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .insert(path.clone(), source_refs);
        }
        Ok(SessionForkResult {
            session: SessionMeta {
                id: SessionId::new(path),
                title: name,
                cwd: (!root.is_empty()).then_some(root),
                status: SessionStatus::Idle,
                updated_at_ms: now_ms(),
                model: source.model,
                agent: source.agent,
                effort: source.effort,
                permission: source.permission,
            },
        })
    }

    pub async fn respond_request(&self, params: &UiResponseParams) -> Result<(), Error> {
        let pending = {
            let states = self
                .states
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            states
                .get(params.session.as_str())
                .and_then(|state| state.pending_request(&params.request))
                .ok_or_else(|| Error::Status {
                    status: 404,
                    body: "request not found".into(),
                    code: Some("request.not_found".into()),
                })?
        };
        match pending {
            PendingRequest::Approval => {
                let (allow, session, persist) = approval_verdict(&params.value);
                self.client
                    .approve(
                        params.session.as_str(),
                        params.request.as_str(),
                        allow,
                        session,
                        persist,
                    )
                    .await?;
            }
            PendingRequest::Question { question_id } => {
                let selected = selected_value(&params.value);
                let answers = serde_json::json!([{
                    "QuestionID": question_id,
                    "Selected": selected,
                }]);
                self.client
                    .answer(
                        params.session.as_str(),
                        params.request.as_str(),
                        Some(answers),
                        false,
                    )
                    .await?;
            }
            PendingRequest::Form => {
                let answers = form_answers(&params.value);
                self.client
                    .answer(
                        params.session.as_str(),
                        params.request.as_str(),
                        Some(answers),
                        false,
                    )
                    .await?;
            }
        }
        let notifications = {
            let mut states = self
                .states
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            let state = states
                .entry(params.session.as_str().to_owned())
                .or_default();
            let mut notifications = Vec::new();
            if state.take_pending(&params.request).is_some() {
                notifications.push(state.notification(AdapterEvent::RequestResolved {
                    session: params.session.clone(),
                    request: params.request.clone(),
                    value: params.value.clone(),
                }));
                if let Some(status) = state.restore_status() {
                    notifications.push(status);
                }
            }
            notifications
        };
        for notification in notifications {
            self.event_sink.emit(notification);
        }
        Ok(())
    }

    /// 用户放弃请求：审批按拒绝处理；问卷与表单按宿主协议提交空答案并当作取消
    pub async fn dismiss_request(&self, params: &UiDismissParams) -> Result<(), Error> {
        let pending = {
            let states = self
                .states
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            states
                .get(params.session.as_str())
                .and_then(|state| state.pending_request(&params.request))
                .ok_or_else(|| Error::Status {
                    status: 404,
                    body: "request not found".into(),
                    code: Some("request.not_found".into()),
                })?
        };
        let mut resolved_with_deny = false;
        match pending {
            PendingRequest::Approval => {
                self.client
                    .approve(
                        params.session.as_str(),
                        params.request.as_str(),
                        false,
                        false,
                        false,
                    )
                    .await?;
                resolved_with_deny = true;
            }
            PendingRequest::Question { .. } | PendingRequest::Form => {
                // 宿主 404 说明请求已经不在；其它失败保留 pending，让壳可以重试
                if let Err(error) = self
                    .client
                    .answer(
                        params.session.as_str(),
                        params.request.as_str(),
                        Some(serde_json::json!([])),
                        false,
                    )
                    .await
                    && !matches!(&error, Error::Status { status: 404, .. })
                {
                    return Err(error);
                }
            }
        }
        let notifications = {
            let mut states = self
                .states
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            let state = states
                .entry(params.session.as_str().to_owned())
                .or_default();
            let mut notifications = Vec::new();
            if state.take_pending(&params.request).is_some() {
                let event = if resolved_with_deny {
                    AdapterEvent::RequestResolved {
                        session: params.session.clone(),
                        request: params.request.clone(),
                        value: Value::String("deny".into()),
                    }
                } else {
                    AdapterEvent::RequestCancelled {
                        session: params.session.clone(),
                        request: params.request.clone(),
                        reason: RequestCancelReason::Dismissed,
                    }
                };
                notifications.push(state.notification(event));
                if let Some(status) = state.restore_status() {
                    notifications.push(status);
                }
            }
            notifications
        };
        for notification in notifications {
            self.event_sink.emit(notification);
        }
        Ok(())
    }

    pub async fn create_session(
        &self,
        params: &SessionCreateParams,
    ) -> Result<SessionCreateResult, Error> {
        let runtime = self.client.create_runtime(params).await?;
        let status = self.client.status(&runtime.id).await.ok();
        let mut session = map_session(runtime, status).await;
        if let Some(effort) = params
            .effort
            .as_deref()
            .filter(|effort| !effort.is_empty() && *effort != crate::protocol::DEFAULT_EFFORT)
        {
            // 会话已经建好：effort 或刷新快照失败只降级，不把整个 create 判失败
            match self.client.set_effort(session.id.as_str(), effort).await {
                Ok(()) => match self.client.session_snapshot(session.id.as_str()).await {
                    Ok((snapshot, _)) => session = snapshot,
                    Err(error) => tracing::warn!(
                        session = session.id.as_str(),
                        %error,
                        "session created but its snapshot could not be refreshed"
                    ),
                },
                Err(error) if matches!(&error, Error::Status { status: 404, .. }) => {
                    return Err(error);
                }
                Err(error) => tracing::warn!(
                    session = session.id.as_str(),
                    %effort,
                    %error,
                    "session created without the requested effort"
                ),
            }
        }
        {
            let mut states = self
                .states
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            states
                .entry(session.id.as_str().to_owned())
                .or_default()
                .adopt_meta(session.clone());
        }
        Ok(SessionCreateResult { session })
    }

    pub async fn attach(&self, params: &SessionAttachParams) -> Result<AttachHistory, Error> {
        let _lifecycle = self.lifecycle.lock().await;
        let session = params.session.as_str();
        let limit = match params.limit {
            Some(0) => {
                return Err(Error::InvalidParam(
                    "limit must be greater than zero".into(),
                ));
            }
            Some(limit) => limit.min(MAX_ATTACH_LIMIT),
            None => DEFAULT_ATTACH_LIMIT,
        };
        let after = params
            .cursor
            .as_deref()
            .map(|cursor| {
                cursor
                    .parse::<u64>()
                    .map_err(|_| Error::Cursor(cursor.to_owned()))
            })
            .transpose()?;
        let (mut meta, status) = self.client.session_snapshot(session).await?;
        let close_tail = !matches!(meta.status, SessionStatus::Working);
        meta = {
            let mut states = self
                .states
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            states
                .entry(session.to_owned())
                .or_default()
                .adopt_meta(meta)
        };
        let folded = {
            let states = self
                .states
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            states.get(session).is_some_and(ProjectionState::is_folded)
        };
        if !folded {
            let watermark = self.client.replay(session, None).await?.watermark;
            let history = self.client.history(session).await?;
            let (todos, subagents) =
                tokio::join!(self.client.todos(session), self.client.subagents(session),);
            // 分叉时从源会话抄来的 `@ref` → 引用，折叠历史前先带上
            let seeded = self
                .fork_attachment_refs
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .remove(session);
            {
                let mut states = self
                    .states
                    .lock()
                    .unwrap_or_else(|error| error.into_inner());
                let state = states.entry(session.to_owned()).or_default();
                if let Some(refs) = seeded {
                    state.seed_attachment_refs(refs);
                }
                fold_history(
                    &params.session,
                    &history.messages,
                    history.turn_started_at,
                    close_tail,
                    state,
                );
                let goal = status
                    .as_ref()
                    .and_then(|status| goal_state(status, state.goal()));
                state.replay_snapshot(
                    &params.session,
                    map_todos(todos.unwrap_or_default()),
                    map_subagents(subagents.unwrap_or_default()),
                    status.as_ref().map(status_fields).unwrap_or_default(),
                    goal,
                );
            }
            self.ensure_subscription(session, Some(watermark)).await;
        } else {
            self.ensure_subscription(session, None).await;
        }
        let (events, next_cursor) = {
            let states = self
                .states
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            let state = states
                .get(session)
                .expect("attach leaves the projection state in place");
            state.page(after, limit as usize)
        };
        Ok(AttachHistory {
            session: meta,
            events,
            next_cursor,
        })
    }

    pub async fn prompt(
        &self,
        params: &PromptParams,
        blobs: &BlobStore,
    ) -> Result<PromptResult, Error> {
        // 宿主只认正文：附件先落它的盘，再把 `@ref` 拼到原话后面
        let references = if params.attachments.is_empty() {
            Vec::new()
        } else {
            let mut references = Vec::with_capacity(params.attachments.len());
            for attachment in &params.attachments {
                let bytes = blobs
                    .resolve(attachment)
                    .map_err(|message| Error::Refused {
                        status: None,
                        message,
                    })?;
                references.push(
                    self.client
                        .upload_attachment(&attachment.mime, bytes)
                        .await?,
                );
            }
            references
        };
        let submitted = if references.is_empty() {
            params.text.clone()
        } else {
            with_references(&params.text, &references)
        };
        // 回显可能比应答先到：`@ref` → 引用的对应关系要在 submit 之前落好
        if !params.attachments.is_empty() {
            let mut states = self
                .states
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            let state = states
                .entry(params.session.as_str().to_owned())
                .or_default();
            for (reference, attachment) in references.iter().zip(&params.attachments) {
                state.remember_attachment_ref(reference, attachment);
            }
        }
        self.client
            .prompt(params.session.as_str(), &submitted, params.delivery)
            .await?;
        // 回执里的 turn 只是尽力而为：新回合的 id 由流里 `turn_started` 的 msgIndex 决定，
        // 壳不消费这个字段
        let turn = {
            let states = self
                .states
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            states
                .get(params.session.as_str())
                .and_then(ProjectionState::current_turn)
                .unwrap_or_else(|| {
                    TurnId::new(format!(
                        "turn:{}:{}",
                        params.session.as_str(),
                        SystemTime::now()
                            .duration_since(UNIX_EPOCH)
                            .unwrap_or_default()
                            .as_nanos()
                    ))
                })
        };
        Ok(PromptResult { turn })
    }

    /// 会话是否已经附着：`blob.put` 只收已知会话的附件
    pub fn has_session(&self, session: &crate::protocol::SessionId) -> bool {
        self.states
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .contains_key(session.as_str())
    }

    pub async fn interrupt(&self, params: &SessionInterruptParams) -> Result<(), Error> {
        let session = params.session.as_str();
        self.client.cancel(session).await?;
        if !params.keep_queue {
            self.clear_queued_inbox(session).await;
        }
        let notifications = {
            let mut states = self
                .states
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            let Some(state) = states.get_mut(session) else {
                return Ok(());
            };
            let pending = state.take_all_pending();
            let mut notifications = pending
                .into_iter()
                .map(|request| {
                    state.notification(AdapterEvent::RequestCancelled {
                        session: params.session.clone(),
                        request,
                        reason: RequestCancelReason::Superseded,
                    })
                })
                .collect::<Vec<_>>();
            if let Some(status) = state.restore_status() {
                notifications.push(status);
            }
            notifications
        };
        for notification in notifications {
            self.event_sink.emit(notification);
        }
        Ok(())
    }

    /// 打断并清空排队：宿主的 inbox 与执行分离，cancel 不会带走待投递项。
    /// 只删 `queued`，steer 已被当前回合收下；宿主没有 inbox 接口时静默跳过
    async fn clear_queued_inbox(&self, session: &str) {
        let Ok(items) = self.client.inbox_items(session).await else {
            return;
        };
        for item in items {
            if item.state != "queued" {
                continue;
            }
            if let Err(error) = self.client.delete_inbox_item(session, &item.id).await {
                tracing::warn!(%error, id = %item.id, "delete inbox item failed");
            }
        }
    }

    pub fn pause_flow(&self, session: &SessionId) {
        self.event_sink.pause(session);
    }

    pub async fn resume_flow(&self, session: &SessionId) -> Result<(), Error> {
        self.event_sink.resume(session);
        Ok(())
    }

    /// 确保会话有一条存活的 SSE 订阅；已有在跑的任务时不再重连
    async fn ensure_subscription(&self, runtime_id: &str, last_event_id: Option<u64>) {
        let stale = {
            let mut subscriptions = self.subscriptions.lock().await;
            if subscriptions
                .get(runtime_id)
                .is_some_and(|subscription| !subscription.task.is_finished())
            {
                return;
            }
            subscriptions.remove(runtime_id)
        };
        if let Some(stale) = stale {
            stale.shutdown.cancel();
            let _ = stale.task.await;
            let _ = stale.refresh.await;
        }

        let subscription = spawn_subscription(
            self.client.clone(),
            runtime_id.to_owned(),
            last_event_id,
            self.states.clone(),
            self.event_sink.clone(),
            self.gap_tx.clone(),
            self.shutdown.clone(),
        )
        .await;
        self.subscriptions
            .lock()
            .await
            .insert(runtime_id.to_owned(), subscription);
    }

    pub async fn shutdown(&mut self) {
        self.shutdown.cancel();
        self.stop_subscriptions().await;
    }

    pub fn endpoint(&self) -> &Endpoint {
        self.client.endpoint()
    }

    pub(crate) fn client(&self) -> &Client {
        &self.client
    }

    /// 旧 host 的 listener 已关：先停掉自己的 SSE，别让它的 `Shutdown`
    /// 等我们；同时在后台等旧进程退出（超时强制结束），给新 host 腾出
    /// 会话 lease。rebind 打开会话前会等这个后台任务。
    pub async fn detach_host(&mut self) {
        if self.rebuild_sessions.is_empty() {
            self.rebuild_sessions = self.subscriptions.lock().await.keys().cloned().collect();
        }
        self.stop_subscriptions().await;
        if self.lease_release.is_none()
            && let Some(pid) = self.client.endpoint().pid
        {
            self.lease_release = Some(tokio::task::spawn_blocking(move || {
                let exited = process::wait_or_terminate(pid, OLD_HOST_EXIT_WAIT);
                if !exited {
                    tracing::warn!(pid, "old Studio host did not exit after the takeover wait");
                }
                exited
            }));
        }
    }

    /// 换一个 host 连接。会话身份按持久路径在新 host 上重新打开——旧 runtime
    /// id 是进程内编号，不能跨进程沿用——投影、序号与分页保留并重建。新连接
    /// 先验证；失败时不改绑，旧连接若已被 detach 则保持 detach 后的状态。
    pub async fn rebind(&mut self, endpoint: Endpoint) -> Result<(), Error> {
        let client = Client::new(endpoint)?;
        client.runtimes().await?;
        // 旧 host 还在等 lease 时新 host 只能拿到 read-only runtime；先把
        // 收尾任务等完（最多 OLD_HOST_EXIT_WAIT + 强制结束的短窗口）。
        if let Some(release) = self.lease_release.take() {
            match release.await {
                Ok(true) => {}
                Ok(false) => tracing::warn!("old Studio host still alive after the takeover wait"),
                Err(error) => tracing::warn!(%error, "old Studio host wait task failed"),
            }
        }
        let bindings = self.client.session_bindings();
        let subscribed = if self.rebuild_sessions.is_empty() {
            self.subscriptions
                .lock()
                .await
                .keys()
                .cloned()
                .collect::<Vec<_>>()
        } else {
            self.rebuild_sessions.clone()
        };
        // 同一个 runtime 可能同时挂着路径 id 和 runtime id：合并成一次迁移，
        // 优先用带路径的绑定重新打开，其余 id 指向同一个新 runtime
        let mut groups: HashMap<String, Vec<(String, SessionBinding)>> = HashMap::new();
        for (session, binding) in bindings {
            groups
                .entry(binding.runtime_id.clone())
                .or_default()
                .push((session, binding));
        }
        let mut migrated = HashSet::new();
        for (_, group) in groups {
            let representative = group
                .iter()
                .find(|(_, binding)| binding.path.is_some())
                .unwrap_or(&group[0]);
            match client
                .open_session(
                    &representative.0,
                    &representative.1.root,
                    representative.1.path.as_deref(),
                )
                .await
            {
                Ok(view) => {
                    if view.read_only {
                        tracing::warn!(
                            session = %representative.0,
                            "new host opened the session read-only; the old lease was not released"
                        );
                    }
                    for (session, binding) in &group {
                        client.bind_session(
                            session,
                            &view.id,
                            &binding.root,
                            binding.path.as_deref(),
                        );
                        migrated.insert(session.clone());
                    }
                }
                Err(error) => {
                    tracing::warn!(
                        %error,
                        session = %representative.0,
                        "会话迁移失败，跳过投影重建"
                    );
                }
            }
        }
        self.stop_subscriptions().await;
        let (gap_tx, gap_rx) = mpsc::unbounded_channel();
        self.event_sink.on_overflow(gap_tx.clone());
        self.gap_handle = tokio::spawn(gap_loop(
            gap_rx,
            self.shutdown.clone(),
            client.clone(),
            self.states.clone(),
            self.subscriptions.clone(),
            self.lifecycle.clone(),
            self.event_sink.clone(),
            gap_tx.clone(),
        ));
        self.client = client.clone();
        self.gap_tx = gap_tx;
        // 已订阅的会话在新 host 上重建投影并接回事件流；没有终态的回合在这里收口
        for session in subscribed {
            if !migrated.contains(&session) {
                continue;
            }
            if let Err(error) = rebuild_session(
                &client,
                &self.states,
                &self.subscriptions,
                &self.lifecycle,
                &self.event_sink,
                &self.gap_tx,
                &self.shutdown,
                &session,
            )
            .await
            {
                tracing::warn!(%error, session = %session, "重建会话失败");
            }
        }
        self.rebuild_sessions.clear();
        Ok(())
    }

    /// 停掉全部订阅与重建循环，保留会话投影。
    async fn stop_subscriptions(&mut self) {
        let subscriptions = std::mem::take(&mut *self.subscriptions.lock().await);
        for (_, subscription) in subscriptions {
            subscription.shutdown.cancel();
            let _ = subscription.task.await;
            let _ = subscription.refresh.await;
        }
        self.gap_handle.abort();
    }
}

async fn spawn_subscription(
    client: Client,
    runtime_id: String,
    last_event_id: Option<u64>,
    states: Arc<Mutex<HashMap<String, ProjectionState>>>,
    event_sink: EventSink,
    gap_tx: UnboundedSender<String>,
    shutdown: CancellationToken,
) -> Subscription {
    let shutdown = shutdown.child_token();
    let task_shutdown = shutdown.clone();
    let refresh_shutdown = shutdown.clone();
    let task_runtime_id = runtime_id.clone();
    let closure_runtime_id = runtime_id.clone();
    let refresh_client = client.clone();
    let refresh_states = states.clone();
    let refresh_sink = event_sink.clone();
    let refresh_id = runtime_id.clone();
    let (todo_tx, todo_rx) = mpsc::channel(1);
    let (status_tx, status_rx) = mpsc::channel(1);
    let refresh = tokio::spawn(refresh_loop(
        todo_rx,
        status_rx,
        refresh_shutdown,
        refresh_client,
        refresh_id,
        refresh_states,
        refresh_sink,
    ));
    let task = tokio::spawn(async move {
        sse::subscribe(
            client,
            task_runtime_id,
            task_shutdown,
            last_event_id,
            gap_tx,
            move |event| {
                if event.kind == "todo_progress" {
                    let _ = todo_tx.try_send(());
                }
                if event.kind == "turn_done" || event.kind == "compaction_done" {
                    let _ = status_tx.try_send(());
                }
                let session = SessionId::new(closure_runtime_id.clone());
                let notifications = {
                    let mut states = states.lock().unwrap_or_else(|error| error.into_inner());
                    let state = states.entry(closure_runtime_id.clone()).or_default();
                    map_live(&session, &event.raw, state)
                };
                for notification in notifications {
                    if let AdapterEvent::Request { request, .. } = &notification.event {
                        arm_request_expiry(&session, request, states.clone(), event_sink.clone());
                    }
                    event_sink.emit(notification);
                }
            },
        )
        .await;
    });
    Subscription {
        shutdown,
        task,
        refresh,
    }
}

#[allow(clippy::too_many_arguments)]
async fn gap_loop(
    mut gap_rx: mpsc::UnboundedReceiver<String>,
    shutdown: CancellationToken,
    client: Client,
    states: Arc<Mutex<HashMap<String, ProjectionState>>>,
    subscriptions: Arc<AsyncMutex<HashMap<String, Subscription>>>,
    lifecycle: Arc<AsyncMutex<()>>,
    event_sink: EventSink,
    gap_tx: UnboundedSender<String>,
) {
    loop {
        let session = tokio::select! {
            _ = shutdown.cancelled() => return,
            session = gap_rx.recv() => match session {
                Some(session) => session,
                None => return,
            },
        };
        if let Err(error) = rebuild_session(
            &client,
            &states,
            &subscriptions,
            &lifecycle,
            &event_sink,
            &gap_tx,
            &shutdown,
            &session,
        )
        .await
        {
            tracing::error!(runtime = %session, %error, "session rebuild failed");
            event_sink.emit(EventNotification::global(AdapterEvent::Error {
                error: error.adapter_error(),
            }));
        }
    }
}

async fn fetch_rebuild_data(client: &Client, runtime_id: &str) -> Result<RebuildData, Error> {
    let mut attempt = 0;
    loop {
        let result: Result<RebuildData, Error> = async {
            let (meta, status) = client.session_snapshot(runtime_id).await?;
            let watermark = client.replay(runtime_id, None).await?.watermark;
            let history = client.history(runtime_id).await?;
            let (todos, subagents) =
                tokio::join!(client.todos(runtime_id), client.subagents(runtime_id));
            Ok(RebuildData {
                meta,
                status,
                watermark,
                history,
                todos: todos.unwrap_or_default(),
                subagents: subagents.unwrap_or_default(),
            })
        }
        .await;
        match result {
            Ok(data) => return Ok(data),
            Err(error) => {
                attempt += 1;
                if attempt >= REBUILD_ATTEMPTS {
                    return Err(error);
                }
                tokio::time::sleep(Duration::from_millis(250 * u64::from(attempt))).await;
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn rebuild_session(
    client: &Client,
    states: &Arc<Mutex<HashMap<String, ProjectionState>>>,
    subscriptions: &Arc<AsyncMutex<HashMap<String, Subscription>>>,
    lifecycle: &AsyncMutex<()>,
    event_sink: &EventSink,
    gap_tx: &UnboundedSender<String>,
    shutdown: &CancellationToken,
    runtime_id: &str,
) -> Result<(), Error> {
    let _lifecycle = lifecycle.lock().await;
    let stale = subscriptions.lock().await.remove(runtime_id);
    if let Some(stale) = stale {
        stale.shutdown.cancel();
        let _ = stale.task.await;
        let _ = stale.refresh.await;
    }

    let session = SessionId::new(runtime_id);
    let mut data = match fetch_rebuild_data(client, runtime_id).await {
        Ok(data) => data,
        Err(error) => {
            // 数据没拿到就不动旧投影；重新挂一条流，让后续 attach 或下个 gap 再修
            event_sink.clear_overflow(&session);
            let subscription = spawn_subscription(
                client.clone(),
                runtime_id.to_owned(),
                None,
                states.clone(),
                event_sink.clone(),
                gap_tx.clone(),
                shutdown.clone(),
            )
            .await;
            subscriptions
                .lock()
                .await
                .insert(runtime_id.to_owned(), subscription);
            return Err(error);
        }
    };
    let close_tail = !matches!(data.meta.status, SessionStatus::Working);
    {
        let mut state_map = states.lock().unwrap_or_else(|error| error.into_inner());
        let state = state_map.entry(runtime_id.to_owned()).or_default();
        data.meta = state.adopt_meta(data.meta);
    }

    {
        let mut state_map = states.lock().unwrap_or_else(|error| error.into_inner());
        let state = state_map.entry(runtime_id.to_owned()).or_default();
        let old_next = state.next_seq();
        let pending = state.pending_ui();

        // 先折一遍只为算事件条数：重建日志要收口在旧 live 序号上，后续 live
        // 帧才能接着旧序号走，壳不会把重建后的内容当旧帧丢掉
        let mut scratch = ProjectionState::default();
        scratch.begin_rebuild(0);
        fold_history(
            &session,
            &data.history.messages,
            data.history.turn_started_at,
            close_tail,
            &mut scratch,
        );
        let total = scratch
            .history_seq()
            .saturating_add(pending.len() as u64)
            .saturating_add(3);
        let base = old_next.max(total);
        let offset = base.saturating_sub(total);

        state.begin_rebuild(offset);
        fold_history(
            &session,
            &data.history.messages,
            data.history.turn_started_at,
            close_tail,
            state,
        );
        for request in pending {
            state.replay_event(
                AdapterEvent::Request {
                    session: session.clone(),
                    request,
                },
                None,
            );
        }
        let goal = data
            .status
            .as_ref()
            .and_then(|status| goal_state(status, state.goal()));
        state.replay_snapshot(
            &session,
            map_todos(data.todos),
            map_subagents(data.subagents),
            data.status.as_ref().map(status_fields).unwrap_or_default(),
            goal,
        );
        state.finish_rebuild();
    }

    event_sink.reset_after_rebuild(&session);
    // 不进重放日志：壳收到这个实时通知后清空投影、走一次 fresh attach
    event_sink.emit(EventNotification::session(
        Seq(0),
        AdapterEvent::Notice {
            session: Some(session),
            code: "stream_rebuilt".into(),
            params: Default::default(),
        },
    ));
    let subscription = spawn_subscription(
        client.clone(),
        runtime_id.to_owned(),
        Some(data.watermark),
        states.clone(),
        event_sink.clone(),
        gap_tx.clone(),
        shutdown.clone(),
    )
    .await;
    subscriptions
        .lock()
        .await
        .insert(runtime_id.to_owned(), subscription);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn approval_values_map_to_reasonix_verdicts() {
        assert_eq!(approval_verdict(&json!("allow")), (true, false, false));
        assert_eq!(approval_verdict(&json!("session")), (true, true, false));
        assert_eq!(approval_verdict(&json!("persist")), (true, true, true));
        assert_eq!(approval_verdict(&Value::Null), (false, false, false));
    }

    #[test]
    fn form_values_use_pascal_case_answer_fields() {
        let answers = form_answers(&json!({"q1":"A","q2":["B","C"]}));
        assert_eq!(answers[0]["QuestionID"], "q1");
        assert_eq!(answers[0]["Selected"], json!(["A"]));
        assert_eq!(answers[1]["Selected"], json!(["B", "C"]));
    }
}
