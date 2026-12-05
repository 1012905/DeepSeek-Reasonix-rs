//! ACP v1 stdio service for `reasonix acp`.
//!
//! This is the runtime seam the pure `reasonix-acp` protocol crate leaves open:
//! an NDJSON JSON-RPC 2.0 frame loop over stdin/stdout, an in-process session
//! table, and the handlers that dispatch the handshake, session lifecycle,
//! mode, and config-option calls into the protocol decision tables.
//!
//! Scope of this slice:
//! * `initialize`, `authenticate`, `session/new`, `session/list`,
//!   `session/set_mode`, `session/set_config_option`, `session/close`,
//!   `session/delete`, `session/cancel`, and the vendor
//!   `_reasonix.io/session/status` snapshot.
//! * `session/load` / `session/resume` reconnect a session already held in
//!   this process. On-disk transcript persistence, the replay burst, and the
//!   controller/tool kernel are **not migrated**: an unknown id answers the
//!   protocol's unknown-session error; a persisted branch would answer an
//!   explicit internal error rather than a null stub.
//!
//! Unregistered methods fall through to `-32601 method not found`. No handler
//! in this module returns a null result for an unimplemented capability.

use std::collections::BTreeMap;
use std::io::{Read as _, Write as _};
use std::sync::{Arc, Mutex};

use reasonix_acp::caps::{authenticate, initialize_result};
use reasonix_acp::dirs_vet::{self, ExtraRootVetter, ROOT_NOT_DIRECTORY, RootRefusal};
use reasonix_acp::dispatch::{
    Dispatcher, NotificationHandler, RequestHandler, Route as DispatchRoute,
};
use reasonix_acp::errors::RpcError;
use reasonix_acp::frame::next_frame;
use reasonix_acp::jsonrpc::{DispatchFrame, Envelope, classify, error_frame, success_frame};
use reasonix_acp::lifecycle::{self, validate_session_id};
use reasonix_acp::methods::{
    AUTHENTICATE, INITIALIZE, SESSION_CANCEL, SESSION_CLOSE, SESSION_DELETE, SESSION_LIST,
    SESSION_LOAD, SESSION_NEW, SESSION_RESUME, SESSION_SET_CONFIG_OPTION, SESSION_SET_MODE,
    SESSION_STATUS,
};
use reasonix_acp::session_cancel::handle_cancel;
use reasonix_acp::session_config_option::{ConfigAxis, ConfigBackend, apply_option, find_option};
use reasonix_acp::session_id::{SessionIdSource, new_session_id};
use reasonix_acp::session_list::{merge_sessions, validate_list_params};
use reasonix_acp::session_mode::{ModeBackend, ModeDecisionContext, apply_mode, decide_mode};
use reasonix_acp::session_open::{
    LiveOpen, OpenBranch, PersistedOpen, decide_open, session_modes_state,
};
use reasonix_acp::status::{
    ReasonixFinalReadiness, ReasonixSessionStatus, ReasonixStatusGoal, ReasonixStatusUsage,
    ReasonixTurnOutcome, STATUS_SCHEMA_VERSION, SessionSandboxState, SessionStatusParams,
    normalize_effort, normalize_state, normalize_work_mode,
};
use reasonix_acp::tool_approval::{
    build_option as approval_build_option, normalize_mode as approval_normalize, starting_posture,
};
use reasonix_acp::wire::{
    SessionCloseResult, SessionConfigOption, SessionConfigSelectOption, SessionDeleteResult,
    SessionIdParams, SessionInfo, SessionListParams, SessionListResult, SessionNewParams,
    SessionNewResult, SessionOpenParams, SessionOpenResult, SessionSetModeParams,
    SetSessionConfigOptionParams, SetSessionConfigOptionResult, require_absolute_cwd,
    validate_mcp_server,
};
use serde_json::Value;

use crate::build_info::BuildInfo;
use crate::flags::ParsedFlags;
use crate::permission::{ApprovalMode, parse_permission_mode};
use crate::preset::parse_runtime_profile;

// ---- In-process session state ------------------------------------------------

/// One live session held in this process. The kernel controller, transcript
/// file, and event stream are not attached in this slice; the fields below are
/// exactly what the advertised ACP surface reads and mutates.
#[derive(Debug, Clone)]
struct SessionEntry {
    cwd: String,
    additional_dirs: Vec<String>,
    mode_id: String,
    work_mode: String,
    tool_approval: String,
}

struct Inner {
    sessions: BTreeMap<String, SessionEntry>,
    /// Startup permission-mode ceiling; empty means uncapped.
    ceiling: String,
    /// Default work profile carried from `--profile`.
    work_mode: String,
    status_sequence: u64,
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

    /// The advertised selectors for a session: the work-mode axis and the
    /// tool-approval axis. Model/effort/composition selectors need the resolved
    /// provider kernel, which this slice does not attach.
    fn config_options(entry: &SessionEntry, ceiling: &str) -> Vec<SessionConfigOption> {
        vec![
            work_mode_option(&entry.work_mode),
            approval_build_option(&entry.tool_approval, ceiling),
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

// ---- Flag resolution ---------------------------------------------------------

fn ceiling_from_flags(flags: &ParsedFlags) -> String {
    let raw = flags.value("permission-mode").unwrap_or("");
    if raw.trim().is_empty() {
        // No startup ceiling: uncapped, matching the reference factory default.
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

// ---- Handler seams ------------------------------------------------------------

/// Records a mode change onto the in-memory entry. The plan/goal controller
/// setters are no-ops until the kernel controller attaches.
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

/// Config-backend seam handed to `apply_option`. The advertised axes
/// (work mode, tool approval) record their value on the entry outside this
/// seam; composition/model/effort axes report their kernel-missing error.
struct EntryConfigBackend;

impl ConfigBackend for EntryConfigBackend {
    fn select_composition(&mut self, _value: &str) -> Result<(), String> {
        Err("agent composition backend is not migrated in this build".to_owned())
    }
    fn switch_model(&mut self, _value: &str) -> Result<(), String> {
        Err("model switch backend is not migrated in this build".to_owned())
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
            code: ROOT_NOT_DIRECTORY.to_owned(),
        })?;
        if !metadata.is_dir() {
            return Err(RootRefusal {
                code: ROOT_NOT_DIRECTORY.to_owned(),
            });
        }
        std::fs::canonicalize(dir)
            .map_err(|_| RootRefusal {
                code: ROOT_NOT_DIRECTORY.to_owned(),
            })
            .map(|path| path.to_string_lossy().into_owned())
    }
}

struct Shared {
    inner: Mutex<Inner>,
    agent_version: String,
}

struct Req {
    shared: Arc<Shared>,
    method: &'static str,
}

struct Notify {
    shared: Arc<Shared>,
}

impl RequestHandler for Req {
    fn call(&self, params: Option<Value>) -> Result<Value, RpcError> {
        let mut inner = self.shared.inner.lock().unwrap();
        match self.method {
            INITIALIZE => {
                let result = initialize_result("reasonix", &self.shared.agent_version);
                Ok(serde_json::to_value(result).expect("initialize result serializes"))
            }
            AUTHENTICATE => {
                let result = authenticate(params.as_ref())?;
                Ok(serde_json::to_value(result).expect("authenticate result serializes"))
            }
            SESSION_NEW => Ok(session_new(&mut inner, params)?),
            SESSION_LOAD | SESSION_RESUME => {
                let replay = self.method == SESSION_LOAD;
                Ok(session_open(&mut inner, params, self.method, replay)?)
            }
            SESSION_LIST => Ok(session_list(&inner, params)?),
            SESSION_SET_MODE => Ok(session_set_mode(&mut inner, params)?),
            SESSION_SET_CONFIG_OPTION => Ok(session_set_config_option(&mut inner, params)?),
            SESSION_CLOSE => Ok(session_close(&mut inner, params)?),
            SESSION_DELETE => Ok(session_delete(&mut inner, params)?),
            SESSION_STATUS => Ok(session_status(&mut inner, params)?),
            other => Err(RpcError::method_not_found(other)),
        }
    }
}

impl NotificationHandler for Notify {
    fn call(&self, params: Option<Value>) {
        let mut inner = self.shared.inner.lock().unwrap();
        handle_cancel(params.as_ref(), &mut *inner);
    }
}

impl reasonix_acp::session_cancel::CancelRegistry for Inner {
    fn abort(&mut self, id: &str) -> bool {
        // No in-flight turn exists in this slice; report whether the session
        // was known so the silent drop matches the reference contract.
        self.sessions.contains_key(id)
    }
}

// ---- Handlers -----------------------------------------------------------------

fn session_new(inner: &mut Inner, params: Option<Value>) -> Result<Value, RpcError> {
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
    let entry = SessionEntry {
        cwd,
        additional_dirs: dirs,
        mode_id: reasonix_acp::session_open::MODE_NORMAL.to_owned(),
        work_mode: inner.work_mode.clone(),
        tool_approval,
    };
    inner.sessions.insert(session_id.clone(), entry);
    let entry = inner
        .sessions
        .get(&session_id)
        .expect("inserted session present")
        .clone();

    let modes = session_modes_state(None);
    let config_options = Inner::config_options(&entry, &inner.ceiling);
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
    // No on-disk transcript store exists in this build, so the persisted
    // snapshot seam is empty. Persisted recovery and the replay burst are
    // marked unmigrated rather than answered with a null stub.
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
            let config_options = Inner::config_options(&entry, &inner.ceiling);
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

fn session_set_config_option(inner: &mut Inner, params: Option<Value>) -> Result<Value, RpcError> {
    let params: SetSessionConfigOptionParams =
        serde_json::from_value(params.clone().unwrap_or(Value::Null))
            .map_err(|e| RpcError::invalid_params(format!("session/set_config_option: {e}")))?;
    validate_session_id("session/set_config_option", &params.session_id)?;

    let ceiling = inner.ceiling.clone();
    let option = {
        let entry = inner.require_mut("session/set_config_option", &params.session_id)?;
        let options = Inner::config_options(entry, &ceiling);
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
        ConfigAxis::AgentComposition | ConfigAxis::Model | ConfigAxis::ThoughtLevel => {
            // Backend reported unmigrated above; keep the entry unchanged.
        }
        ConfigAxis::Unsupported => {}
    }
    let entry = entry.clone();

    let config_options = Inner::config_options(&entry, &ceiling);
    let result = SetSessionConfigOptionResult { config_options };
    Ok(serde_json::to_value(result).expect("config option result serializes"))
}

fn session_close(inner: &mut Inner, params: Option<Value>) -> Result<Value, RpcError> {
    let params: SessionIdParams = serde_json::from_value(params.clone().unwrap_or(Value::Null))
        .map_err(|e| RpcError::invalid_params(format!("session/close: {e}")))?;
    validate_session_id("session/close", &params.session_id)?;
    // Closing an unknown valid id is a silent success, matching the reference.
    inner.sessions.remove(&params.session_id);
    Ok(serde_json::to_value(SessionCloseResult::default()).expect("close result serializes"))
}

fn session_delete(inner: &mut Inner, params: Option<Value>) -> Result<Value, RpcError> {
    let params: SessionIdParams = serde_json::from_value(params.clone().unwrap_or(Value::Null))
        .map_err(|e| RpcError::invalid_params(format!("session/delete: {e}")))?;
    validate_session_id("session/delete", &params.session_id)?;
    // In-process entry removal. Transcript/sidecar filesystem removal belongs
    // to the persisted store, which is not migrated in this slice.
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

// ---- Frame loop ---------------------------------------------------------------

/// Runs the ACP stdio service until stdin closes. Returns the process exit
/// code: 0 on a clean EOF, 1 on an unrecoverable framing error.
pub fn run(flags: &ParsedFlags, info: &BuildInfo) -> i32 {
    let shared = Arc::new(Shared {
        inner: Mutex::new(Inner {
            sessions: BTreeMap::new(),
            ceiling: ceiling_from_flags(flags),
            work_mode: work_mode_from_flags(flags),
            status_sequence: 0,
        }),
        agent_version: info.version.clone(),
    });

    let mut dispatcher = Dispatcher::default();
    register(&mut dispatcher, &shared);

    let stdin = std::io::stdin();
    let stdout = std::io::stdout();
    let mut reader = std::io::BufReader::new(stdin.lock());
    let mut writer = stdout.lock();
    let mut pending: Vec<u8> = Vec::new();
    let mut chunk = [0u8; 64 << 10];

    loop {
        let read = match reader.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => n,
            Err(_) => break,
        };
        pending.extend_from_slice(&chunk[..read]);

        loop {
            match next_frame(&pending) {
                Ok(Some(frame)) => {
                    let consumed = frame.consumed;
                    if !frame.is_empty() {
                        dispatch_frame(frame.line, &dispatcher, &mut writer);
                    }
                    pending.drain(..consumed);
                }
                Ok(None) => break,
                Err(_) => {
                    // A line past the 32 MiB budget stops the loop; the reference
                    // writes no error frame for a framing overflow.
                    return 1;
                }
            }
        }
    }

    0
}

fn register(dispatcher: &mut Dispatcher, shared: &Arc<Shared>) {
    for method in [
        INITIALIZE,
        AUTHENTICATE,
        SESSION_NEW,
        SESSION_LOAD,
        SESSION_RESUME,
        SESSION_LIST,
        SESSION_SET_MODE,
        SESSION_SET_CONFIG_OPTION,
        SESSION_CLOSE,
        SESSION_DELETE,
        SESSION_STATUS,
    ] {
        dispatcher.register_request(
            method,
            Box::new(Req {
                shared: shared.clone(),
                method,
            }),
        );
    }
    dispatcher.register_notification(
        SESSION_CANCEL,
        Box::new(Notify {
            shared: shared.clone(),
        }),
    );
}

fn dispatch_frame(line: &[u8], dispatcher: &Dispatcher, writer: &mut std::io::StdoutLock<'_>) {
    let envelope = match Envelope::from_slice(line) {
        Ok(envelope) => envelope,
        Err(_) => {
            let _ = write_frame(writer, &error_frame(None, &RpcError::parse_error()));
            return;
        }
    };

    match classify(&envelope) {
        DispatchFrame::Request { id, method, params } => {
            let result = match dispatcher.route(&method) {
                DispatchRoute::Request(handler) => handler.call(params),
                DispatchRoute::Notification(_) => Err(RpcError::invalid_request()),
                DispatchRoute::NotFound => Err(RpcError::method_not_found(&method)),
            };
            let frame = match result {
                Ok(value) => success_frame(&id, &value),
                Err(error) => error_frame(Some(&id), &error),
            };
            let _ = write_frame(writer, &frame);
        }
        DispatchFrame::Notification { method, params } => {
            if let DispatchRoute::Notification(handler) = dispatcher.route(&method) {
                handler.call(params);
            }
            // Unregistered notifications are dropped, matching the reference.
        }
        DispatchFrame::CancelRequest { .. } => {
            // No in-flight async request exists in this slice; the cancellation
            // set has nothing to reach.
        }
        DispatchFrame::Response { .. } => {
            // This build does not issue outbound requests, so no reply is
            // correlated here.
        }
        DispatchFrame::InvalidRequest => {
            let _ = write_frame(
                writer,
                &error_frame(envelope.id.as_ref(), &RpcError::invalid_request()),
            );
        }
    }
}

fn write_frame(writer: &mut std::io::StdoutLock<'_>, frame: &[u8]) -> std::io::Result<()> {
    writer.write_all(frame)?;
    writer.flush()
}
