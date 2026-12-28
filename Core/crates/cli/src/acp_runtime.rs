//! Runtime assembly for the ACP `session/prompt` turn.
//!
//! This module is the seam between the pure `reasonix-acp` decision tables and
//! the already-migrated `reasonix-agent` turn machine: it builds the provider
//! client, tool registry, transcript session, event sink, and permission gate
//! for one live ACP session, then hands the assembled [`AgentRuntime`] back to
//! the CLI frame loop. The turn semantics live in the agent crate; nothing here
//! reimplements a sampling or tool round.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use reasonix_agent::{Agent, AgentConfig, Gate, GateVerdict, Sink};
use reasonix_contract::eventwire::event::Event;
use reasonix_contract::memory_recall::MemoryRecallAudit;
use reasonix_provider::config::{ClientConfig, build_client};
use reasonix_provider::{Provider, ProviderError};
use reasonix_state::sessionstore::Session;
use reasonix_tools::Registry;
use reasonix_tools::wiring::{
    ExternalToolDescriptor, WireEnv, assemble_tools_with_env, register_external_tools,
};

use reasonix_acp::client_io::{ClientError, ClientErrorKind, ClientNotifier, ClientRequester};
use reasonix_acp::dispatch::{AgentEventKind, raw_input, tool_kind, tool_locations};
use reasonix_acp::errors::RpcError;
use reasonix_acp::jsonrpc::{OutboundIdAllocator, notification_frame, request_frame};
use reasonix_acp::permission::{
    PermissionDecision, PermissionRequestResult, PermissionToolCall, resolve_permission,
};
use reasonix_acp::update_sink::{AgentEvent, SinkContext, ToolEvent, publish, updates_for};
use reasonix_session::target_access::AssembledTargetAccess;
use serde_json::Value;

use crate::acp::{SessionEntry, Shared};

// ---- Outbound channel ---------------------------------------------------------

/// Correlates agent → client requests and pushes notifications over the shared
/// writer channel. Replies arrive on the reader thread, which hands them back
/// through the oneshot this channel registered when the request went out.
pub struct Outbound {
    pending: Mutex<
        std::collections::HashMap<Value, std::sync::mpsc::Sender<Result<Value, ClientError>>>,
    >,
    alloc: Mutex<OutboundIdAllocator>,
    writer: Mutex<std::sync::mpsc::Sender<Vec<u8>>>,
}

impl Outbound {
    pub fn new(writer: std::sync::mpsc::Sender<Vec<u8>>) -> Self {
        Self {
            pending: Mutex::new(std::collections::HashMap::new()),
            alloc: Mutex::new(OutboundIdAllocator::default()),
            writer: Mutex::new(writer),
        }
    }

    fn send_frame(&self, frame: Vec<u8>) -> Result<(), ClientError> {
        let writer = self.writer.lock().expect("outbound writer lock");
        writer
            .send(frame)
            .map_err(|_| ClientError::transport("stdout channel closed"))
    }

    /// Resolves an inbound response frame by its request id.
    pub fn resolve(
        &self,
        id: Value,
        result: Option<Value>,
        error: Option<reasonix_acp::errors::RpcErrorBody>,
    ) {
        let tx = self.pending.lock().expect("pending lock").remove(&id);
        let Some(tx) = tx else { return };
        let reply = match error {
            Some(body) => Err(ClientError {
                kind: ClientErrorKind::Transport,
                message: body.message,
            }),
            None => Ok(result.unwrap_or(Value::Null)),
        };
        let _ = tx.send(reply);
    }
}

impl ClientNotifier for Outbound {
    fn notify(&self, method: &str, params: Value) {
        let _ = self.send_frame(notification_frame(method, Some(params)));
    }
}

impl ClientRequester for Outbound {
    fn request(
        &self,
        method: &str,
        params: Value,
        _timeout: Option<Duration>,
    ) -> Result<Value, ClientError> {
        let id = self.alloc.lock().expect("id allocator lock").next_id();
        let (tx, rx) = std::sync::mpsc::channel();
        self.pending
            .lock()
            .expect("pending lock")
            .insert(id.clone(), tx);
        let frame = request_frame(&id, method, Some(params));
        if let Err(err) = self.send_frame(frame) {
            self.pending.lock().expect("pending lock").remove(&id);
            return Err(err);
        }
        let reply = rx.recv().map_err(|_| ClientError::cancelled());
        match reply {
            Ok(Ok(value)) => Ok(value),
            Ok(Err(err)) => Err(err),
            Err(err) => {
                self.pending.lock().expect("pending lock").remove(&id);
                Err(err)
            }
        }
    }
}

// ---- Assembled runtime --------------------------------------------------------

/// The live turn machine for one session: the agent, its transcript, and the
/// shared message-id handle the sink reads chunk ids from.
pub struct AgentRuntime {
    pub agent: Arc<Agent>,
    pub session: Arc<Session>,
}

/// A dispatch card held between the eager `tool_dispatch` event and the gate
/// check that needs the original call id and arguments.
#[derive(Debug, Clone)]
pub struct PendingCall {
    pub id: String,
    pub name: String,
    pub args: String,
}

/// Event sink that translates agent events into ACP `session/update` frames.
struct AcpSink {
    shared: Arc<Shared>,
    session_id: String,
    cwd: String,
    message_id: Arc<Mutex<Option<String>>>,
}

impl Sink for AcpSink {
    fn emit(&self, event: Event) {
        let kind = match event.kind.as_str() {
            reasonix_agent::sink::kind::TEXT => AgentEventKind::Text,
            reasonix_agent::sink::kind::REASONING => AgentEventKind::Reasoning,
            reasonix_agent::sink::kind::TOOL_DISPATCH => AgentEventKind::ToolDispatch,
            reasonix_agent::sink::kind::TOOL_RESULT => AgentEventKind::ToolResult,
            reasonix_agent::sink::kind::NOTICE => AgentEventKind::Notice,
            _ => return,
        };

        let card = event.tool.clone().unwrap_or_default();
        if kind == AgentEventKind::ToolDispatch
            && !card.partial
            && !card.refreshed
            && let Ok(inner) = self.shared.inner.lock()
            && let Some(entry) = inner.sessions.get(&self.session_id)
        {
            entry
                .pending_calls
                .lock()
                .expect("pending calls lock")
                .push_back(PendingCall {
                    id: card.id.clone(),
                    name: card.name.clone(),
                    args: card.args.clone(),
                });
        }

        let text = match kind {
            AgentEventKind::Reasoning => event.reasoning.clone(),
            _ => event.text.clone(),
        };
        let tool = ToolEvent {
            id: card.id.clone(),
            name: card.name.clone(),
            args: card.args.clone(),
            output: card.output.clone(),
            error: card.err.clone(),
            partial: card.partial,
            refreshed: card.refreshed,
            output_diff: card.output_diff,
        };
        let agent_event = AgentEvent {
            kind,
            text,
            tool,
            code: event.code.clone(),
            detail: event.detail.clone(),
            compacted_messages: 0,
            todos: Vec::new(),
        };

        let message_id = self.message_id.lock().expect("message id lock").clone();
        let context = SinkContext {
            session_id: self.session_id.clone(),
            cwd: self.cwd.clone(),
            message_id,
        };
        let updates = updates_for(&agent_event, &context);
        publish(self.shared.outbound.as_ref(), &self.session_id, updates);
    }

    // The ACP session/update vocabulary carries no memory-recall channel, so
    // this terminal sink drops the audit deliberately.
    fn record_memory_recall(&self, _a: MemoryRecallAudit) {}
}

/// Permission gate: read-only calls pass through; every other call goes through
/// a `session/request_permission` round-trip. Every transport, parse, or
/// cancelled reply fails closed (deny), matching the reference fail-closed
/// posture.
struct AcpGate {
    shared: Arc<Shared>,
    session_id: String,
    cwd: String,
}

impl Gate for AcpGate {
    fn check(&self, tool_name: &str, args: &Value, read_only: bool) -> Result<bool, String> {
        if read_only {
            return Ok(true);
        }

        let card = self.pop_card(tool_name);
        let raw_args = serde_json::to_string(args).unwrap_or_default();
        let tool_call = PermissionToolCall {
            tool_call_id: card.id,
            name: Some(card.name.clone()),
            title: Some(card.name.clone()),
            kind: Some(tool_kind(tool_name).to_owned()),
            status: Some("pending".to_owned()),
            raw_input: raw_input(&raw_args),
            locations: tool_locations(tool_name, &raw_args, &self.cwd),
            content: None,
            meta: None,
        };
        let params = reasonix_acp::permission::PermissionRequestParams {
            session_id: self.session_id.clone(),
            tool_call,
            options: reasonix_acp::permission::fresh_options(),
        };
        let value = match self.shared.outbound.request(
            reasonix_acp::methods::SESSION_REQUEST_PERMISSION,
            serde_json::to_value(&params).map_err(|e| e.to_string())?,
            None,
        ) {
            Ok(value) => value,
            Err(_) => return Ok(false),
        };
        let result: PermissionRequestResult =
            serde_json::from_value(value).map_err(|e| e.to_string())?;
        match resolve_permission(&result) {
            PermissionDecision::Grant(grant) => Ok(grant.allow),
            PermissionDecision::Deny => Ok(false),
        }
    }

    fn check_verdict(&self, tool_name: &str, args: &Value, read_only: bool) -> GateVerdict {
        match self.check(tool_name, args, read_only) {
            Ok(allow) => GateVerdict {
                allow,
                ..GateVerdict::default()
            },
            Err(reason) => GateVerdict {
                allow: false,
                reason,
                ..GateVerdict::default()
            },
        }
    }
}

impl AcpGate {
    fn pop_card(&self, tool_name: &str) -> PendingCall {
        let Ok(inner) = self.shared.inner.lock() else {
            return Self::synthetic_card(tool_name);
        };
        let Some(entry) = inner.sessions.get(&self.session_id) else {
            return Self::synthetic_card(tool_name);
        };
        let mut queue = entry.pending_calls.lock().expect("pending calls lock");
        let position = queue.iter().position(|card| card.name == tool_name);
        match position {
            Some(index) => queue.remove(index).expect("card present at position"),
            None => Self::synthetic_card(tool_name),
        }
    }

    fn synthetic_card(tool_name: &str) -> PendingCall {
        PendingCall {
            id: format!("perm-{tool_name}"),
            name: tool_name.to_owned(),
            args: String::new(),
        }
    }
}

// ---- Builder ------------------------------------------------------------------

/// Extension/MCP tools the host resolved before this runtime opens. The ACP
/// lane does not build an ext snapshot yet; the MCP lifecycle seam fills this
/// in a later lane. An empty list leaves the built-in registry unchanged,
/// matching a runtime with no configured server.
fn external_tools_for(_shared: &Shared, _entry: &SessionEntry) -> Vec<ExternalToolDescriptor> {
    Vec::new()
}

/// Assembles the turn machine for a session, resolving the selected model from
/// the shared config and wiring the provider, registry, transcript, sink, and
/// gate onto the agent crate's turn loop.
pub(crate) fn build_runtime(
    shared: &Arc<Shared>,
    entry: &SessionEntry,
) -> Result<Arc<AgentRuntime>, RpcError> {
    let config = shared.config.clone();
    let model_ref = entry
        .model_ref
        .clone()
        .unwrap_or_else(|| config.default_model.clone());
    let provider_entry = config
        .resolve_model(&model_ref)
        .ok_or_else(|| RpcError::internal(format!("unknown model: {model_ref}")))?;

    let api_key = if provider_entry.api_key_env.is_empty() {
        String::new()
    } else {
        std::env::var(&provider_entry.api_key_env).unwrap_or_default()
    };

    let mut client_config = ClientConfig::new(
        &provider_entry.name,
        &provider_entry.base_url,
        &provider_entry.model,
    );
    client_config.api_key = api_key;
    client_config.key_env = provider_entry.api_key_env.clone();
    client_config.effort = provider_entry.effort.clone();
    client_config.thinking = provider_entry.thinking.clone();
    client_config.reasoning_protocol = provider_entry.reasoning_protocol.clone();
    client_config.supported_efforts = provider_entry.supported_efforts.clone();
    client_config.headers = provider_entry.headers.clone();
    client_config.vision = provider_entry.vision;
    client_config.vision_detail = provider_entry.vision_detail.clone();
    client_config.max_output_tokens = provider_entry.max_output_tokens;
    client_config.idle_timeout_seconds = provider_entry.idle_timeout_seconds.max(0) as u64;
    client_config.chat_url = provider_entry.chat_url.clone();
    client_config.request_url = provider_entry.request_url.clone();
    // The same decision the account client takes: auto/env read the process
    // proxy, a custom one routes every provider except its direct hosts, and a
    // value the graph cannot dial fails the build instead of going direct.
    client_config.proxy = crate::net_proxy::endpoint(
        &config.network_proxy_spec(),
        reasonix_config::ProxyTarget::from_url(&provider_entry.base_url),
    )
    .map_err(|problem| RpcError::internal(format!("provider: {problem}")))?;

    let client = build_client(&client_config)
        .map_err(|err: ProviderError| RpcError::internal(format!("provider: {err}")))?;
    let provider: Arc<dyn Provider> = Arc::new(client);

    let mut wire_env = WireEnv::new(entry.cwd.clone());
    wire_env.read_roots = entry.additional_dirs.clone();
    // The configured foreground cap reaches the bash tool; an unset or zero
    // entry resolves to the built-in host cap in the assembly layer.
    wire_env.bash_timeout = config.tools.bash_timeout_duration();
    // The hub's own delegation seam (Go `NewRunner` inside `NewController`):
    // bound, the two cards run a child; left `None`, each refuses unbound.
    let delegation = reasonix_session::delegation::HubDelegation::new(
        &entry.cwd,
        &provider_entry.model,
        &config.agent.system_prompt,
        // The child borrows this entry's client, so it runs at this posture.
        &provider_entry.effort,
        // This seam is the table's only reader: the ACP lane builds its runtime
        // per session and never through the hub's open path.
        Arc::new(reasonix_session::delegation::SubagentRunTable::default()),
    );
    wire_env.delegation_runner = Some(delegation.clone());
    wire_env.subagent_store = Some(delegation.clone());
    let assembled = Arc::new(assemble_tools_with_env(&wire_env));
    // Extension/MCP contributions merge after the built-in batch. The ACP
    // lane has no ext snapshot yet; the MCP lifecycle seam fills this in a
    // later lane, and an empty list leaves the built-in surface unchanged.
    let external_tools = external_tools_for(shared, entry);
    register_external_tools(assembled.registry(), &external_tools);
    let registry: Arc<Registry> = assembled.registry_arc();

    let system_prompt = config.agent.system_prompt.clone();
    let session = Arc::new(Session::new(&system_prompt));

    let sink: Arc<dyn Sink> = Arc::new(AcpSink {
        shared: shared.clone(),
        session_id: entry.session_id.clone(),
        cwd: entry.cwd.clone(),
        message_id: entry.message_id.clone(),
    });

    let agent_config = AgentConfig {
        model_ref: provider_entry.model.clone(),
        system_prompt: system_prompt.clone(),
        temperature: (config.agent.temperature != 0.0).then_some(config.agent.temperature),
        ..AgentConfig::default()
    };
    let child_provider = provider.clone();
    let agent = Agent::new(
        agent_config,
        provider,
        registry.clone(),
        session.clone(),
        sink,
    );
    let gate = Arc::new(AcpGate {
        shared: shared.clone(),
        session_id: entry.session_id.clone(),
        cwd: entry.cwd.clone(),
    });
    agent.set_gate(gate);
    // The path policy is bound where the runtime is assembled, so admission
    // runs the check the registry itself was built under; an unbound seam
    // refuses every file call as unconfigured.
    agent.set_target_access(Arc::new(AssembledTargetAccess::new(assembled)));
    // A child borrows this session's authority: the live registry, the same
    // provider, gate and admission. No transcript on disk yet, so the record
    // cell stays empty and a run is ephemeral (Go `EphemeralSubagentRun`).
    delegation.bind_runtime(reasonix_session::delegation::ChildRuntime::new(
        registry,
        child_provider,
        agent.gate(),
        agent.asker(),
        agent.target_access(),
        Arc::new(Mutex::new(String::new())),
    ));

    Ok(Arc::new(AgentRuntime {
        agent: Arc::new(agent),
        session,
    }))
}
