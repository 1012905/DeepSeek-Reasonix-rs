//! Child process supervision, NDJSON transport, request correlation and flow
//! control. One handle is created per adapter process.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStderr, ChildStdin, ChildStdout, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, SyncSender, sync_channel};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use serde::Serialize;
use serde_json::Value;
use tui_model::{
    AdapterError, AdapterEvent, AdapterInfo, AdapterReply, AdapterReplyEnvelope, AdapterRequest,
    CapabilitySet, CommandId, ErrorCode, EventNotification, RequestId, SessionId,
};
use tui_protocol::{
    AgentSetParams, AgentsListParams, AgentsListResult, AttachHistory, BlobGetParams,
    BlobGetResult, BlobPutParams, BlobPutResult, CommandInvokeParams, CommandInvokeResult,
    CommandsListParams, CommandsListResult, EffortSetParams, FilesCompleteParams,
    FilesCompleteResult, FlowPauseParams, FlowResumeParams, GoalClearParams, GoalPauseParams,
    GoalResumeParams, GoalSetParams, InitializeParams, InitializeResult, Limits,
    ManageSupportParams, McpApplyParams, McpApplyResult, McpListParams, McpListResult, Message,
    ModelSaveParams, ModelSaveResult, ModelSetParams, ModelsListParams, ModelsListResult,
    PermissionSetParams, PromptParams, PromptResult, ProtocolVersion, ProviderProbeParams,
    ProviderRemoveParams, ProviderSaveParams, ProviderSaveResult, ProvidersListParams,
    ProvidersListResult, SessionAttachParams, SessionCompactParams, SessionCreateParams,
    SessionCreateResult, SessionDeleteParams, SessionForkParams, SessionForkResult,
    SessionInterruptParams, SessionListParams, SessionListResult, SessionRenameParams,
    SessionRewindParams, ShutdownParams, SkillEnabledParams, SkillInvokeParams, SkillInvokeResult,
    SkillMountParams, SkillRemoveParams, SkillSaveParams, SkillSaveResult, SkillsListParams,
    SkillsListResult, UiDismissParams, UiResponseParams, decode, method,
};

use crate::flow::FlowGauge;
use crate::{AdapterOptions, AdapterSpec, AdapterStartError};

const STDERR_TANK_LINES: usize = 200;
const STDERR_TAIL_LINES: usize = 8;
const EVENT_QUEUE_CAPACITY: usize = 4096;
const COMMAND_QUEUE_CAPACITY: usize = 256;
const MONITOR_INTERVAL: Duration = Duration::from_millis(50);

/// Public half of one running adapter process.
pub struct AdapterHandle {
    pub info: AdapterInfo,
    pub capabilities: CapabilitySet,
    pub limits: Limits,
    pub commands: SyncSender<AdapterRequest>,
    pub events: Receiver<EventNotification>,
    pub replies: Receiver<AdapterReplyEnvelope>,
    shared: Arc<Shared>,
}

impl AdapterHandle {
    /// Marks one session event as consumed by the shell; the flow gauge may
    /// emit `flow.resume` when the backlog drains.
    pub fn ack(&self, session: &SessionId) {
        if self.shared.gauge.on_ack(session) {
            self.shared.send_flow(false, session);
        }
    }

    /// Expires commands whose deadline passed. Late responses are discarded.
    pub fn expire(&self, now: Instant) {
        self.shared.expire(now);
    }

    /// Sends a best-effort `shutdown` request. The caller waits for `Exited`.
    pub fn request_shutdown(&self) {
        self.shared.send_shutdown();
    }

    /// Forces the child down; the monitor thread reports `Exited`.
    pub fn kill(&self) {
        self.shared.fault.terminate();
    }
}

impl Drop for AdapterHandle {
    fn drop(&mut self) {
        self.shared.fault.terminate();
    }
}

struct Shared {
    writer: Sender<WriterCommand>,
    fault: Arc<Fault>,
    pending: Mutex<HashMap<RequestId, Pending>>,
    gauge: FlowGauge,
    replies: Sender<AdapterReplyEnvelope>,
    next_request: AtomicU64,
    stderr: Arc<Mutex<Vec<String>>>,
    command_timeout: Duration,
    attach_timeout: Duration,
}

struct Pending {
    method: String,
    kind: PendingKind,
    deadline: Instant,
}

enum PendingKind {
    Handshake(Sender<Result<InitializeResult, AdapterError>>),
    Command(CommandId),
    Flow,
}

enum WriterCommand {
    Send(Message),
    Stop,
}

/// State for threads that must not keep `Shared` — and with it the only
/// `Sender<WriterCommand>` — alive.
struct Fault {
    events: SyncSender<EventNotification>,
    kill: AtomicBool,
}

impl Fault {
    fn terminate(&self) {
        self.kill.store(true, Ordering::SeqCst);
    }

    /// Reports a fatal runtime failure, then asks the monitor to end the child.
    fn report(&self, message: String) {
        let error = protocol_error(message);
        let _ = self
            .events
            .send(EventNotification::global(AdapterEvent::Error { error }));
        self.terminate();
    }
}

/// Spawns the adapter, completes the handshake and returns the channels the
/// shell consumes.
pub fn start(
    spec: &AdapterSpec,
    options: AdapterOptions,
) -> Result<AdapterHandle, AdapterStartError> {
    spec.validate()?;

    let mut command = Command::new(&spec.command);
    command
        .args(&spec.args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(cwd) = &spec.cwd {
        command.current_dir(cwd);
    }
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        command.env("RIKKA_TUI_EXE_DIR", dir);
    }

    let mut child = command.spawn()?;
    let stdin = child
        .stdin
        .take()
        .ok_or(AdapterStartError::MissingPipe("stdin"))?;
    let stdout = child
        .stdout
        .take()
        .ok_or(AdapterStartError::MissingPipe("stdout"))?;
    let stderr = child
        .stderr
        .take()
        .ok_or(AdapterStartError::MissingPipe("stderr"))?;

    let tank = Arc::new(Mutex::new(Vec::new()));
    spawn_stderr_reader(stderr, Arc::clone(&tank));

    let (writer, writer_rx) = mpsc::channel::<WriterCommand>();
    let (events, event_rx) = sync_channel::<EventNotification>(EVENT_QUEUE_CAPACITY);
    let (replies, reply_rx) = mpsc::channel::<AdapterReplyEnvelope>();
    let (command_tx, command_rx) = sync_channel::<AdapterRequest>(COMMAND_QUEUE_CAPACITY);

    let fault = Arc::new(Fault {
        events,
        kill: AtomicBool::new(false),
    });
    let shared = Arc::new(Shared {
        writer,
        fault: Arc::clone(&fault),
        pending: Mutex::new(HashMap::new()),
        gauge: FlowGauge::new(options.limits.max_inflight_events_per_session),
        replies,
        next_request: AtomicU64::new(1),
        stderr: Arc::clone(&tank),
        command_timeout: options.command_timeout,
        attach_timeout: options.attach_timeout,
    });

    spawn_writer(stdin, writer_rx, Arc::clone(&fault));
    spawn_reader(stdout, Arc::clone(&shared));
    spawn_monitor(child, Arc::clone(&shared));

    let dispatcher = Arc::clone(&shared);
    thread::spawn(move || {
        for request in command_rx {
            dispatcher.send_command(request);
        }
    });

    let init = match complete_handshake(&shared, &options) {
        Ok(init) => init,
        Err(error) => {
            shared.fault.terminate();
            return Err(error);
        }
    };
    shared
        .gauge
        .negotiate(init.limits.max_inflight_events_per_session);

    Ok(AdapterHandle {
        info: init.adapter,
        capabilities: init.capabilities,
        limits: init.limits,
        commands: command_tx,
        events: event_rx,
        replies: reply_rx,
        shared,
    })
}

fn complete_handshake(
    shared: &Shared,
    options: &AdapterOptions,
) -> Result<InitializeResult, AdapterStartError> {
    let (handshake_tx, handshake_rx) = mpsc::channel();
    let params = InitializeParams {
        protocol: ProtocolVersion::CURRENT,
        client: options.client.clone(),
        limits: options.limits,
    };
    let message = typed_request(shared.next_id(), method::INITIALIZE, &params)
        .map_err(|error| AdapterStartError::Protocol(error.message))?;
    shared.enqueue_request(
        message,
        method::INITIALIZE.to_owned(),
        Instant::now() + options.handshake_timeout,
        PendingKind::Handshake(handshake_tx),
    );

    let handshake = handshake_rx
        .recv_timeout(options.handshake_timeout)
        .map_err(|_| AdapterStartError::Handshake {
            message: "initialize timed out".to_owned(),
            stderr: shared.stderr_tail(),
        })?;
    let init = handshake.map_err(|error| AdapterStartError::Handshake {
        message: error.message,
        stderr: shared.stderr_tail(),
    })?;

    if let Err(error) = ProtocolVersion::CURRENT.ensure_compatible(init.protocol) {
        return Err(AdapterStartError::Handshake {
            message: error.to_string(),
            stderr: shared.stderr_tail(),
        });
    }
    Ok(init)
}

impl Shared {
    fn next_id(&self) -> RequestId {
        let id = self.next_request.fetch_add(1, Ordering::SeqCst);
        RequestId::new(format!("rt-{id}"))
    }

    fn enqueue_request(
        &self,
        message: Message,
        method_name: String,
        deadline: Instant,
        kind: PendingKind,
    ) {
        let Some(id) = message.id().cloned() else {
            return;
        };
        if let Ok(mut pending) = self.pending.lock() {
            pending.insert(
                id,
                Pending {
                    method: method_name,
                    kind,
                    deadline,
                },
            );
        }
        if self.writer.send(WriterCommand::Send(message)).is_err() {
            self.fault.report("adapter writer stopped".to_owned());
        }
    }

    fn send_command(&self, request: AdapterRequest) {
        let id = self.next_id();
        let method_name = command_method(&request.command);
        let deadline = Instant::now()
            + match &request.command {
                tui_model::AdapterCommand::AttachSession { .. } => self.attach_timeout,
                // 分叉先查 checkpoints 再复制回合，适配器把两段分别按
                // command_timeout 与 branch/at 的长超时计算；这里把两段预算相加
                tui_model::AdapterCommand::ForkSession { .. } => {
                    self.attach_timeout + self.command_timeout
                }
                _ => self.command_timeout,
            };
        match build_command(id, &request.command) {
            Ok(message) => self.enqueue_request(
                message,
                method_name.to_owned(),
                deadline,
                PendingKind::Command(request.id),
            ),
            Err(error) => self.send_reply(AdapterReplyEnvelope {
                id: request.id,
                reply: AdapterReply::Failed(error),
            }),
        }
    }

    fn send_flow(&self, pause: bool, session: &SessionId) {
        let id = self.next_id();
        let deadline = Instant::now() + self.command_timeout;
        let message = if pause {
            typed_request(
                id,
                method::FLOW_PAUSE,
                &FlowPauseParams {
                    session: session.clone(),
                },
            )
        } else {
            typed_request(
                id,
                method::FLOW_RESUME,
                &FlowResumeParams {
                    session: session.clone(),
                },
            )
        };
        if let Ok(message) = message {
            self.enqueue_request(message, "flow".to_owned(), deadline, PendingKind::Flow);
        }
    }

    fn send_shutdown(&self) {
        let id = self.next_id();
        let deadline = Instant::now() + Duration::from_secs(2);
        if let Ok(message) = typed_request(id, method::SHUTDOWN, &ShutdownParams {}) {
            self.enqueue_request(
                message,
                method::SHUTDOWN.to_owned(),
                deadline,
                PendingKind::Flow,
            );
        }
    }

    fn expire(&self, now: Instant) {
        let mut expired = Vec::new();
        if let Ok(mut pending) = self.pending.lock() {
            let ids: Vec<RequestId> = pending
                .iter()
                .filter(|(_, entry)| entry.deadline <= now)
                .map(|(id, _)| id.clone())
                .collect();
            for id in ids {
                if let Some(entry) = pending.remove(&id) {
                    expired.push(entry);
                }
            }
        }
        for entry in expired {
            match entry.kind {
                PendingKind::Command(id) => self.send_reply(AdapterReplyEnvelope {
                    id,
                    reply: AdapterReply::TimedOut(entry.method),
                }),
                PendingKind::Handshake(sender) => {
                    let _ = sender.send(Err(protocol_error("initialize timed out")));
                }
                PendingKind::Flow => {}
            }
        }
    }

    fn handle_response(
        &self,
        id: RequestId,
        result: Option<Value>,
        error: Option<tui_protocol::ResponseError>,
    ) {
        let Some(entry) = self
            .pending
            .lock()
            .ok()
            .and_then(|mut pending| pending.remove(&id))
        else {
            return;
        };
        match entry.kind {
            PendingKind::Handshake(sender) => {
                let outcome = match (result, error) {
                    (Some(result), None) => decode_value::<InitializeResult>(result),
                    (None, Some(error)) => Err(adapter_error_from_response(error)),
                    _ => Err(protocol_error("invalid initialize response")),
                };
                let _ = sender.send(outcome);
            }
            PendingKind::Command(command) => {
                let reply = match (result, error) {
                    (Some(result), None) => reply_for(&entry.method, result),
                    (None, Some(error)) => Err(adapter_error_from_response(error)),
                    _ => Err(protocol_error("invalid method response")),
                };
                let reply = match reply {
                    Ok(reply) => reply,
                    Err(error) => AdapterReply::Failed(error),
                };
                self.send_reply(AdapterReplyEnvelope { id: command, reply });
            }
            PendingKind::Flow => {}
        }
    }

    fn send_reply(&self, reply: AdapterReplyEnvelope) {
        let _ = self.replies.send(reply);
    }

    fn stderr_tail(&self) -> Vec<String> {
        self.stderr
            .lock()
            .map(|lines| lines[lines.len().saturating_sub(STDERR_TAIL_LINES)..].to_vec())
            .unwrap_or_default()
    }

    fn finish_exit(&self, status: Option<ExitStatus>) {
        let code = status.and_then(|status| status.code());
        let _ = self
            .fault
            .events
            .send(EventNotification::global(AdapterEvent::Exited { code }));
    }
}

fn spawn_stderr_reader(stderr: ChildStderr, tank: Arc<Mutex<Vec<String>>>) {
    thread::spawn(move || {
        let reader = BufReader::new(stderr);
        for line in reader.lines().map_while(Result::ok) {
            if let Ok(mut lines) = tank.lock() {
                if lines.len() == STDERR_TANK_LINES {
                    lines.remove(0);
                }
                lines.push(line);
            }
        }
    });
}

fn spawn_writer(stdin: ChildStdin, rx: Receiver<WriterCommand>, fault: Arc<Fault>) {
    thread::spawn(move || {
        let mut stdin = stdin;
        for command in rx {
            let message = match command {
                WriterCommand::Send(message) => message,
                WriterCommand::Stop => break,
            };
            match tui_protocol::encode_line(&message) {
                Ok(line) => {
                    if let Err(error) = stdin
                        .write_all(line.as_bytes())
                        .and_then(|()| stdin.flush())
                    {
                        fault.report(format!("adapter stdin write failed: {error}"));
                        break;
                    }
                }
                Err(error) => {
                    fault.report(format!("adapter encode failed: {error}"));
                    break;
                }
            }
        }
    });
}

fn spawn_reader(stdout: ChildStdout, shared: Arc<Shared>) {
    thread::spawn(move || {
        let reader = BufReader::new(stdout);
        for line in reader.lines() {
            let line = match line {
                Ok(line) => line,
                Err(error) => {
                    shared
                        .fault
                        .report(format!("adapter stdout read failed: {error}"));
                    return;
                }
            };
            let message = match decode(&line) {
                Ok(message) => message,
                Err(error) => {
                    shared
                        .fault
                        .report(format!("invalid adapter frame: {error}"));
                    return;
                }
            };
            match message {
                Message::Notification {
                    method: name,
                    params,
                } if name == method::EVENT => {
                    let notification = match serde_json::from_value::<EventNotification>(params) {
                        Ok(notification) => notification,
                        Err(error) => {
                            shared
                                .fault
                                .report(format!("invalid event params: {error}"));
                            return;
                        }
                    };
                    if let Err(error) = notification.validate() {
                        shared
                            .fault
                            .report(format!("invalid event envelope: {error}"));
                        return;
                    }
                    if let Some(session) = notification.event.session_id()
                        && shared.gauge.on_enqueue(session)
                    {
                        shared.send_flow(true, session);
                    }
                    let is_removed =
                        matches!(&notification.event, AdapterEvent::SessionRemoved { .. });
                    let session = notification.event.session_id().cloned();
                    if shared.fault.events.send(notification).is_err() {
                        return;
                    }
                    if is_removed && let Some(session) = session {
                        shared.gauge.remove(&session);
                    }
                }
                Message::Notification { method: name, .. } => {
                    shared
                        .fault
                        .report(format!("unknown adapter notification `{name}`"));
                    return;
                }
                Message::Response { id, result, error } => {
                    let Some(id) = id else {
                        shared
                            .fault
                            .report("adapter response has null id".to_owned());
                        return;
                    };
                    shared.handle_response(id, result, error);
                }
                Message::Request { .. } => {
                    shared
                        .fault
                        .report("adapter sent a request to the shell".to_owned());
                    return;
                }
            }
        }
    });
}

fn spawn_monitor(mut child: Child, shared: Arc<Shared>) {
    thread::spawn(move || {
        let status = loop {
            if shared.fault.kill.load(Ordering::SeqCst) {
                let _ = child.kill();
                break child.wait().ok();
            }
            match child.try_wait() {
                Ok(Some(status)) => break Some(status),
                Ok(None) => thread::sleep(MONITOR_INTERVAL),
                Err(error) => {
                    shared.fault.report(format!("adapter wait failed: {error}"));
                    break None;
                }
            }
        };
        // Every path that ends the child converges here.
        let _ = shared.writer.send(WriterCommand::Stop);
        shared.finish_exit(status);
    });
}

fn command_method(command: &tui_model::AdapterCommand) -> &'static str {
    use tui_model::AdapterCommand;
    match command {
        AdapterCommand::CreateSession { .. } => method::SESSION_CREATE,
        AdapterCommand::ListSessions => method::SESSION_LIST,
        AdapterCommand::ListModels => method::MODELS_LIST,
        AdapterCommand::ListAgents => method::AGENTS_LIST,
        AdapterCommand::AttachSession { .. } => method::SESSION_ATTACH,
        AdapterCommand::ForkSession { .. } => method::SESSION_FORK,
        AdapterCommand::RewindSession { .. } => method::SESSION_REWIND,
        AdapterCommand::InterruptSession { .. } => method::SESSION_INTERRUPT,
        AdapterCommand::RenameSession { .. } => method::SESSION_RENAME,
        AdapterCommand::DeleteSession { .. } => method::SESSION_DELETE,
        AdapterCommand::Prompt { .. } => method::PROMPT,
        AdapterCommand::CompactSession { .. } => method::SESSION_COMPACT,
        AdapterCommand::CommandInvoke { .. } => method::COMMAND_INVOKE,
        AdapterCommand::GoalSet { .. } => method::GOAL_SET,
        AdapterCommand::GoalPause { .. } => method::GOAL_PAUSE,
        AdapterCommand::GoalResume { .. } => method::GOAL_RESUME,
        AdapterCommand::GoalClear { .. } => method::GOAL_CLEAR,
        AdapterCommand::ListCommands { .. } => method::COMMANDS_LIST,
        AdapterCommand::ListSkills { .. } => method::SKILLS_LIST,
        AdapterCommand::InvokeSkill { .. } => method::SKILL_INVOKE,
        AdapterCommand::ListMcp => method::MCP_LIST,
        AdapterCommand::ApplyMcp { .. } => method::MCP_APPLY,
        AdapterCommand::SaveSkill { .. } => method::SKILL_SAVE,
        AdapterCommand::RemoveSkill { .. } => method::SKILL_REMOVE,
        AdapterCommand::SetSkillEnabled { .. } => method::SKILL_ENABLED,
        AdapterCommand::MountSkill { .. } => method::SKILL_MOUNT,
        AdapterCommand::SetModel { .. } => method::MODEL_SET,
        AdapterCommand::SetAgent { .. } => method::AGENT_SET,
        AdapterCommand::SetPermission { .. } => method::PERMISSION_SET,
        AdapterCommand::SetEffort { .. } => method::EFFORT_SET,
        AdapterCommand::ManageSupport => method::MANAGE_SUPPORT,
        AdapterCommand::ListProviders => method::PROVIDERS_LIST,
        AdapterCommand::SaveProvider { .. } => method::PROVIDER_SAVE,
        AdapterCommand::RemoveProvider { .. } => method::PROVIDER_REMOVE,
        AdapterCommand::ProbeProvider { .. } => method::PROVIDER_PROBE,
        AdapterCommand::SaveModel { .. } => method::MODEL_SAVE,
        AdapterCommand::CompleteFiles { .. } => method::FILES_COMPLETE,
        AdapterCommand::GetBlob { .. } => method::BLOB_GET,
        AdapterCommand::PutBlob { .. } => method::BLOB_PUT,
        AdapterCommand::RespondRequest { .. } => method::UI_RESPONSE,
        AdapterCommand::DismissRequest { .. } => method::UI_DISMISS,
        AdapterCommand::PauseSession { .. } => method::FLOW_PAUSE,
        AdapterCommand::ResumeSession { .. } => method::FLOW_RESUME,
        AdapterCommand::Shutdown => method::SHUTDOWN,
    }
}

fn build_command(
    id: RequestId,
    command: &tui_model::AdapterCommand,
) -> Result<Message, AdapterError> {
    use tui_model::AdapterCommand;
    match command {
        AdapterCommand::CreateSession {
            cwd,
            model,
            agent,
            effort,
            mcp,
        } => typed_request(
            id,
            method::SESSION_CREATE,
            &SessionCreateParams {
                cwd: cwd.clone(),
                model: model.clone(),
                agent: agent.clone(),
                effort: effort.clone(),
                title: None,
                mcp: mcp.clone(),
            },
        ),
        AdapterCommand::ListSessions => {
            typed_request(id, method::SESSION_LIST, &SessionListParams {})
        }
        AdapterCommand::ListModels => typed_request(id, method::MODELS_LIST, &ModelsListParams {}),
        AdapterCommand::ListAgents => typed_request(id, method::AGENTS_LIST, &AgentsListParams {}),
        AdapterCommand::AttachSession {
            session,
            cursor,
            limit,
            mcp,
        } => typed_request(
            id,
            method::SESSION_ATTACH,
            &SessionAttachParams {
                session: session.clone(),
                cursor: cursor.clone(),
                limit: *limit,
                mcp: mcp.clone(),
            },
        ),
        AdapterCommand::ForkSession { session, at } => typed_request(
            id,
            method::SESSION_FORK,
            &SessionForkParams {
                session: session.clone(),
                at: at.clone(),
            },
        ),
        AdapterCommand::RewindSession { session, at } => typed_request(
            id,
            method::SESSION_REWIND,
            &SessionRewindParams {
                session: session.clone(),
                at: at.clone(),
            },
        ),
        AdapterCommand::InterruptSession {
            session,
            keep_queue,
        } => typed_request(
            id,
            method::SESSION_INTERRUPT,
            &SessionInterruptParams {
                session: session.clone(),
                keep_queue: *keep_queue,
            },
        ),
        AdapterCommand::RenameSession { session, title } => typed_request(
            id,
            method::SESSION_RENAME,
            &SessionRenameParams {
                session: session.clone(),
                title: title.clone(),
            },
        ),
        AdapterCommand::DeleteSession { session } => typed_request(
            id,
            method::SESSION_DELETE,
            &SessionDeleteParams {
                session: session.clone(),
            },
        ),
        AdapterCommand::Prompt {
            session,
            text,
            delivery,
            attachments,
        } => typed_request(
            id,
            method::PROMPT,
            &PromptParams {
                session: session.clone(),
                text: text.clone(),
                delivery: *delivery,
                attachments: attachments.clone(),
            },
        ),
        AdapterCommand::CompactSession { session, delivery } => typed_request(
            id,
            method::SESSION_COMPACT,
            &SessionCompactParams {
                session: session.clone(),
                delivery: *delivery,
            },
        ),
        AdapterCommand::CommandInvoke {
            session,
            command,
            args,
        } => typed_request(
            id,
            method::COMMAND_INVOKE,
            &CommandInvokeParams {
                session: session.clone(),
                command: command.clone(),
                args: args.clone(),
            },
        ),
        AdapterCommand::GoalSet {
            session,
            objective,
            token_budget,
        } => typed_request(
            id,
            method::GOAL_SET,
            &GoalSetParams {
                session: session.clone(),
                objective: objective.clone(),
                token_budget: *token_budget,
            },
        ),
        AdapterCommand::GoalPause { session } => typed_request(
            id,
            method::GOAL_PAUSE,
            &GoalPauseParams {
                session: session.clone(),
            },
        ),
        AdapterCommand::GoalResume { session } => typed_request(
            id,
            method::GOAL_RESUME,
            &GoalResumeParams {
                session: session.clone(),
            },
        ),
        AdapterCommand::GoalClear { session } => typed_request(
            id,
            method::GOAL_CLEAR,
            &GoalClearParams {
                session: session.clone(),
            },
        ),
        AdapterCommand::ListCommands { session } => typed_request(
            id,
            method::COMMANDS_LIST,
            &CommandsListParams {
                session: session.clone(),
            },
        ),
        AdapterCommand::ListSkills { session, cwd } => typed_request(
            id,
            method::SKILLS_LIST,
            &SkillsListParams {
                session: session.clone(),
                cwd: cwd.clone(),
            },
        ),
        AdapterCommand::InvokeSkill {
            session,
            skill,
            text,
            delivery,
        } => typed_request(
            id,
            method::SKILL_INVOKE,
            &SkillInvokeParams {
                session: session.clone(),
                skill: skill.clone(),
                text: text.clone(),
                delivery: *delivery,
            },
        ),
        AdapterCommand::ListMcp => typed_request(id, method::MCP_LIST, &McpListParams {}),
        AdapterCommand::ApplyMcp { servers } => typed_request(
            id,
            method::MCP_APPLY,
            &McpApplyParams {
                servers: servers.clone(),
            },
        ),
        AdapterCommand::SaveSkill { skill } => typed_request(
            id,
            method::SKILL_SAVE,
            &SkillSaveParams {
                skill: skill.clone(),
            },
        ),
        AdapterCommand::RemoveSkill { name } => typed_request(
            id,
            method::SKILL_REMOVE,
            &SkillRemoveParams { name: name.clone() },
        ),
        AdapterCommand::SetSkillEnabled { name, enabled } => typed_request(
            id,
            method::SKILL_ENABLED,
            &SkillEnabledParams {
                name: name.clone(),
                enabled: *enabled,
            },
        ),
        AdapterCommand::MountSkill { path, mounted } => typed_request(
            id,
            method::SKILL_MOUNT,
            &SkillMountParams {
                path: path.clone(),
                mounted: *mounted,
            },
        ),
        AdapterCommand::SetModel { session, model } => typed_request(
            id,
            method::MODEL_SET,
            &ModelSetParams {
                session: session.clone(),
                model: model.clone(),
            },
        ),
        AdapterCommand::SetAgent { session, agent } => typed_request(
            id,
            method::AGENT_SET,
            &AgentSetParams {
                session: session.clone(),
                agent: agent.clone(),
            },
        ),
        AdapterCommand::SetPermission { session, mode } => typed_request(
            id,
            method::PERMISSION_SET,
            &PermissionSetParams {
                session: session.clone(),
                mode: mode.clone(),
            },
        ),
        AdapterCommand::SetEffort { session, effort } => typed_request(
            id,
            method::EFFORT_SET,
            &EffortSetParams {
                session: session.clone(),
                effort: effort.clone(),
            },
        ),
        AdapterCommand::ManageSupport => {
            typed_request(id, method::MANAGE_SUPPORT, &ManageSupportParams {})
        }
        AdapterCommand::ListProviders => {
            typed_request(id, method::PROVIDERS_LIST, &ProvidersListParams {})
        }
        AdapterCommand::SaveProvider { provider, api_key } => typed_request(
            id,
            method::PROVIDER_SAVE,
            &ProviderSaveParams {
                provider: provider.clone(),
                api_key: api_key.clone(),
            },
        ),
        AdapterCommand::RemoveProvider { id: provider } => typed_request(
            id,
            method::PROVIDER_REMOVE,
            &ProviderRemoveParams {
                id: provider.clone(),
            },
        ),
        AdapterCommand::ProbeProvider {
            provider,
            protocol,
            base_url,
            headers,
            api_key,
        } => typed_request(
            id,
            method::PROVIDER_PROBE,
            &ProviderProbeParams {
                provider: provider.clone(),
                protocol: protocol.clone(),
                base_url: base_url.clone(),
                headers: headers.clone(),
                api_key: api_key.clone(),
            },
        ),
        AdapterCommand::SaveModel { model } => typed_request(
            id,
            method::MODEL_SAVE,
            &ModelSaveParams {
                model: model.clone(),
            },
        ),
        AdapterCommand::CompleteFiles {
            session,
            query,
            limit,
        } => typed_request(
            id,
            method::FILES_COMPLETE,
            &FilesCompleteParams {
                session: session.clone(),
                query: query.clone(),
                limit: *limit,
            },
        ),
        AdapterCommand::GetBlob {
            session,
            blob,
            offset,
            max_bytes,
        } => typed_request(
            id,
            method::BLOB_GET,
            &BlobGetParams {
                session: session.clone(),
                blob: blob.clone(),
                offset: *offset,
                max_bytes: *max_bytes,
            },
        ),
        AdapterCommand::PutBlob {
            session,
            blob,
            mime,
            size,
            sha256,
            name,
            offset,
            bytes,
        } => typed_request(
            id,
            method::BLOB_PUT,
            &BlobPutParams {
                session: session.clone(),
                blob: blob.clone(),
                mime: mime.clone(),
                size: *size,
                sha256: sha256.clone(),
                name: name.clone(),
                offset: *offset,
                bytes_b64: tui_protocol::encode_base64(bytes),
            },
        ),
        AdapterCommand::RespondRequest {
            session,
            request,
            value,
        } => typed_request(
            id,
            method::UI_RESPONSE,
            &UiResponseParams {
                session: session.clone(),
                request: request.clone(),
                value: value.clone(),
            },
        ),
        AdapterCommand::DismissRequest { session, request } => typed_request(
            id,
            method::UI_DISMISS,
            &UiDismissParams {
                session: session.clone(),
                request: request.clone(),
            },
        ),
        AdapterCommand::PauseSession { session } => typed_request(
            id,
            method::FLOW_PAUSE,
            &FlowPauseParams {
                session: session.clone(),
            },
        ),
        AdapterCommand::ResumeSession { session } => typed_request(
            id,
            method::FLOW_RESUME,
            &FlowResumeParams {
                session: session.clone(),
            },
        ),
        AdapterCommand::Shutdown => typed_request(id, method::SHUTDOWN, &ShutdownParams {}),
    }
}

fn typed_request<T: Serialize>(
    id: RequestId,
    method_name: &str,
    params: &T,
) -> Result<Message, AdapterError> {
    Message::request_typed(id, method_name, params)
        .map_err(|error| protocol_error(error.to_string()))
}

fn reply_for(method_name: &str, value: Value) -> Result<AdapterReply, AdapterError> {
    match method_name {
        method::SESSION_CREATE => {
            let result: SessionCreateResult = decode_value(value)?;
            Ok(AdapterReply::SessionCreated(result.session))
        }
        method::SESSION_FORK => {
            let result: SessionForkResult = decode_value(value)?;
            Ok(AdapterReply::SessionCreated(result.session))
        }
        method::SESSION_LIST => {
            let result: SessionListResult = decode_value(value)?;
            Ok(AdapterReply::SessionList(result.sessions))
        }
        method::MODELS_LIST => {
            let result: ModelsListResult = decode_value(value)?;
            Ok(AdapterReply::ModelList(result.models))
        }
        method::MANAGE_SUPPORT => {
            let result: tui_model::ManageSupport = decode_value(value)?;
            Ok(AdapterReply::ManageSupport(result))
        }
        method::PROVIDERS_LIST => {
            let result: ProvidersListResult = decode_value(value)?;
            Ok(AdapterReply::ProviderList(result.providers))
        }
        method::PROVIDER_SAVE => {
            let result: ProviderSaveResult = decode_value(value)?;
            Ok(AdapterReply::ProviderSaved(result.provider))
        }
        method::PROVIDER_REMOVE => Ok(AdapterReply::ProviderRemoved),
        method::PROVIDER_PROBE => {
            let result: tui_model::ProviderProbeResult = decode_value(value)?;
            Ok(AdapterReply::ProviderProbe(result))
        }
        method::MODEL_SAVE => {
            let result: ModelSaveResult = decode_value(value)?;
            Ok(AdapterReply::ModelSaved(result.model))
        }
        method::AGENTS_LIST => {
            let result: AgentsListResult = decode_value(value)?;
            Ok(AdapterReply::AgentList(result.agents))
        }
        method::SESSION_ATTACH => {
            let result: AttachHistory = decode_value(value)?;
            Ok(AdapterReply::History {
                session: result.session,
                events: result.events,
                next_cursor: result.next_cursor,
            })
        }
        method::PROMPT => {
            let result: PromptResult = decode_value(value)?;
            Ok(AdapterReply::PromptAccepted(result.turn))
        }
        method::COMMAND_INVOKE => {
            let result: CommandInvokeResult = decode_value(value)?;
            Ok(AdapterReply::CommandOutput(result.output))
        }
        method::COMMANDS_LIST => {
            let result: CommandsListResult = decode_value(value)?;
            Ok(AdapterReply::CommandList(result.commands))
        }
        method::SKILLS_LIST => {
            let result: SkillsListResult = decode_value(value)?;
            Ok(AdapterReply::SkillList(result.skills))
        }
        method::SKILL_INVOKE => {
            let result: SkillInvokeResult = decode_value(value)?;
            Ok(AdapterReply::SkillInvoked(result.turn))
        }
        method::SKILL_SAVE => {
            let result: SkillSaveResult = decode_value(value)?;
            Ok(AdapterReply::SkillSaved(result.skill))
        }
        method::MCP_LIST => {
            let result: McpListResult = decode_value(value)?;
            Ok(AdapterReply::McpList(result.servers))
        }
        method::MCP_APPLY => {
            let result: McpApplyResult = decode_value(value)?;
            Ok(AdapterReply::McpApplied(result.servers))
        }
        method::FILES_COMPLETE => {
            let result: FilesCompleteResult = decode_value(value)?;
            Ok(AdapterReply::FileCompletions(result.items))
        }
        method::BLOB_GET => {
            let result: BlobGetResult = decode_value(value)?;
            let bytes = tui_protocol::decode_base64(&result.bytes_b64)
                .map_err(|error| protocol_error(error.to_string()))?;
            Ok(AdapterReply::BlobChunk {
                bytes,
                next_offset: result.next_offset,
            })
        }
        method::BLOB_PUT => {
            let result: BlobPutResult = decode_value(value)?;
            Ok(AdapterReply::BlobPut {
                next_offset: result.next_offset,
            })
        }
        _ => Ok(AdapterReply::Done),
    }
}

fn decode_value<T: serde::de::DeserializeOwned>(value: Value) -> Result<T, AdapterError> {
    serde_json::from_value(value).map_err(|error| protocol_error(error.to_string()))
}

fn adapter_error_from_response(error: tui_protocol::ResponseError) -> AdapterError {
    if let Some(data) = &error.data
        && let Some(inner) = data.get("error")
        && let Ok(error) = serde_json::from_value::<AdapterError>(inner.clone())
    {
        return error;
    }
    protocol_error(error.message)
}

fn protocol_error(message: impl Into<String>) -> AdapterError {
    AdapterError {
        code: ErrorCode::Protocol,
        message: message.into(),
        retryable: false,
        session: None,
        turn: None,
    }
}
