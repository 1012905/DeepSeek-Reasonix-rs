//! ACP v1 stdio service for `reasonix acp`.
//!
//! This is the runtime seam the pure `reasonix-acp` protocol crate leaves open:
//! an NDJSON JSON-RPC 2.0 frame loop over stdin/stdout, an in-process session
//! table, and the handlers that dispatch the handshake, session lifecycle,
//! mode, config-option, and prompt calls into the agent crate's turn machine.
//!
//! The reader thread drains stdin; a worker thread serializes request
//! handling; a writer thread owns stdout. Outbound `session/request_permission`
//! requests are correlated by id on the reader thread and woken on reply.
//! Cancellation (`session/cancel` and `$/cancel_request`) reaches the running
//! turn directly from the reader thread so it is never queued behind a blocked
//! handler.

use std::collections::{BTreeMap, VecDeque};
use std::io::{Read as _, Write as _};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use reasonix_acp::cancel::flight_key;
use reasonix_acp::caps::{authenticate, initialize_result};
use reasonix_acp::dirs_vet::{self, ExtraRootVetter, ROOT_NOT_DIRECTORY, RootRefusal};
use reasonix_acp::errors::RpcError;
use reasonix_acp::frame::next_frame;
use reasonix_acp::jsonrpc::{DispatchFrame, Envelope, classify, error_frame, success_frame};
use reasonix_acp::lifecycle::{self, validate_session_id};
use reasonix_acp::message_ids::MessageIds;
use reasonix_acp::methods::{
    AUTHENTICATE, INITIALIZE, SESSION_CANCEL, SESSION_CLOSE, SESSION_DELETE, SESSION_LIST,
    SESSION_LOAD, SESSION_NEW, SESSION_PROMPT, SESSION_RESUME, SESSION_SET_CONFIG_OPTION,
    SESSION_SET_MODE, SESSION_STATUS,
};
use reasonix_acp::session_cancel::handle_cancel;
use reasonix_acp::session_config_option::{ConfigAxis, ConfigBackend, apply_option, find_option};
use reasonix_acp::session_id::{SessionIdSource, new_session_id};
use reasonix_acp::session_list::{merge_sessions, validate_list_params};
use reasonix_acp::session_mode::{ModeBackend, ModeDecisionContext, apply_mode, decide_mode};
use reasonix_acp::session_open::{
    LiveOpen, OpenBranch, PersistedOpen, decide_open, session_modes_state,
};
use reasonix_acp::session_prompt::{
    AdmissionGate, PromptOutcome, admit, classify_run, empty_prompt_error, flatten_prompt,
    stop_reason, turn_failed_error,
};
use reasonix_acp::status::{
    ReasonixFinalReadiness, ReasonixSessionStatus, ReasonixStatusGoal, ReasonixStatusUsage,
    ReasonixTurnOutcome, STATUS_SCHEMA_VERSION, SessionSandboxState, SessionStatusParams,
    normalize_effort, normalize_state, normalize_work_mode,
};
use reasonix_acp::tool_approval::{
    build_option as approval_build_option, normalize_mode as approval_normalize, starting_posture,
};
use reasonix_acp::update::{SessionUpdate, build_usage_update};
use reasonix_acp::update_sink::FlightRegistry;
use reasonix_acp::wire::{
    ContentBlock, SessionCloseResult, SessionConfigOption, SessionConfigSelectOption,
    SessionDeleteResult, SessionIdParams, SessionInfo, SessionListParams, SessionListResult,
    SessionNewParams, SessionNewResult, SessionOpenParams, SessionOpenResult, SessionPromptParams,
    SessionPromptResult, SessionSetModeParams, SetSessionConfigOptionParams,
    SetSessionConfigOptionResult, StopReason, require_absolute_cwd, validate_mcp_server,
};
use reasonix_config::Config;
use reasonix_serve::boot::arm_secrets;
use serde_json::Value;

use crate::acp_runtime::{AgentRuntime, Outbound, PendingCall, build_runtime};
use crate::build_info::BuildInfo;
use crate::flags::ParsedFlags;
use crate::permission::{ApprovalMode, parse_permission_mode};
use crate::preset::parse_runtime_profile;

// ---- In-process session state ------------------------------------------------

/// One live session held in this process. The runtime agent, transcript, and
/// event sink are assembled lazily on the first prompt; the fields below are the
/// advertised ACP surface plus the seam handles that assembly attaches to.
pub(crate) struct SessionEntry {
    pub(crate) session_id: String,
    pub(crate) cwd: String,
    pub(crate) additional_dirs: Vec<String>,
    pub(crate) mode_id: String,
    pub(crate) work_mode: String,
    pub(crate) tool_approval: String,
    pub(crate) model_ref: Option<String>,
    pub(crate) runtime: Mutex<Option<Arc<AgentRuntime>>>,
    pub(crate) ids: Mutex<MessageIds>,
    pub(crate) turn_seq: Mutex<u64>,
    pub(crate) pending_calls: Mutex<VecDeque<PendingCall>>,
    pub(crate) message_id: Arc<Mutex<Option<String>>>,
    pub(crate) busy: AtomicBool,
}

impl Clone for SessionEntry {
    fn clone(&self) -> Self {
        Self {
            session_id: self.session_id.clone(),
            cwd: self.cwd.clone(),
            additional_dirs: self.additional_dirs.clone(),
            mode_id: self.mode_id.clone(),
            work_mode: self.work_mode.clone(),
            tool_approval: self.tool_approval.clone(),
            model_ref: self.model_ref.clone(),
            runtime: Mutex::new(self.runtime.lock().ok().and_then(|slot| slot.clone())),
            ids: Mutex::new(self.ids.lock().expect("ids lock").clone()),
            turn_seq: Mutex::new(*self.turn_seq.lock().expect("turn seq lock")),
            pending_calls: Mutex::new(
                self.pending_calls
                    .lock()
                    .expect("pending calls lock")
                    .clone(),
            ),
            message_id: self.message_id.clone(),
            busy: AtomicBool::new(self.busy.load(Ordering::SeqCst)),
        }
    }
}

pub(crate) struct Inner {
    pub(crate) sessions: BTreeMap<String, SessionEntry>,
    /// Startup permission-mode ceiling; empty means uncapped.
    ceiling: String,
    /// Default work profile carried from `--profile`.
    work_mode: String,
    status_sequence: u64,
    /// In-flight prompt flights, keyed by normalized request id, mapped to the
    /// session they drive so `$/cancel_request` can reach the turn.
    active_flights: Mutex<BTreeMap<String, String>>,
}

impl Inner {
    fn require(&self, method: &str, id: &str) -> Result<&SessionEntry, RpcError> {
        self.sessions
            .get(id)
            .ok_or_else(|| reasonix_acp::extensions::unknown_session(method, id))
    }

    fn require_mut(&mut self, method: &str, id: &str) -> Result<&mut SessionEntry, RpcError> {
        self.sessions
            .get_mut(id)
            .ok_or_else(|| reasonix_acp::extensions::unknown_session(method, id))
    }

    /// The advertised selectors for a session: work mode, tool approval, and
    /// model.
    fn config_options(
        entry: &SessionEntry,
        ceiling: &str,
        config: &Config,
    ) -> Vec<SessionConfigOption> {
        let current_model = entry
            .model_ref
            .clone()
            .unwrap_or_else(|| config.default_model.clone());
        vec![
            work_mode_option(&entry.work_mode),
            approval_build_option(&entry.tool_approval, ceiling),
            model_option(config, &current_model),
        ]
    }
}

/// CSPRNG-backed v4 session-id source.
struct RandomId;

impl SessionIdSource for RandomId {
    fn next_bytes(&mut self) -> [u8; 16] {
        let mut bytes = [0u8; 16];
        let _ = getrandom::fill(&mut bytes);
        bytes
    }
}

fn random_prefix() -> String {
    let mut bytes = [0u8; 6];
    let _ = getrandom::fill(&mut bytes);
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

// ---- Flag resolution ---------------------------------------------------------

fn ceiling_from_flags(flags: &ParsedFlags) -> String {
    let raw = flags.value("permission-mode").unwrap_or("");
    if raw.trim().is_empty() {
        return String::new();
    }
    let Ok(mode) = parse_permission_mode(raw) else {
        return String::new();
    };
    match mode.approval {
        ApprovalMode::ReadOnly => "readOnly".to_owned(),
        ApprovalMode::Auto => "auto".to_owned(),
        ApprovalMode::DontAsk => "dontAsk".to_owned(),
        ApprovalMode::Yolo => "yolo".to_owned(),
        ApprovalMode::Ask | ApprovalMode::AskAllowEdits | ApprovalMode::Plan => "ask".to_owned(),
    }
}

fn work_mode_from_flags(flags: &ParsedFlags) -> String {
    let raw = flags.value("profile").unwrap_or("");
    match parse_runtime_profile(raw) {
        Ok(crate::preset::TokenMode::Economy) => "economy".to_owned(),
        Ok(crate::preset::TokenMode::Delivery) => "delivery".to_owned(),
        Ok(crate::preset::TokenMode::Full) | Err(_) => "balanced".to_owned(),
    }
}

fn work_mode_option(current: &str) -> SessionConfigOption {
    let current = normalize_work_mode(current);
    let options = ["economy", "balanced", "delivery"]
        .into_iter()
        .map(|value| SessionConfigSelectOption {
            value: value.to_owned(),
            name: value.to_owned(),
            description: None,
        })
        .collect();
    SessionConfigOption {
        id: "work_mode".to_owned(),
        name: "Work Mode".to_owned(),
        description: None,
        category: Some("work_mode".to_owned()),
        r#type: "select".to_owned(),
        current_value: current,
        options,
    }
}

fn model_option(config: &Config, current: &str) -> SessionConfigOption {
    let mut options = Vec::new();
    for provider in &config.providers {
        for model in provider.model_list() {
            let value = format!("{}/{}", provider.name, model);
            options.push(SessionConfigSelectOption {
                value,
                name: model,
                description: None,
            });
        }
    }
    SessionConfigOption {
        id: "model".to_owned(),
        name: "Model".to_owned(),
        description: None,
        category: Some("model".to_owned()),
        r#type: "select".to_owned(),
        current_value: current.to_owned(),
        options,
    }
}

// ---- Handler seams ------------------------------------------------------------

/// Records a mode change onto the in-memory entry.
struct EntryModeBackend<'a> {
    entry: &'a mut SessionEntry,
}

impl ModeBackend for EntryModeBackend<'_> {
    fn set_plan_mode(&mut self, _on: bool) {}
    fn clear_goal(&mut self) {}
    fn set_auto_approve_tools(&mut self, _on: bool) {}
    fn set_tool_approval_mode(&mut self, approval: &str) {
        self.entry.tool_approval = approval.to_owned();
    }
    fn goal_status(&self) -> String {
        String::new()
    }
}

/// Config-backend seam handed to `apply_option`. The model axis records its
/// selection on the entry after the backend call; composition/effort axes
/// report their unmigrated error.
struct EntryConfigBackend;

impl ConfigBackend for EntryConfigBackend {
    fn select_composition(&mut self, _value: &str) -> Result<(), String> {
        Err("agent composition backend is not migrated in this build".to_owned())
    }
    fn switch_model(&mut self, _value: &str) -> Result<(), String> {
        Ok(())
    }
    fn switch_effort(&mut self, _value: &str) -> Result<(), String> {
        Err("effort switch backend is not migrated in this build".to_owned())
    }
    fn switch_profile(&mut self, _value: &str) -> Result<(), String> {
        Ok(())
    }
    fn switch_tool_approval(&mut self, _value: &str) -> Result<(), String> {
        Ok(())
    }
}

/// Filesystem-backed extra-root vetter for the live slice: a declared folder
/// must exist and be a directory. The richer workspace-root rules (protected,
/// owned, covered, too broad) belong to the config/grant runtime and stay
/// unmigrated here; existence and directory shape are checked against the FS.
struct FsRootVetter;

impl ExtraRootVetter for FsRootVetter {
    fn vet_extra_root(
        &self,
        _cwd: &str,
        dir: &str,
        _existing: &[String],
    ) -> Result<String, RootRefusal> {
        let metadata = std::fs::metadata(dir).map_err(|_| RootRefusal {
            code: ROOT_NOT_DIRECTORY,
        })?;
        if !metadata.is_dir() {
            return Err(RootRefusal {
                code: ROOT_NOT_DIRECTORY,
            });
        }
        std::fs::canonicalize(dir)
            .map_err(|_| RootRefusal {
                code: ROOT_NOT_DIRECTORY,
            })
            .map(|path| path.to_string_lossy().into_owned())
    }
}

pub(crate) struct Shared {
    pub(crate) inner: Mutex<Inner>,
    pub(crate) config: Arc<Config>,
    pub(crate) flights: FlightRegistry,
    pub(crate) outbound: Arc<Outbound>,
    pub(crate) runtime: Arc<tokio::runtime::Runtime>,
    pub(crate) agent_version: String,
}

fn handle_request(
    shared: &Arc<Shared>,
    method: &str,
    params: Option<Value>,
) -> Result<Value, RpcError> {
    let mut inner = shared.inner.lock().expect("inner lock");
    match method {
        INITIALIZE => {
            let result = initialize_result("reasonix", &shared.agent_version);
            Ok(serde_json::to_value(result).expect("initialize result serializes"))
        }
        AUTHENTICATE => {
            let result = authenticate(params.as_ref())?;
            Ok(serde_json::to_value(result).expect("authenticate result serializes"))
        }
        SESSION_NEW => Ok(session_new(&mut inner, &shared.config, params)?),
        SESSION_LOAD | SESSION_RESUME => {
            let replay = method == SESSION_LOAD;
            Ok(session_open(&mut inner, shared, params, method, replay)?)
        }
        SESSION_LIST => Ok(session_list(&inner, params)?),
        SESSION_SET_MODE => Ok(session_set_mode(&mut inner, params)?),
        SESSION_SET_CONFIG_OPTION => Ok(session_set_config_option(
            &mut inner,
            &shared.config,
            params,
        )?),
        SESSION_CLOSE => Ok(session_close(&mut inner, params)?),
        SESSION_DELETE => Ok(session_delete(&mut inner, params)?),
        SESSION_STATUS => Ok(session_status(&mut inner, params)?),
        other => Err(RpcError::method_not_found(other)),
    }
}

impl reasonix_acp::session_cancel::CancelRegistry for Inner {
    fn abort(&mut self, id: &str) -> bool {
        let Some(entry) = self.sessions.get(id) else {
            return false;
        };
        if let Some(runtime) = entry.runtime.lock().expect("runtime lock").as_ref() {
            runtime.agent.cancel();
        }
        true
    }
}

// ---- Handlers -----------------------------------------------------------------

/// The ACP boot load, with the `[secrets]` read deny-lists armed on the way out:
/// the globals are process-wide and `run` builds no session until this returns,
/// so the first child spawn is already filtered.
pub fn load_config() -> Config {
    let path = reasonix_config::paths::user_config_path();
    let config = if path.as_os_str().is_empty() {
        Config::default()
    } else {
        Config::load(&[path]).unwrap_or_default()
    };
    arm_secrets(&config);
    config
}

fn session_new(
    inner: &mut Inner,
    config: &Config,
    params: Option<Value>,
) -> Result<Value, RpcError> {
    let params: SessionNewParams = serde_json::from_value(params.clone().unwrap_or(Value::Null))
        .map_err(|e| RpcError::invalid_params(format!("session/new: {e}")))?;

    let cwd = params.cwd.clone().unwrap_or_default();
    require_absolute_cwd("session/new", &cwd)?;

    let dirs = params.additional_directories.clone().unwrap_or_default();
    dirs_vet::vet_additional_dirs(&cwd, &dirs, &FsRootVetter).map_err(|err| {
        RpcError::invalid_params(err.message.clone())
            .with_data(serde_json::json!({"code": err.code}))
    })?;

    for spec in params.mcp_servers.clone().unwrap_or_default() {
        validate_mcp_server(&spec)
            .map_err(|message| RpcError::invalid_params(format!("session/new: {message}")))?;
    }

    let mut source = RandomId;
    let session_id = new_session_id(&mut source);
    let tool_approval = starting_posture(&inner.ceiling);
    let ids = MessageIds::with_prefix(&random_prefix()).expect("message prefix is valid hex");
    let entry = SessionEntry {
        session_id: session_id.clone(),
        cwd,
        additional_dirs: dirs,
        mode_id: reasonix_acp::session_open::MODE_NORMAL.to_owned(),
        work_mode: inner.work_mode.clone(),
        tool_approval,
        model_ref: None,
        runtime: Mutex::new(None),
        ids: Mutex::new(ids),
        turn_seq: Mutex::new(0),
        pending_calls: Mutex::new(VecDeque::new()),
        message_id: Arc::new(Mutex::new(None)),
        busy: AtomicBool::new(false),
    };
    inner.sessions.insert(session_id.clone(), entry);
    let entry = inner
        .sessions
        .get(&session_id)
        .expect("inserted session present")
        .clone();

    let modes = session_modes_state(None);
    let config_options = Inner::config_options(&entry, &inner.ceiling, config);
    let result = SessionNewResult {
        session_id,
        models: None,
        modes: Some(modes),
        config_options: Some(config_options),
    };
    Ok(serde_json::to_value(result).expect("session/new result serializes"))
}

fn session_open(
    inner: &mut Inner,
    shared: &Shared,
    params: Option<Value>,
    method: &str,
    replay: bool,
) -> Result<Value, RpcError> {
    let params: SessionOpenParams =
        serde_json::from_value(params.clone().unwrap_or(Value::Null))
            .map_err(|e| RpcError::invalid_params(format!("{method}: {e}")))?;
    validate_session_id(method, &params.session_id)?;

    let live = inner
        .sessions
        .get(&params.session_id)
        .map(|entry| LiveOpen {
            cleanup_pending: false,
            additional_directories: entry.additional_dirs.clone(),
            current_mode_id: entry.mode_id.clone(),
        });
    let persisted: Option<PersistedOpen> = None;
    let request_dirs = params.additional_directories.clone().unwrap_or_default();
    let decision = decide_open(
        method,
        &params.session_id,
        live.as_ref(),
        persisted.as_ref(),
        &request_dirs,
        replay,
    )?;

    match decision.branch {
        OpenBranch::Live => {
            let entry = inner.require(method, &params.session_id)?.clone();
            let modes = session_modes_state(Some(&entry.mode_id));
            let config_options = Inner::config_options(&entry, &inner.ceiling, &shared.config);
            let replay_updates = if replay {
                build_replay_updates(&entry)
            } else {
                Vec::new()
            };
            if !replay_updates.is_empty() {
                reasonix_acp::update_sink::publish(
                    shared.outbound.as_ref(),
                    &params.session_id,
                    replay_updates,
                );
            }
            let result = SessionOpenResult {
                models: None,
                modes: Some(modes),
                config_options: Some(config_options),
            };
            Ok(serde_json::to_value(result).expect("session/open result serializes"))
        }
        OpenBranch::Persisted => Err(RpcError::internal(format!(
            "{method}: persisted transcript recovery is not migrated in this build"
        ))),
        OpenBranch::Unknown => Err(reasonix_acp::extensions::unknown_session(
            method,
            &params.session_id,
        )),
    }
}

/// Rebuilds the transcript burst for a live session being reloaded, from a
/// cloned entry so the handler's `inner` guard is not re-entered.
fn build_replay_updates(entry: &SessionEntry) -> Vec<SessionUpdate> {
    let Some(runtime) = entry.runtime.lock().expect("runtime lock").clone() else {
        return Vec::new();
    };
    let messages = runtime.session.snapshot();
    let mut ids = entry.ids.lock().expect("ids lock");
    let replayed: Vec<String> = messages.iter().map(|_| ids.replayed()).collect();

    let mut updates = Vec::new();
    for (message, message_id) in messages.iter().zip(replayed) {
        let block = ContentBlock {
            block_type: "text".to_owned(),
            text: Some(message.content.clone()),
            ..Default::default()
        };
        let update = if message.role.as_str() == "user" {
            SessionUpdate::UserMessageChunk {
                message_id: Some(message_id),
                content: block,
                metadata: None,
            }
        } else if message.role.as_str() == "assistant" {
            SessionUpdate::AgentMessageChunk {
                message_id: Some(message_id),
                content: block,
                metadata: None,
            }
        } else {
            continue;
        };
        updates.push(update);
    }
    updates
}

fn session_list(inner: &Inner, params: Option<Value>) -> Result<Value, RpcError> {
    let params: SessionListParams =
        serde_json::from_value(params.clone().unwrap_or(Value::Null))
            .map_err(|e| RpcError::invalid_params(format!("session/list: {e}")))?;
    let filter = validate_list_params(params.cwd.as_deref(), params.cursor.as_deref())?;

    let live: Vec<SessionInfo> = inner
        .sessions
        .iter()
        .map(|(id, entry)| SessionInfo {
            session_id: id.clone(),
            cwd: entry.cwd.clone(),
            additional_directories: (!entry.additional_dirs.is_empty())
                .then(|| entry.additional_dirs.clone()),
            title: None,
            updated_at: None,
            meta: None,
        })
        .collect();
    let sessions = merge_sessions(Vec::new(), live, filter.as_deref());
    let result = SessionListResult {
        sessions,
        next_cursor: None,
    };
    Ok(serde_json::to_value(result).expect("session/list result serializes"))
}

fn session_set_mode(inner: &mut Inner, params: Option<Value>) -> Result<Value, RpcError> {
    let params: SessionSetModeParams =
        serde_json::from_value(params.clone().unwrap_or(Value::Null))
            .map_err(|e| RpcError::invalid_params(format!("session/set_mode: {e}")))?;
    validate_session_id("session/set_mode", &params.session_id)?;

    let ceiling = inner.ceiling.clone();
    let ctx = ModeDecisionContext {
        ceiling,
        goal_status: String::new(),
    };
    let action = decide_mode(&params.mode_id, &ctx)?;
    {
        let entry = inner.require_mut("session/set_mode", &params.session_id)?;
        let mut backend = EntryModeBackend { entry };
        apply_mode(&mut backend, &action);
    }

    let entry = inner
        .sessions
        .get_mut(&params.session_id)
        .expect("session present after lookup");
    entry.mode_id = action.next_mode.clone();
    if let Some(approval) = action.legacy_approval {
        entry.tool_approval = approval;
    }
    Ok(Value::Object(serde_json::Map::new()))
}

fn session_set_config_option(
    inner: &mut Inner,
    config: &Config,
    params: Option<Value>,
) -> Result<Value, RpcError> {
    let params: SetSessionConfigOptionParams =
        serde_json::from_value(params.clone().unwrap_or(Value::Null))
            .map_err(|e| RpcError::invalid_params(format!("session/set_config_option: {e}")))?;
    validate_session_id("session/set_config_option", &params.session_id)?;

    let ceiling = inner.ceiling.clone();
    let option = {
        let entry = inner.require_mut("session/set_config_option", &params.session_id)?;
        let options = Inner::config_options(entry, &ceiling, config);
        find_option(&options, &params.config_id)
            .cloned()
            .ok_or_else(|| lifecycle::unknown_config_option(&params.config_id))?
    };

    let axis = {
        let mut backend = EntryConfigBackend;
        apply_option(&mut backend, &option, &params.value, &ceiling)?
    };

    let entry = inner
        .sessions
        .get_mut(&params.session_id)
        .expect("session present after lookup");
    match axis {
        ConfigAxis::WorkMode => entry.work_mode = normalize_work_mode(&params.value),
        ConfigAxis::ToolApproval => entry.tool_approval = approval_normalize(&params.value),
        ConfigAxis::Model => {
            entry.model_ref = Some(params.value.clone());
            *entry.runtime.lock().expect("runtime lock") = None;
        }
        ConfigAxis::AgentComposition | ConfigAxis::ThoughtLevel => {}
        ConfigAxis::Unsupported => {}
    }
    let entry = entry.clone();

    let config_options = Inner::config_options(&entry, &ceiling, config);
    let result = SetSessionConfigOptionResult { config_options };
    Ok(serde_json::to_value(result).expect("config option result serializes"))
}

fn session_close(inner: &mut Inner, params: Option<Value>) -> Result<Value, RpcError> {
    let params: SessionIdParams = serde_json::from_value(params.clone().unwrap_or(Value::Null))
        .map_err(|e| RpcError::invalid_params(format!("session/close: {e}")))?;
    validate_session_id("session/close", &params.session_id)?;
    inner.sessions.remove(&params.session_id);
    Ok(serde_json::to_value(SessionCloseResult::default()).expect("close result serializes"))
}

fn session_delete(inner: &mut Inner, params: Option<Value>) -> Result<Value, RpcError> {
    let params: SessionIdParams = serde_json::from_value(params.clone().unwrap_or(Value::Null))
        .map_err(|e| RpcError::invalid_params(format!("session/delete: {e}")))?;
    validate_session_id("session/delete", &params.session_id)?;
    inner.sessions.remove(&params.session_id);
    Ok(serde_json::to_value(SessionDeleteResult::default()).expect("delete result serializes"))
}

fn session_status(inner: &mut Inner, params: Option<Value>) -> Result<Value, RpcError> {
    let params: SessionStatusParams = serde_json::from_value(params.clone().unwrap_or(Value::Null))
        .map_err(|e| RpcError::invalid_params(format!("session/status: {e}")))?;
    validate_session_id(SESSION_STATUS, &params.session_id)?;
    let entry = inner.require(SESSION_STATUS, &params.session_id)?.clone();

    inner.status_sequence += 1;
    let status = ReasonixSessionStatus {
        schema_version: STATUS_SCHEMA_VERSION,
        sequence: inner.status_sequence,
        session_id: params.session_id.clone(),
        state: normalize_state("idle").to_owned(),
        model: String::new(),
        effort: normalize_effort(None),
        mode: entry.mode_id.clone(),
        work_mode: normalize_work_mode(&entry.work_mode),
        planner_mode: "off".to_owned(),
        goal: ReasonixStatusGoal::default(),
        phase: "idle".to_owned(),
        turn_outcome: ReasonixTurnOutcome::default(),
        final_readiness: ReasonixFinalReadiness::default(),
        sandbox: SessionSandboxState::default(),
        usage: ReasonixStatusUsage::default(),
    };
    Ok(serde_json::to_value(status).expect("status snapshot serializes"))
}

// ---- Prompt turn --------------------------------------------------------------

fn session_prompt(
    shared: &Arc<Shared>,
    params: Option<Value>,
    request_id: &Value,
) -> Result<Value, RpcError> {
    let params: SessionPromptParams = serde_json::from_value(params.clone().unwrap_or(Value::Null))
        .map_err(|e| RpcError::invalid_params(format!("session/prompt: {e}")))?;
    validate_session_id("session/prompt", &params.session_id)?;
    let prompt = flatten_prompt(&params.prompt);
    if prompt.text.trim().is_empty() {
        return Err(empty_prompt_error());
    }

    let flight_key = flight_key(request_id);
    let outcome_holder = Arc::new(Mutex::new(PromptOutcome::EndTurn));
    let error_holder = Arc::new(Mutex::new(None::<String>));

    shared.flights.run(request_id, true, || {
        let runtime: Arc<AgentRuntime>;
        let turn_seq: u64;
        {
            let inner = shared.inner.lock().expect("inner lock");
            let entry = inner.require("session/prompt", &params.session_id)?;
            let admission = AdmissionGate {
                active: entry.busy.load(Ordering::SeqCst),
                deleted: false,
                maintenance: false,
                pending_config: false,
            };
            admit(&admission)?;

            if entry.runtime.lock().expect("runtime lock").is_none() {
                let runtime_assembled = build_runtime(shared, entry)?;
                *entry.runtime.lock().expect("runtime lock") = Some(runtime_assembled);
            }
            runtime = entry
                .runtime
                .lock()
                .expect("runtime lock")
                .clone()
                .expect("runtime present after assembly");
            entry.busy.store(true, Ordering::SeqCst);
            turn_seq = *entry.turn_seq.lock().expect("turn seq lock") + 1;
            *entry.turn_seq.lock().expect("turn seq lock") = turn_seq;
            let message_id = entry.ids.lock().expect("ids lock").live(1, turn_seq);
            *entry.message_id.lock().expect("message id lock") = message_id;
        }

        shared
            .inner
            .lock()
            .expect("inner lock")
            .active_flights
            .lock()
            .expect("active flights lock")
            .insert(flight_key.clone(), params.session_id.clone());

        let cancelled_before = shared.flights.is_cancelled(&flight_key);
        let outcome = shared.runtime.block_on(runtime.agent.run(&prompt.text));
        let failed = outcome.is_err();
        if let Err(err) = &outcome {
            *error_holder.lock().expect("error holder lock") = Some(err.to_string());
        }

        {
            let inner = shared.inner.lock().expect("inner lock");
            if let Some(entry) = inner.sessions.get(&params.session_id) {
                entry.busy.store(false, Ordering::SeqCst);
                *entry.message_id.lock().expect("message id lock") = None;
            }
        }
        shared
            .inner
            .lock()
            .expect("inner lock")
            .active_flights
            .lock()
            .expect("active flights lock")
            .remove(&flight_key);

        let cancelled = matches!(&outcome, Err(reasonix_agent::TurnError::Cancelled))
            || matches!(
                &outcome,
                Err(reasonix_agent::TurnError::Provider(p))
                    if matches!(p, reasonix_provider::ProviderError::Cancelled)
            )
            || cancelled_before
            || shared.flights.is_cancelled(&flight_key);
        let classified = classify_run(failed, cancelled);
        if let Ok(out) = outcome
            && let Some(usage) = out.usage
            && let Some(update) =
                build_usage_update(usage.total_tokens, usage.total_tokens.max(1), None)
        {
            reasonix_acp::update_sink::publish(
                shared.outbound.as_ref(),
                &params.session_id,
                vec![update],
            );
        }
        *outcome_holder.lock().expect("outcome holder lock") = classified;
        Ok(Value::Null)
    })?;

    let outcome = *outcome_holder.lock().expect("outcome holder lock");
    match outcome {
        PromptOutcome::TurnFailed => {
            let message = error_holder
                .lock()
                .expect("error holder lock")
                .take()
                .unwrap_or_else(|| "turn failed".to_owned());
            Err(turn_failed_error(&message))
        }
        _ => {
            let result = SessionPromptResult {
                stop_reason: stop_reason(outcome).unwrap_or(StopReason::EndTurn),
                meta: None,
            };
            Ok(serde_json::to_value(result).expect("prompt result serializes"))
        }
    }
}

fn cancel_session(shared: &Shared, session_id: &str) {
    let inner = shared.inner.lock().expect("inner lock");
    let Some(entry) = inner.sessions.get(session_id) else {
        return;
    };
    if let Some(runtime) = entry.runtime.lock().expect("runtime lock").as_ref() {
        runtime.agent.cancel();
    }
}

fn cancel_request(shared: &Shared, params: Option<&Value>) {
    shared.flights.cancel(params);
    let session_id = shared
        .inner
        .lock()
        .expect("inner lock")
        .active_flights
        .lock()
        .expect("active flights lock")
        .get(&flight_key(&params_request_id(params)))
        .cloned();
    if let Some(session_id) = session_id {
        cancel_session(shared, &session_id);
    }
}

fn params_request_id(params: Option<&Value>) -> Value {
    params
        .and_then(|value| value.get("requestId").cloned())
        .unwrap_or(Value::Null)
}

// ---- Frame loop ---------------------------------------------------------------

enum Job {
    Request {
        id: Value,
        method: String,
        params: Option<Value>,
    },
}

/// Runs the ACP stdio service until stdin closes. Returns the process exit
/// code: 0 on a clean EOF, 1 on an unrecoverable framing error.
pub fn run(flags: &ParsedFlags, info: &BuildInfo) -> i32 {
    let config = Arc::new(load_config());
    let runtime = match tokio::runtime::Runtime::new() {
        Ok(runtime) => Arc::new(runtime),
        Err(err) => {
            let _ = err;
            return 1;
        }
    };

    let (write_tx, write_rx) = std::sync::mpsc::channel::<Vec<u8>>();
    let outbound = Arc::new(Outbound::new(write_tx.clone()));
    let shared = Arc::new(Shared {
        inner: Mutex::new(Inner {
            sessions: BTreeMap::new(),
            ceiling: ceiling_from_flags(flags),
            work_mode: work_mode_from_flags(flags),
            status_sequence: 0,
            active_flights: Mutex::new(BTreeMap::new()),
        }),
        config,
        flights: FlightRegistry::new(),
        outbound,
        runtime,
        agent_version: info.version.clone(),
    });

    let (job_tx, job_rx) = std::sync::mpsc::channel::<Job>();

    let writer_handle = std::thread::spawn(move || {
        let stdout = std::io::stdout();
        let mut writer = stdout.lock();
        for frame in write_rx {
            let _ = writer.write_all(&frame);
            let _ = writer.flush();
        }
    });

    let worker_shared = shared.clone();
    let worker_tx = write_tx.clone();
    let worker_handle = std::thread::spawn(move || {
        while let Ok(job) = job_rx.recv() {
            match job {
                Job::Request { id, method, params } => {
                    let result = if method == SESSION_PROMPT {
                        session_prompt(&worker_shared, params, &id)
                    } else {
                        handle_request(&worker_shared, &method, params)
                    };
                    let frame = match result {
                        Ok(value) => success_frame(&id, &value),
                        Err(error) => error_frame(Some(&id), &error),
                    };
                    let _ = worker_tx.send(frame);
                }
            }
        }
    });

    let stdin = std::io::stdin();
    let mut reader = std::io::BufReader::new(stdin.lock());
    let mut pending: Vec<u8> = Vec::new();
    let mut chunk = [0u8; 64 << 10];

    let exit_code = 'outer: loop {
        let read = match reader.read(&mut chunk) {
            Ok(0) => break 0,
            Ok(n) => n,
            Err(_) => break 1,
        };
        pending.extend_from_slice(&chunk[..read]);

        loop {
            match next_frame(&pending) {
                Ok(Some(frame)) => {
                    let consumed = frame.consumed;
                    if !frame.is_empty() {
                        dispatch_frame(&shared, &job_tx, &write_tx, frame.line);
                    }
                    pending.drain(..consumed);
                }
                Ok(None) => break,
                Err(_) => {
                    break 'outer 1;
                }
            }
        }
    };

    drop(job_tx);
    drop(write_tx);
    let _ = worker_handle.join();
    let _ = writer_handle.join();
    exit_code
}

fn dispatch_frame(
    shared: &Arc<Shared>,
    job_tx: &std::sync::mpsc::Sender<Job>,
    write_tx: &std::sync::mpsc::Sender<Vec<u8>>,
    line: &[u8],
) {
    let envelope = match Envelope::from_slice(line) {
        Ok(envelope) => envelope,
        Err(_) => {
            let _ = write_tx.send(error_frame(None, &RpcError::parse_error()));
            return;
        }
    };

    match classify(&envelope) {
        DispatchFrame::Request { id, method, params } => {
            let _ = job_tx.send(Job::Request { id, method, params });
        }
        DispatchFrame::Notification { method, params } => {
            if method == SESSION_CANCEL {
                handle_session_cancel(shared, params.as_ref());
            }
        }
        DispatchFrame::CancelRequest { params } => {
            cancel_request(shared, params.as_ref());
        }
        DispatchFrame::Response { id, result, error } => {
            shared.outbound.resolve(id, result, error);
        }
        DispatchFrame::InvalidRequest => {
            let _ = write_tx.send(error_frame(
                envelope.id.as_ref(),
                &RpcError::invalid_request(),
            ));
        }
    }
}

fn handle_session_cancel(shared: &Shared, params: Option<&Value>) {
    let mut inner = shared.inner.lock().expect("inner lock");
    handle_cancel(params, &mut *inner);
    if let Some(session_id) = params.and_then(|value| value.get("sessionId"))
        && let Some(id) = session_id.as_str()
        && let Some(entry) = inner.sessions.get(id)
        && let Some(runtime) = entry.runtime.lock().expect("runtime lock").as_ref()
    {
        runtime.agent.cancel();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use reasonix_config::ProviderEntry;
    use reasonix_tools::builtin::target_access::CODE_TARGET_ACCESS_UNCONFIGURED;

    fn chunked_sse(frames: &[&str]) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(
            b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\n\r\n",
        );
        for frame in frames {
            let line = format!("data: {frame}\n\n");
            out.extend_from_slice(format!("{:x}\r\n", line.len()).into_bytes().as_slice());
            out.extend_from_slice(line.as_bytes());
            out.extend_from_slice(b"\r\n");
        }
        out.extend_from_slice(b"0\r\n\r\n");
        out
    }

    fn text_frame(text: &str) -> String {
        let escaped = text.replace('\\', "\\\\").replace('"', "\\\"");
        format!(r#"{{"choices":[{{"delta":{{"content":"{escaped}"}}}}]}}"#)
    }

    fn tool_call_frame(index: usize, id: &str, name: &str, arguments: &str) -> String {
        let escaped = arguments.replace('\\', "\\\\").replace('"', "\\\"");
        format!(
            r#"{{"choices":[{{"delta":{{"tool_calls":[{{"index":{index},"id":"{id}","function":{{"name":"{name}","arguments":"{escaped}"}}}}]}}}}]}}"#
        )
    }

    fn usage_frame(prompt: i64, completion: i64, finish: &str) -> String {
        format!(
            r#"{{"choices":[{{"delta":{{}},"finish_reason":"{finish}"}}],"usage":{{"prompt_tokens":{prompt},"completion_tokens":{completion},"total_tokens":{}}}}}"#,
            prompt + completion
        )
    }

    /// The canned provider: one scripted answer per connection. The ACP turn
    /// makes two sequential requests over the provider's pooled client, so an
    /// answer parked as keep-alive and then shut down resets the second round.
    async fn serve_responses(responses: Vec<Vec<u8>>) -> String {
        reasonix_testkit::relay::scripted(responses).await.base
    }

    fn write_args(target: &std::path::Path) -> String {
        format!(
            r#"{{"path":"{}","content":"admitted"}}"#,
            target.to_string_lossy().replace('\\', "/")
        )
    }

    /// Answers every `session/request_permission` the gate puts out with an
    /// `allow_once` selection, so a gated write reaches the tool.
    fn allow_every_permission(outbound: Arc<Outbound>, frames: std::sync::mpsc::Receiver<Vec<u8>>) {
        std::thread::spawn(move || {
            for frame in frames {
                let Ok(request) = serde_json::from_slice::<Value>(&frame) else {
                    continue;
                };
                if request.get("method").and_then(Value::as_str)
                    != Some(reasonix_acp::methods::SESSION_REQUEST_PERMISSION)
                {
                    continue;
                }
                outbound.resolve(
                    request.get("id").cloned().unwrap_or(Value::Null),
                    Some(serde_json::json!({
                        "outcome": {"outcome": "selected", "optionId": "allow_once"}
                    })),
                    None,
                );
            }
        });
    }

    /// A session opened on `cwd` and driven through one prompt turn: the ACP
    /// assembly must bind the path policy its own registry was assembled
    /// under, or every file call is refused as unconfigured.
    #[test]
    fn an_acp_session_admits_a_write_under_its_cwd() {
        let dir = tempfile::tempdir().expect("tmp");
        let cwd = dir.path().to_path_buf();
        let target = cwd.join("note.txt");

        let runtime = Arc::new(tokio::runtime::Runtime::new().expect("runtime"));
        let endpoint = runtime.block_on(serve_responses(vec![
            chunked_sse(&[
                &tool_call_frame(0, "call_1", "write_file", &write_args(&target)),
                &usage_frame(20, 15, "tool_calls"),
                "[DONE]",
            ]),
            chunked_sse(&[&text_frame("done."), &usage_frame(40, 6, "stop"), "[DONE]"]),
        ]));

        let config = Config {
            default_model: "test/model".to_owned(),
            providers: vec![
                serde_json::from_value::<ProviderEntry>(serde_json::json!({
                    "name": "test",
                    "base_url": endpoint,
                    "model": "model",
                }))
                .expect("provider entry decodes"),
            ],
            ..Config::default()
        };

        let (write_tx, write_rx) = std::sync::mpsc::channel::<Vec<u8>>();
        let outbound = Arc::new(Outbound::new(write_tx));
        allow_every_permission(outbound.clone(), write_rx);

        let session_id = "sess-target-access".to_owned();
        let entry = SessionEntry {
            session_id: session_id.clone(),
            cwd: cwd.to_string_lossy().into_owned(),
            additional_dirs: Vec::new(),
            mode_id: reasonix_acp::session_open::MODE_NORMAL.to_owned(),
            work_mode: "balanced".to_owned(),
            tool_approval: "ask".to_owned(),
            model_ref: None,
            runtime: Mutex::new(None),
            ids: Mutex::new(MessageIds::with_prefix("0123456789ab").expect("prefix")),
            turn_seq: Mutex::new(0),
            pending_calls: Mutex::new(VecDeque::new()),
            message_id: Arc::new(Mutex::new(None)),
            busy: AtomicBool::new(false),
        };
        let shared = Arc::new(Shared {
            inner: Mutex::new(Inner {
                sessions: BTreeMap::from([(session_id.clone(), entry.clone())]),
                ceiling: String::new(),
                work_mode: "balanced".to_owned(),
                status_sequence: 0,
                active_flights: Mutex::new(BTreeMap::new()),
            }),
            config: Arc::new(config),
            flights: FlightRegistry::new(),
            outbound,
            runtime: runtime.clone(),
            agent_version: "test".to_owned(),
        });

        let assembled = build_runtime(&shared, &entry).expect("runtime assembles");
        runtime
            .block_on(assembled.agent.run("write a note"))
            .expect("turn");

        let transcript = assembled.session.snapshot();
        let rendered = transcript
            .iter()
            .map(|message| message.content.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            !rendered.contains(CODE_TARGET_ACCESS_UNCONFIGURED),
            "the ACP session bound no path policy: {rendered}"
        );
        assert_eq!(
            std::fs::read_to_string(&target).expect("the admitted call wrote the file"),
            "admitted"
        );
    }

    /// One ACP session on `cwd` against a scripted endpoint, with a permission
    /// responder standing behind the gate.
    fn acp_session(
        runtime: Arc<tokio::runtime::Runtime>,
        endpoint: &str,
        cwd: &std::path::Path,
        session_id: &str,
    ) -> (Arc<Shared>, SessionEntry) {
        let config = Config {
            default_model: "test/model".to_owned(),
            providers: vec![
                serde_json::from_value::<ProviderEntry>(serde_json::json!({
                    "name": "test",
                    "base_url": endpoint,
                    "model": "model",
                }))
                .expect("provider entry decodes"),
            ],
            ..Config::default()
        };
        let (write_tx, write_rx) = std::sync::mpsc::channel::<Vec<u8>>();
        let outbound = Arc::new(Outbound::new(write_tx));
        allow_every_permission(outbound.clone(), write_rx);
        let entry = SessionEntry {
            session_id: session_id.to_owned(),
            cwd: cwd.to_string_lossy().into_owned(),
            additional_dirs: Vec::new(),
            mode_id: reasonix_acp::session_open::MODE_NORMAL.to_owned(),
            work_mode: "balanced".to_owned(),
            tool_approval: "ask".to_owned(),
            model_ref: None,
            runtime: Mutex::new(None),
            ids: Mutex::new(MessageIds::with_prefix("0123456789ab").expect("prefix")),
            turn_seq: Mutex::new(0),
            pending_calls: Mutex::new(VecDeque::new()),
            message_id: Arc::new(Mutex::new(None)),
            busy: AtomicBool::new(false),
        };
        let shared = Arc::new(Shared {
            inner: Mutex::new(Inner {
                sessions: BTreeMap::from([(session_id.to_owned(), entry.clone())]),
                ceiling: String::new(),
                work_mode: "balanced".to_owned(),
                status_sequence: 0,
                active_flights: Mutex::new(BTreeMap::new()),
            }),
            config: Arc::new(config),
            flights: FlightRegistry::new(),
            outbound,
            runtime,
            agent_version: "test".to_owned(),
        });
        (shared, entry)
    }

    /// The ACP turn's transcript, flattened: the text the model actually sees
    /// back from each card.
    fn transcript_text(assembled: &AgentRuntime) -> String {
        assembled
            .session
            .snapshot()
            .iter()
            .map(|message| message.content.as_str())
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// TOOL-039 residual #1: the ACP assembly binds the hub's delegation
    /// runner, so a spawned child really runs and its answer reaches the parent.
    #[test]
    fn an_acp_session_runs_a_delegated_child() {
        let dir = tempfile::tempdir().expect("tmp");
        let cwd = dir.path().to_path_buf();
        let runtime = Arc::new(tokio::runtime::Runtime::new().expect("runtime"));
        let spawn_args = serde_json::json!({
            "tasks": [{
                "title": "read the note",
                "task": "Answer with the number seven."
            }]
        })
        .to_string();
        let endpoint = runtime.block_on(serve_responses(vec![
            chunked_sse(&[
                &tool_call_frame(0, "p_call", "spawn_agents", &spawn_args),
                &usage_frame(20, 15, "tool_calls"),
                "[DONE]",
            ]),
            chunked_sse(&[
                &text_frame("the note holds seven"),
                &usage_frame(40, 4, "stop"),
                "[DONE]",
            ]),
            chunked_sse(&[
                &text_frame("delegated."),
                &usage_frame(60, 4, "stop"),
                "[DONE]",
            ]),
        ]));
        let (shared, entry) = acp_session(runtime.clone(), &endpoint, &cwd, "sess-delegation");

        let assembled = build_runtime(&shared, &entry).expect("runtime assembles");
        runtime
            .block_on(assembled.agent.run("delegate this"))
            .expect("turn");
        let rendered = transcript_text(&assembled);

        assert!(
            !rendered.contains("delegation.runner_unavailable"),
            "the ACP session bound no delegation runner: {rendered}"
        );
        assert!(
            rendered.contains("the note holds seven"),
            "the child's answer never reached the parent: {rendered}"
        );
    }

    /// The store half of the same seam: `read_subagent_result` reaches the hub
    /// store instead of refusing it as unbound.
    #[test]
    fn an_acp_session_reads_subagent_results_through_the_bound_store() {
        let dir = tempfile::tempdir().expect("tmp");
        let cwd = dir.path().to_path_buf();
        let runtime = Arc::new(tokio::runtime::Runtime::new().expect("runtime"));
        let read_args =
            serde_json::json!({ "ref": "sa_20250101_000000_000000000_0123456789ab" }).to_string();
        let endpoint = runtime.block_on(serve_responses(vec![
            chunked_sse(&[
                &tool_call_frame(0, "p_call", "read_subagent_result", &read_args),
                &usage_frame(20, 15, "tool_calls"),
                "[DONE]",
            ]),
            chunked_sse(&[
                &text_frame("nothing archived yet."),
                &usage_frame(40, 4, "stop"),
                "[DONE]",
            ]),
        ]));
        let (shared, entry) = acp_session(runtime.clone(), &endpoint, &cwd, "sess-subagent-read");

        let assembled = build_runtime(&shared, &entry).expect("runtime assembles");
        runtime
            .block_on(assembled.agent.run("read the child back"))
            .expect("turn");
        let rendered = transcript_text(&assembled);

        assert!(
            !rendered.contains("delegation.store_unavailable"),
            "the ACP session bound no sub-agent store: {rendered}"
        );
        assert!(
            rendered.contains("delegation.parent_session_unbound"),
            "the store card answered no typed lineage identity: {rendered}"
        );
    }
}
